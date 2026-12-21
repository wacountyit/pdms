// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 PDMS contributors
//! Directory administration. The router applies a `ManageDirectory` capability
//! check to every route here; core services check again on every mutation.

use askama::Template;
use axum::Form;
use axum::extract::{Path, Query, State};
use axum::response::{Html, IntoResponse, Response};
use chrono::NaiveDate;
use pdms_authz::{Capability, Permission, Scope, Subject};
use pdms_core::directory::{
    self, Department, Group, GroupMember, IdpMapping, MappingTarget, Role, UserDetail, UserSummary,
    entra_sync, entra_values,
};
use pdms_core::model::UserStatus;
use pdms_core::settings::{self, Change, NewValue};
use pdms_core::{CoreError, acl};
use serde::Deserialize;
use uuid::Uuid;

use crate::error::{AppError, AppResult};
use crate::session::CurrentUser;
use crate::state::AppState;
use crate::views::{FlashMsg, Layout, done, fmt_time, fmt_time_opt, redirect_with};

fn uuid_opt(s: &str) -> AppResult<Option<Uuid>> {
    let s = s.trim();
    if s.is_empty() {
        return Ok(None);
    }
    s.parse()
        .map(Some)
        .map_err(|_| AppError::BadRequest("invalid identifier".into()))
}

fn tagged(s: &str) -> AppResult<(&str, Uuid)> {
    let (kind, id) = s
        .split_once(':')
        .ok_or_else(|| AppError::BadRequest("invalid selection".into()))?;
    Ok((
        kind,
        id.parse()
            .map_err(|_| AppError::BadRequest("invalid identifier".into()))?,
    ))
}

fn checkbox(v: &Option<String>) -> bool {
    v.as_deref() == Some("true")
}

/// Only accept local admin paths as "back" targets.
fn back_to(s: &str, default: &str) -> String {
    if s.starts_with("/admin/") && !s.contains("//") && !s.contains('\\') {
        s.to_owned()
    } else {
        default.to_owned()
    }
}

fn methods(u: &UserSummary) -> String {
    match (u.oidc_linked, u.has_local_login) {
        (true, true) => "Single sign-on, emergency local".into(),
        (true, false) => "Single sign-on".into(),
        (false, true) => "Emergency local only".into(),
        (false, false) => "Single sign-on (not yet signed in)".into(),
    }
}

// ---------------------------------------------------------------------------
// Users
// ---------------------------------------------------------------------------

struct UserRow {
    id: Uuid,
    name: String,
    email: Option<String>,
    status: &'static str,
    departments: String,
    methods: String,
    last_login: String,
}

#[derive(Template)]
#[template(path = "admin/users.html")]
struct UsersPage {
    l: Layout,
    q: String,
    users: Vec<UserRow>,
    departments: Vec<Department>,
    no_admin_email: bool,
}

#[derive(Deserialize)]
pub struct SearchQuery {
    #[serde(default)]
    q: String,
}

pub async fn users(
    State(state): State<AppState>,
    user: CurrentUser,
    flash: FlashMsg,
    Query(q): Query<SearchQuery>,
) -> AppResult<Html<String>> {
    let rows = directory::list_users(&state.core.db, &q.q, 500).await?;
    let page = UsersPage {
        l: Layout::new(&state, &user, flash, "Users", "admin").admin_tab("users"),
        users: rows
            .into_iter()
            .map(|u| UserRow {
                methods: methods(&u),
                last_login: fmt_time_opt(state.tz, u.last_login_at),
                departments: u.departments.join(", "),
                status: u.status.as_str(),
                id: u.id,
                name: u.display_name,
                email: u.email,
            })
            .collect(),
        departments: directory::list_departments(&state.core.db).await?,
        no_admin_email: directory::no_admin_has_email(&state.core.db).await?,
        q: q.q,
    };
    Ok(Html(page.render()?))
}

#[derive(Deserialize)]
pub struct NewUserForm {
    display_name: String,
    email: String,
    #[serde(default)]
    department_id: String,
}

pub async fn create_user(
    State(state): State<AppState>,
    user: CurrentUser,
    Form(f): Form<NewUserForm>,
) -> AppResult<Response> {
    let dept = uuid_opt(&f.department_id)?;
    match directory::create_user(&state.core.db, &user.ctx, &f.display_name, &f.email, dept).await {
        Ok(id) => done(&state, &format!("/admin/users/{id}"), Ok(()), "User added."),
        Err(e) => done::<()>(&state, "/admin/users", Err(e), ""),
    }
}

