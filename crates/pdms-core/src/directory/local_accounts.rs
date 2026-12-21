// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 PDMS contributors
//! Local (break-glass) accounts made on the server's command line:
//! `pdms create-admin` and `pdms create-local-user` (FA spec §1.2, D-124).
//! Setting a password and an authenticator code stays here, never on an
//! admin page.

use pdms_audit::{AuditValue, Category};
use pdms_authz::role_keys;
use uuid::Uuid;

use super::admin::{clean_email, clean_name, event};
use crate::Core;
use crate::auth::{password, totp};
use crate::context::Ctx;
use crate::error::{CoreError, CoreResult};
use crate::model::UserStatus;

/// Refused: `create-local-user` without an email while the setting is off.
pub const NO_EMAIL_OFF: &str = "Accounts without an email address are off \
     (Administration → Microsoft 365 → Sign-in → Local accounts). Give --email, or turn that on.";

/// What `pdms create-admin` or `pdms create-local-user` was asked to set up.
#[derive(Clone, Copy, Debug)]
pub struct LocalAccount<'a> {
    /// Used only when a new account is created.
    pub name: &'a str,
    /// Optional: an account without one signs in with its username.
    pub email: Option<&'a str>,
    pub username: Option<&'a str>,
    pub password: &'a str,
    /// Give the account the administrator role (organization-wide).
    pub admin: bool,
}

/// The account that was created or reset, and its new authenticator secret.
#[derive(Clone, Debug)]
pub struct Provisioned {
    pub user_id: Uuid,
    /// `false` when an existing account was reset.
    pub created: bool,
    pub display_name: String,
    pub email: Option<String>,
    pub username: Option<String>,
    pub totp_secret: Vec<u8>,
}

impl Provisioned {
    /// The account's name in an authenticator app: its email address, or its
    /// username without one.
    pub fn authenticator_label(&self) -> &str {
        self.email
            .as_deref()
            .or(self.username.as_deref())
            .unwrap_or(self.display_name.as_str())
    }
}

/// Create a local account, or reset the one that already has this username
/// (or, with no username given, this email address): a new password and
/// authenticator code, reactivated, signed out everywhere. A reset leaves
/// the account's name and email address as they are.
///
/// Everything is checked before anything changes. A username and an email
/// address that belong to two different accounts are refused.
pub async fn provision_local_account(
    core: &Core,
    ctx: &Ctx,
    a: LocalAccount<'_>,
) -> CoreResult<Provisioned> {
    password::validate(a.password)?;
    let email = a.email.map(clean_email).transpose()?;
    let username = a.username.map(str::trim).filter(|u| !u.is_empty());
    if email.is_none() && username.is_none() {
        return Err(CoreError::validation(
            "Give a username: an account without an email address signs in with its username.",
        ));
    }

    let by_username = match username {
        Some(u) => {
            sqlx::query_scalar!("SELECT id FROM users WHERE lower(username) = lower($1)", u)
                .fetch_optional(&core.db)
                .await?
        }
        None => None,
    };
    let by_email = match email.as_deref() {
        Some(e) => {
            sqlx::query_scalar!("SELECT id FROM users WHERE lower(email) = lower($1)", e)
                .fetch_optional(&core.db)
                .await?
        }
        None => None,
    };
    if let (Some(u), Some(e)) = (by_username, by_email)
        && u != e
    {
        return Err(CoreError::Conflict(
            "That username and that email address belong to two different accounts. \
             Nothing was changed."
                .into(),
        ));
    }
    let existing = by_username.or(by_email);
    // A new account without an email address: always for the break-glass
    // administrator, otherwise only while the setting allows it. Resetting
    // an account that already has none makes no new one.
    if existing.is_none() && email.is_none() && !a.admin && !core.config().auth.local.allow_no_email
    {
        return Err(CoreError::validation(NO_EMAIL_OFF));
    }
    // Validates the username and checks it is free for this account.
    let username = match username {
        Some(u) => super::check_username(&core.db, u, existing).await?,
        None => None,
    };

    let (user_id, created) = match existing {
        Some(id) => {
            let detail = super::get_user(&core.db, id).await?;
            if detail.user.status != UserStatus::Active {
                super::set_user_status(&core.db, ctx, id, UserStatus::Active).await?;
            }
            (id, false)
        }
        None => {
            let name = clean_name(a.name, "display name")?;
            let id = match email.as_deref() {
                Some(e) => super::create_user(&core.db, ctx, &name, e, None).await?,
                None => {
                    // The username must go in with the account: an account
                    // needs an email address or a username (users_sign_in_name).
                    let Some(u) = username.as_deref() else {
                        return Err(CoreError::internal("username checked above"));
                    };
                    create_without_email(core, ctx, &name, u).await?
                }
            };
            (id, true)
        }
    };

    let secret = totp::generate_secret();
    super::set_local_credentials(
        &core.db,
        &core.keys,
        ctx,
        user_id,
        a.password,
        Some(&secret),
    )
    .await?;
    if let Some(u) = username.as_deref() {
        // No change (and no audit) when it already has this username.
        super::set_username(&core.db, ctx, user_id, Some(u)).await?;
    }
    if a.admin {
        let admin_role = super::role_id_by_key(&core.db, role_keys::ADMIN).await?;
        let detail = super::get_user(&core.db, user_id).await?;
        if !detail
            .roles
            .iter()
            .any(|r| r.role_id == admin_role && r.department_id.is_none())
        {
            super::assign_role(&core.db, ctx, user_id, admin_role, None).await?;
        }
    }

    let detail = super::get_user(&core.db, user_id).await?;
    Ok(Provisioned {
        user_id,
        created,
        display_name: detail.user.display_name,
        email: detail.user.email,
        username: detail.user.username,
        totp_secret: secret,
    })
}

/// A new account with a username and no email address, audited in the same
/// transaction. Its local sign-in is set straight after.
async fn create_without_email(
    core: &Core,
    ctx: &Ctx,
    name: &str,
    username: &str,
) -> CoreResult<Uuid> {
    let id = Uuid::now_v7();
    let mut tx = core.db.begin().await?;
    sqlx::query!(
        "INSERT INTO users (id, display_name, email, username) VALUES ($1, $2, NULL, $3)",
        id,
        name,
        username
    )
    .execute(&mut *tx)
    .await
    .map_err(|e| CoreError::conflict_on_unique(e, "That username is already in use."))?;
    let e = event(ctx, Category::Admin, "user.created", "user")
        .object(id, Some(name))
        .change("display_name", AuditValue::Null, name)
        .change("username", AuditValue::Null, username);
    pdms_audit::append(&mut tx, vec![e]).await?;
    tx.commit().await?;
    Ok(id)
}