#[derive(Template)]
#[template(path = "admin/user.html")]
struct UserPage {
    l: Layout,
    u: UserDetail,
    methods: String,
    last_login: String,
    departments: Vec<Department>,
    roles: Vec<Role>,
    /// The Email field may be left empty (D-124).
    email_optional: bool,
}

/// Whether this account's email may be empty when an administrator saves its
/// profile: it has none already, or the setting allows clearing it on an
/// account with local sign-in and a username (D-124).
fn email_optional(state: &AppState, u: &pdms_core::directory::UserSummary) -> bool {
    u.email.is_none()
        || (state.core.config().auth.local.allow_no_email
            && u.has_local_login
            && u.username.is_some())
}

pub async fn user_detail(
    State(state): State<AppState>,
    user: CurrentUser,
    flash: FlashMsg,
    Path(id): Path<Uuid>,
) -> AppResult<Html<String>> {
    let u = directory::get_user(&state.core.db, id).await?;
    let page = UserPage {
        l: Layout::new(&state, &user, flash, &u.user.display_name, "admin").admin_tab("users"),
        methods: methods(&u.user),
        last_login: fmt_time_opt(state.tz, u.user.last_login_at),
        departments: directory::list_departments(&state.core.db).await?,
        roles: directory::list_roles(&state.core.db).await?,
        email_optional: email_optional(&state, &u.user),
        u,
    };
    Ok(Html(page.render()?))
}

#[derive(Deserialize)]
pub struct UserForm {
    display_name: String,
    email: String,
}

pub async fn update_user(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
    Form(f): Form<UserForm>,
) -> AppResult<Response> {
    // A blank address clears it only where that is allowed; otherwise it is
    // refused as an invalid address, whatever the browser sent.
    let current = directory::get_user(&state.core.db, id).await?;
    let email = if f.email.trim().is_empty() && email_optional(&state, &current.user) {
        None
    } else {
        Some(f.email.as_str())
    };
    let r = directory::update_user(&state.core.db, &user.ctx, id, &f.display_name, email).await;
    done(&state, &format!("/admin/users/{id}"), r, "Profile saved.")
}

#[derive(Deserialize)]
pub struct UsernameForm {
    #[serde(default)]
    username: String,
}

pub async fn set_username(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
    Form(f): Form<UsernameForm>,
) -> AppResult<Response> {
    let r = directory::set_username(&state.core.db, &user.ctx, id, Some(&f.username)).await;
    done(&state, &format!("/admin/users/{id}"), r, "Username saved.")
}

#[derive(Deserialize)]
pub struct StatusForm {
    status: String,
}

pub async fn set_status(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
    Form(f): Form<StatusForm>,
) -> AppResult<Response> {
    let status = UserStatus::parse(&f.status)
        .ok_or_else(|| AppError::BadRequest("invalid status".into()))?;
    let r = directory::set_user_status(&state.core.db, &user.ctx, id, status).await;
    done(&state, &format!("/admin/users/{id}"), r, "Status changed.")
}

#[derive(Deserialize)]
pub struct MembershipForm {
    department_id: Uuid,
    is_primary: Option<String>,
}

pub async fn add_membership(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
    Form(f): Form<MembershipForm>,
) -> AppResult<Response> {
    let r = directory::add_department_member(
        &state.core.db,
        &user.ctx,
        id,
        f.department_id,
        checkbox(&f.is_primary),
    )
    .await;
    done(
        &state,
        &format!("/admin/users/{id}"),
        r,
        "Department added.",
    )
}

pub async fn remove_membership(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((id, dept)): Path<(Uuid, Uuid)>,
) -> AppResult<Response> {
    let r = directory::remove_department_member(&state.core.db, &user.ctx, id, dept).await;
    done(
        &state,
        &format!("/admin/users/{id}"),
        r,
        "Department removed.",
    )
}

#[derive(Deserialize)]
pub struct RoleForm {
    role_id: Uuid,
    #[serde(default)]
    department_id: String,
}

pub async fn assign_role(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
    Form(f): Form<RoleForm>,
) -> AppResult<Response> {
    let dept = uuid_opt(&f.department_id)?;
    let r = directory::assign_role(&state.core.db, &user.ctx, id, f.role_id, dept).await;
    done(&state, &format!("/admin/users/{id}"), r, "Role assigned.")
}

#[derive(Deserialize)]
pub struct BackForm {
    #[serde(default)]
    back: String,
}

pub async fn revoke_role(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(assignment): Path<Uuid>,
    Form(f): Form<BackForm>,
) -> AppResult<Response> {
    let r = directory::revoke_role(&state.core.db, &user.ctx, assignment).await;
    done(
        &state,
        &back_to(&f.back, "/admin/users"),
        r,
        "Role revoked.",
    )
}

pub async fn remove_local_credentials(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
) -> AppResult<Response> {
    let r = directory::remove_local_credentials(&state.core.db, &user.ctx, id).await;
    done(
        &state,
        &format!("/admin/users/{id}"),
        r,
        "Local credentials removed.",
    )
}

// ---------------------------------------------------------------------------
// Departments
// ---------------------------------------------------------------------------

#[derive(Template)]
#[template(path = "admin/departments.html")]
struct DepartmentsPage {
    l: Layout,
    departments: Vec<Department>,
}

pub async fn departments(
    State(state): State<AppState>,
    user: CurrentUser,
    flash: FlashMsg,
) -> AppResult<Html<String>> {
    let page = DepartmentsPage {
        l: Layout::new(&state, &user, flash, "Departments", "admin").admin_tab("departments"),
        departments: directory::list_departments(&state.core.db).await?,
    };
    Ok(Html(page.render()?))
}

#[derive(Deserialize)]
pub struct NewDepartmentForm {
    code: String,
    name: String,
}

pub async fn create_department(
    State(state): State<AppState>,
    user: CurrentUser,
    Form(f): Form<NewDepartmentForm>,
) -> AppResult<Response> {
    match directory::create_department(&state.core.db, &user.ctx, &f.code, &f.name).await {
        Ok(id) => done(
            &state,
            &format!("/admin/departments/{id}"),
            Ok(()),
            "Department added.",
        ),
        Err(e) => done::<()>(&state, "/admin/departments", Err(e), ""),
    }
}

struct GrantRow {
    id: Uuid,
    subject: String,
    scope: String,
    permission: String,
    expires: String,
    granted: String,
    reason: String,
}

fn grant_rows(state: &AppState, grants: Vec<acl::GrantView>) -> Vec<GrantRow> {
    grants
        .into_iter()
        .map(|g| GrantRow {
            id: g.id,
            subject: format!("{} ({})", g.subject_label, g.subject_kind),
            scope: g.scope_label,
            permission: g.permission,
            expires: fmt_time_opt(state.tz, g.expires_at),
            granted: match g.granted_by {
                Some(by) => format!("{} by {by}", fmt_time(state.tz, g.granted_at)),
                None => fmt_time(state.tz, g.granted_at),
            },
            reason: g.reason,
        })
        .collect()
}

#[derive(Template)]
#[template(path = "admin/department.html")]
struct DepartmentPage {
    l: Layout,
    d: Department,
    members: Vec<GroupMember>,
    grants: Vec<GrantRow>,
    back: String,
    scope_department: Option<Uuid>,
    departments: Vec<Department>,
    roles: Vec<Role>,
    groups: Vec<Group>,
    users: Vec<UserSummary>,
    permissions: Vec<&'static str>,
}

async fn grant_form_options(
    state: &AppState,
) -> AppResult<(Vec<Department>, Vec<Role>, Vec<Group>, Vec<UserSummary>)> {
    let db = &state.core.db;
    Ok((
        directory::list_departments(db).await?,
        directory::list_roles(db).await?,
        directory::list_groups(db).await?,
        directory::list_users(db, "", 2000).await?,
    ))
}

fn permission_names() -> Vec<&'static str> {
    Permission::ALL.iter().map(|p| p.as_str()).collect()
}

pub async fn department_detail(
    State(state): State<AppState>,
    user: CurrentUser,
    flash: FlashMsg,
    Path(id): Path<Uuid>,
) -> AppResult<Html<String>> {
    let d = directory::get_department(&state.core.db, id).await?;
    let (departments, roles, groups, users) = grant_form_options(&state).await?;
    let page = DepartmentPage {
        l: Layout::new(&state, &user, flash, &d.name, "admin").admin_tab("departments"),
        members: directory::department_members(&state.core.db, id).await?,
        grants: grant_rows(&state, acl::list_grants(&state.core.db, Some(id)).await?),
        back: format!("/admin/departments/{id}"),
        scope_department: Some(id),
        departments,
        roles,
        groups,
        users,
        permissions: permission_names(),
        d,
    };
    Ok(Html(page.render()?))
}

#[derive(Deserialize)]
pub struct DepartmentForm {
    name: String,
    is_active: Option<String>,
}

pub async fn update_department(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
    Form(f): Form<DepartmentForm>,
) -> AppResult<Response> {
    let r = directory::update_department(
        &state.core.db,
        &user.ctx,
        id,
        &f.name,
        checkbox(&f.is_active),
    )
    .await;
    done(
        &state,
        &format!("/admin/departments/{id}"),
        r,
        "Department saved.",
    )
}

// ---------------------------------------------------------------------------
// Grants
// ---------------------------------------------------------------------------

#[derive(Template)]
#[template(path = "admin/grants.html")]
struct GrantsPage {
    l: Layout,
    grants: Vec<GrantRow>,
    back: String,
    scope_department: Option<Uuid>,
    departments: Vec<Department>,
    roles: Vec<Role>,
    groups: Vec<Group>,
    users: Vec<UserSummary>,
    permissions: Vec<&'static str>,
}

pub async fn grants(
    State(state): State<AppState>,
    user: CurrentUser,
    flash: FlashMsg,
) -> AppResult<Html<String>> {
    let (departments, roles, groups, users) = grant_form_options(&state).await?;
    let page = GrantsPage {
        l: Layout::new(&state, &user, flash, "Access grants", "admin").admin_tab("grants"),
        grants: grant_rows(&state, acl::list_grants(&state.core.db, None).await?),
        back: "/admin/grants".into(),
        scope_department: None,
        departments,
        roles,
        groups,
        users,
        permissions: permission_names(),
    };
    Ok(Html(page.render()?))
}

#[derive(Deserialize)]
pub struct GrantForm {
    subject: String,
    scope: String,
    permission: String,
    #[serde(default)]
    expires_on: String,
    #[serde(default)]
    reason: String,
    #[serde(default)]
    back: String,
}

pub async fn create_grant(
    State(state): State<AppState>,
    user: CurrentUser,
    Form(f): Form<GrantForm>,
) -> AppResult<Response> {
    let back = back_to(&f.back, "/admin/grants");
    let subject = match tagged(&f.subject)? {
        ("user", id) => Subject::User(id),
        ("group", id) => Subject::Group(id),
        ("department", id) => Subject::Department(id),
        ("role", id) => Subject::Role(id),
        _ => return Err(AppError::BadRequest("invalid subject".into())),
    };
    let scope = if f.scope == "global" {
        Scope::Global
    } else {
        match tagged(&f.scope)? {
            ("department", id) => Scope::Department(id),
            _ => return Err(AppError::BadRequest("invalid scope".into())),
        }
    };
    let permission: Permission = f
        .permission
        .parse()
        .map_err(|_| AppError::BadRequest("invalid permission".into()))?;
    let expires_at = if f.expires_on.trim().is_empty() {
        None
    } else {
        let date = NaiveDate::parse_from_str(f.expires_on.trim(), "%Y-%m-%d")
            .map_err(|_| AppError::BadRequest("invalid date".into()))?;
        // Expire at the end of that day in the organization's time zone.
        let local = date
            .succ_opt()
            .and_then(|d| d.and_hms_opt(0, 0, 0))
            .and_then(|dt| dt.and_local_timezone(state.tz).earliest())
            .ok_or_else(|| AppError::BadRequest("invalid date".into()))?;
        Some(local.with_timezone(&chrono::Utc))
    };
    if f.reason.trim().is_empty() {
        return done::<()>(
            &state,
            &back,
            Err(CoreError::validation("enter a reason for the grant")),
            "",
        );
    }
    let r = acl::grant(
        &state.core.db,
        &user.ctx,
        subject,
        scope,
        permission,
        expires_at,
        &f.reason,
    )
    .await;
    done(&state, &back, r, "Access granted.")
}

pub async fn revoke_grant(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
    Form(f): Form<BackForm>,
) -> AppResult<Response> {
    let r = acl::revoke(&state.core.db, &user.ctx, id).await;
    done(
        &state,
        &back_to(&f.back, "/admin/grants"),
        r,
        "Access revoked.",
    )
}

// ---------------------------------------------------------------------------
// Groups
// ---------------------------------------------------------------------------

#[derive(Template)]
#[template(path = "admin/groups.html")]
struct GroupsPage {
    l: Layout,
    groups: Vec<Group>,
}

pub async fn groups(
    State(state): State<AppState>,
    user: CurrentUser,
    flash: FlashMsg,
) -> AppResult<Html<String>> {
    let page = GroupsPage {
        l: Layout::new(&state, &user, flash, "Groups", "admin").admin_tab("groups"),
        groups: directory::list_groups(&state.core.db).await?,
    };
    Ok(Html(page.render()?))
}

#[derive(Deserialize)]
pub struct NewGroupForm {
    name: String,
    #[serde(default)]
    description: String,
}

pub async fn create_group(
    State(state): State<AppState>,
    user: CurrentUser,
    Form(f): Form<NewGroupForm>,
) -> AppResult<Response> {
    match directory::create_group(&state.core.db, &user.ctx, &f.name, &f.description).await {
        Ok(id) => done(
            &state,
            &format!("/admin/groups/{id}"),
            Ok(()),
            "Group added.",
        ),
        Err(e) => done::<()>(&state, "/admin/groups", Err(e), ""),
    }
}

#[derive(Template)]
#[template(path = "admin/group.html")]
struct GroupPage {
    l: Layout,
    g: Group,
    members: Vec<GroupMember>,
    users: Vec<UserSummary>,
}

pub async fn group_detail(
    State(state): State<AppState>,
    user: CurrentUser,
    flash: FlashMsg,
    Path(id): Path<Uuid>,
) -> AppResult<Html<String>> {
    let (g, members) = directory::get_group(&state.core.db, id).await?;
    let page = GroupPage {
        l: Layout::new(&state, &user, flash, &g.name, "admin").admin_tab("groups"),
        users: directory::list_users(&state.core.db, "", 2000).await?,
        g,
        members,
    };
    Ok(Html(page.render()?))
}

#[derive(Deserialize)]
pub struct MemberForm {
    user_id: Uuid,
}

pub async fn add_group_member(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
    Form(f): Form<MemberForm>,
) -> AppResult<Response> {
    let r = directory::add_group_member(&state.core.db, &user.ctx, id, f.user_id).await;
    done(&state, &format!("/admin/groups/{id}"), r, "Member added.")
}

pub async fn remove_group_member(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((id, member)): Path<(Uuid, Uuid)>,
) -> AppResult<Response> {
    let r = directory::remove_group_member(&state.core.db, &user.ctx, id, member).await;
    done(&state, &format!("/admin/groups/{id}"), r, "Member removed.")
}

// ---------------------------------------------------------------------------
// Roles and IdP mappings
// ---------------------------------------------------------------------------

#[derive(Template)]
#[template(path = "admin/roles.html")]
struct RolesPage {
    l: Layout,
    roles: Vec<Role>,
}

pub async fn roles(
    State(state): State<AppState>,
    user: CurrentUser,
    flash: FlashMsg,
) -> AppResult<Html<String>> {
    let page = RolesPage {
        l: Layout::new(&state, &user, flash, "Roles", "admin").admin_tab("roles"),
        roles: directory::list_roles(&state.core.db).await?,
    };
    Ok(Html(page.render()?))
}

#[derive(Deserialize)]
pub struct RoleUpdateForm {
    name: String,
    #[serde(default)]
    description: String,
}

pub async fn update_role(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
    Form(f): Form<RoleUpdateForm>,
) -> AppResult<Response> {
    let r = directory::update_role(&state.core.db, &user.ctx, id, &f.name, &f.description).await;
    done(&state, "/admin/roles", r, "Role saved.")
}

#[derive(Template)]
#[template(path = "admin/idp.html")]
struct IdpPage {
    l: Layout,
    mappings: Vec<IdpMapping>,
    departments: Vec<Department>,
    groups: Vec<Group>,
    roles: Vec<Role>,
    /// The Entra sync is on, so sign-in does not apply these mappings.
    entra_sync: bool,
}

pub async fn idp(
    State(state): State<AppState>,
    user: CurrentUser,
    flash: FlashMsg,
) -> AppResult<Html<String>> {
    let db = &state.core.db;
    let page = IdpPage {
        l: Layout::new(&state, &user, flash, "Identity provider mappings", "admin")
            .admin_tab("idp"),
        mappings: directory::list_idp_mappings(db).await?,
        departments: directory::list_departments(db).await?,
        groups: directory::list_groups(db).await?,
        roles: directory::list_roles(db).await?,
        entra_sync: state.core.config().entra_sync.enabled,
    };
    Ok(Html(page.render()?))
}

#[derive(Deserialize)]
pub struct MappingForm {
    idp_group_id: String,
    #[serde(default)]
    description: String,
    target: String,
    #[serde(default)]
    role_department_id: String,
}

pub async fn create_mapping(
    State(state): State<AppState>,
    user: CurrentUser,
    Form(f): Form<MappingForm>,
) -> AppResult<Response> {
    let target = match tagged(&f.target)? {
        ("department", id) => MappingTarget::Department(id),
        ("group", id) => MappingTarget::Group(id),
        ("role", id) => MappingTarget::Role {
            role_id: id,
            department_id: uuid_opt(&f.role_department_id)?,
        },
        _ => return Err(AppError::BadRequest("invalid target".into())),
    };
    let r = directory::create_idp_mapping(
        &state.core.db,
        &user.ctx,
        &f.idp_group_id,
        &f.description,
        target,
    )
    .await;
    done(&state, "/admin/idp", r, "Mapping added.")
}

pub async fn delete_mapping(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
) -> AppResult<Response> {
    let r = directory::delete_idp_mapping(&state.core.db, &user.ctx, id).await;
    done(&state, "/admin/idp", r, "Mapping deleted.")
}

#[derive(Template)]
#[template(path = "admin/entra.html")]
struct EntraPage {
    l: Layout,
    configured: bool,
    /// The Graph certificate's `x5t#S256` thumbprint, when configured.
    thumbprint: Option<String>,
    enabled: bool,
    attribute: String,
    last_run: String,
    summary: String,
    last_error: String,
    problems: Vec<String>,
    values: Vec<entra_values::EntraValue>,
    unmapped: Vec<entra_values::UnmappedValue>,
    departments: Vec<Department>,
    /// The Settings panel, for people who can manage settings (S1).
    settings: Option<EntraSettings>,
    /// The result of **Preview**.
    preview: Option<Vec<entra_sync::PreviewUser>>,
    /// The result of **Test group**.
    group_check: Option<settings::Check>,
    /// The PDMS group's object ID, when the sync is limited to one.
    group: Option<String>,
    /// People the last run held back who are still active, waiting for
    /// **Depart these N people**.
    held_back: Vec<entra_sync::Person>,
    /// People reactivated since the last run started (by it, or at sign-in).
    reactivated: Vec<entra_sync::Person>,
}

/// The Settings form's values: as saved, or as typed when **Test group**
/// re-shows the page. A locked field always shows the configuration file's
/// value.
pub struct EntraSettings {
    pub enabled: bool,
    pub run_at: String,
    pub attribute: String,
    pub include_guests: bool,
    pub enabled_locked: bool,
    pub run_at_locked: bool,
    pub attribute_locked: bool,
    pub guests_locked: bool,
    /// The group's object ID (empty: everyone).
    pub group_id: String,
    pub group_locked: bool,
}

pub async fn entra(
    State(state): State<AppState>,
    user: CurrentUser,
    flash: FlashMsg,
) -> AppResult<Html<String>> {
    entra_page(&state, &user, flash, None, None).await
}

/// The first ten Entra accounts and what the sync would do with each,
/// changing nothing.
pub async fn entra_preview(
    State(state): State<AppState>,
    user: CurrentUser,
) -> AppResult<Response> {
    match entra_sync::preview(&state.core, &user.ctx).await {
        Ok(rows) => Ok(entra_page(&state, &user, FlashMsg(None), Some(rows), None)
            .await?
            .into_response()),
        Err(e @ CoreError::Forbidden(_)) => Err(e.into()),
        Err(e) => Ok(redirect_with(
            &state,
            "/admin/entra",
            false,
            &format!("The preview failed: {e}"),
        )),
    }
}

/// `typed`: what **Test group** posted, with its result; the form shows what
/// was typed, so **Save** after it saves that.
async fn entra_page(
    state: &AppState,
    user: &CurrentUser,
    flash: FlashMsg,
    preview: Option<Vec<entra_sync::PreviewUser>>,
    typed: Option<(EntraSettingsForm, settings::Check)>,
) -> AppResult<Html<String>> {
    let core = &state.core;
    let (typed, group_check) = typed.map_or((None, None), |(f, c)| (Some(f), Some(c)));
    let settings = user.can(Capability::ManageSettings).then(|| {
        let file = core.file_config();
        let config = core.config();
        let saved = &config.entra_sync;
        let locked = |key: &str| file.locked.contains(key);
        // The browser doesn't send a disabled (locked) field back with a Test.
        let form = |key: &str| typed.as_ref().filter(|_| !locked(key));
        EntraSettings {
            enabled: form("entra_sync.enabled").map_or(saved.enabled, |f| checkbox(&f.enabled)),
            run_at: form("entra_sync.run_at")
                .map_or_else(|| saved.run_at.clone(), |f| f.run_at.clone()),
            attribute: form("entra_sync.attribute")
                .map_or_else(|| saved.attribute.clone(), |f| f.attribute.clone()),
            include_guests: form("entra_sync.include_guests")
                .map_or(saved.include_guests, |f| checkbox(&f.include_guests)),
            enabled_locked: locked("entra_sync.enabled"),
            run_at_locked: locked("entra_sync.run_at"),
            attribute_locked: locked("entra_sync.attribute"),
            guests_locked: locked("entra_sync.include_guests"),
            group_id: form("entra_sync.group_id")
                .map_or_else(|| saved.group_id.clone(), |f| f.group_id.clone()),
            group_locked: locked("entra_sync.group_id"),
        }
    });
    let status = entra_sync::status(&core.db).await?;
    let (summary, problems) = match &status.last_summary {
        Some(r) => (
            // `unmapped` counts only the people that run read (a delta reads
            // changed accounts); the table below lists everyone.
            format!(
                "{} created, {} updated, {} departed, {} reactivated; of the people it read, {} had no mapped department",
                r.created,
                r.updated,
                r.departed,
                r.reactivated.len(),
                r.unmapped
            ),
            r.errors.clone(),
        ),
        None => ("No sync has completed yet.".to_owned(), Vec::new()),
    };
    let (held_back, reactivated) = match &status.last_summary {
        Some(r) => (
            entra_sync::people(&core.db, &r.held_back)
                .await?
                .into_iter()
                .filter(|p| p.active)
                .collect(),
            entra_sync::people(&core.db, &r.reactivated).await?,
        ),
        None => (Vec::new(), Vec::new()),
    };
    // A failed run's error is shown once, even if the report lists it too.
    let last_error = status
        .last_error
        .filter(|e| !problems.contains(e))
        .unwrap_or_default();
    let page = EntraPage {
        l: Layout::new(state, user, flash, "Entra ID sync", "admin").admin_tab("entra"),
        configured: core.graph().is_some(),
        thumbprint: core.graph().as_ref().map(|g| g.thumbprint().to_owned()),
        enabled: core.config().entra_sync.enabled,
        attribute: core.config().entra_sync.attribute.clone(),
        last_run: fmt_time_opt(state.tz, status.last_run),
        summary,
        last_error,
        problems,
        values: entra_values::list(&core.db).await?,
        unmapped: entra_values::unmapped(&core.db).await?,
        departments: directory::list_departments(&core.db).await?,
        settings,
        preview,
        group_check,
        group: core.config().entra_sync.group(),
        held_back,
        reactivated,
    };
    Ok(Html(page.render()?))
}

#[derive(Deserialize)]
pub struct EntraSettingsForm {
    enabled: Option<String>,
    #[serde(default)]
    run_at: String,
    #[serde(default)]
    attribute: String,
    include_guests: Option<String>,
    #[serde(default)]
    group_id: String,
}

/// Check the group ID in the form, without saving it. The page comes back
/// with the form as typed.
pub async fn entra_test_group(
    State(state): State<AppState>,
    user: CurrentUser,
    Form(f): Form<EntraSettingsForm>,
) -> AppResult<Response> {
    user.require(&state, Capability::ManageSettings, "/admin/entra")
        .await?;
    // A value set in the configuration file shows disabled, so the browser
    // does not post it: test the one in effect.
    let group_id = if state
        .core
        .file_config()
        .locked
        .contains("entra_sync.group_id")
    {
        state.core.config().entra_sync.group_id.clone()
    } else {
        f.group_id.clone()
    };
    let check = entra_sync::test_group(&state.core, &user.ctx, &group_id).await?;
    Ok(
        entra_page(&state, &user, FlashMsg(None), None, Some((f, check)))
            .await?
            .into_response(),
    )
}

pub async fn save_entra_settings(
    State(state): State<AppState>,
    user: CurrentUser,
    Form(f): Form<EntraSettingsForm>,
) -> AppResult<Response> {
    user.require(&state, Capability::ManageSettings, "/admin/entra")
        .await?;
    let file = state.core.file_config();
    let changes = [
        (
            "entra_sync.enabled",
            serde_json::Value::Bool(checkbox(&f.enabled)),
        ),
        (
            "entra_sync.run_at",
            serde_json::Value::String(f.run_at.trim().to_owned()),
        ),
        (
            "entra_sync.attribute",
            serde_json::Value::String(f.attribute.trim().to_owned()),
        ),
        (
            "entra_sync.include_guests",
            serde_json::Value::Bool(checkbox(&f.include_guests)),
        ),
        (
            "entra_sync.group_id",
            serde_json::Value::String(f.group_id.trim().to_owned()),
        ),
    ]
    .into_iter()
    .filter(|(key, _)| !file.locked.contains(*key))
    .map(|(key, value)| Change {
        key: key.into(),
        value: NewValue::Set(value),
    })
    .collect();
    let r = settings::save(&state.core, &user.ctx, changes).await;
    done(&state, "/admin/entra", r, "Saved.")
}

#[derive(Deserialize)]
pub struct EntraValueForm {
    value: String,
    department_id: String,
}

pub async fn add_entra_value(
    State(state): State<AppState>,
    user: CurrentUser,
    Form(f): Form<EntraValueForm>,
) -> AppResult<Response> {
    let dept = uuid_opt(&f.department_id)?
        .ok_or_else(|| AppError::BadRequest("choose a department".into()))?;
    let r = entra_values::upsert(&state.core.db, &user.ctx, &f.value, dept).await;
    done(&state, "/admin/entra", r, "Mapping saved.")
}

#[derive(Deserialize)]
pub struct EntraRemoveForm {
    value: String,
}

pub async fn remove_entra_value(
    State(state): State<AppState>,
    user: CurrentUser,
    Form(f): Form<EntraRemoveForm>,
) -> AppResult<Response> {
    let r = entra_values::remove(&state.core.db, &user.ctx, &f.value).await;
    done(&state, "/admin/entra", r, "Mapping removed.")
}

#[derive(Deserialize)]
pub struct EntraSyncForm {
    full: Option<String>,
}

/// **Depart these N people**: depart the people the last run held back.
pub async fn entra_depart_held_back(
    State(state): State<AppState>,
    user: CurrentUser,
) -> AppResult<Response> {
    match entra_sync::depart_held_back(&state.core, &user.ctx).await {
        Ok(c) => {
            let (ok, message) = confirmed_flash(&c);
            Ok(redirect_with(&state, "/admin/entra", ok, &message))
        }
        Err(e) => done(&state, "/admin/entra", Err::<(), _>(e), ""),
    }
}

/// The flash after **Depart these N people**: green unless someone was kept
/// (a line about a local password reports a departure that happened).
fn confirmed_flash(c: &entra_sync::Confirmed) -> (bool, String) {
    // A flash is a cookie: name a few lines, the audit log has all.
    const SHOWN: usize = 5;
    let mut message = match c.departed {
        1 => "Departed 1 person.".to_owned(),
        n => format!("Departed {n} people."),
    };
    for p in c.lines.iter().take(SHOWN) {
        message.push(' ');
        message.push_str(p);
        message.push('.');
    }
    if c.lines.len() > SHOWN {
        message.push_str(&format!(
            " And {} more: see the audit log.",
            c.lines.len() - SHOWN
        ));
    }
    (c.kept == 0, message)
}

pub async fn entra_sync_now(
    State(state): State<AppState>,
    user: CurrentUser,
    Form(f): Form<EntraSyncForm>,
) -> AppResult<Response> {
    let r = entra_sync::request_sync(&state.core, &user.ctx, checkbox(&f.full)).await;
    done(
        &state,
        "/admin/entra",
        r,
        "Sync queued. Refresh this page in a minute to see the result.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn confirmed(departed: u32, kept: u32, lines: &[&str]) -> entra_sync::Confirmed {
        entra_sync::Confirmed {
            departed,
            kept,
            lines: lines.iter().map(|l| (*l).to_owned()).collect(),
        }
    }

    #[test]
    fn the_departure_flash_counts_people_and_is_red_only_when_someone_was_kept() {
        assert_eq!(
            confirmed_flash(&confirmed(1, 0, &[])),
            (true, "Departed 1 person.".to_owned())
        );
        assert_eq!(
            confirmed_flash(&confirmed(0, 0, &[])),
            (true, "Departed 0 people.".to_owned())
        );
        // A local password is reported, but the departure happened.
        let password = "P5 <p5@x.org> is no longer in the PDMS group and was departed; the \
                        account also had a local password";
        assert_eq!(
            confirmed_flash(&confirmed(3, 0, &[password])),
            (true, format!("Departed 3 people. {password}."))
        );
        let kept = "P3 <p3@x.org> is no longer in the PDMS group but was not deactivated: you \
                    cannot deactivate your own account";
        let (ok, message) = confirmed_flash(&confirmed(2, 1, &[kept]));
        assert!(!ok);
        assert_eq!(message, format!("Departed 2 people. {kept}."));
        // At most five lines; the audit log has the rest.
        let (_, message) = confirmed_flash(&confirmed(7, 0, &["a", "b", "c", "d", "e", "f", "g"]));
        assert_eq!(
            message,
            "Departed 7 people. a. b. c. d. e. And 2 more: see the audit log."
        );
    }
}
