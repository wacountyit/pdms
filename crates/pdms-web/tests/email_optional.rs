// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 PDMS contributors
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::field_reassign_with_default
)]
//! Accounts without an email address in the admin pages (FA spec §1.3 to
//! §1.5, D-124): the setting, clearing an address on the user page, the
//! warning, and how such an account is shown.

mod support;

use axum::http::StatusCode;
use pdms_core::directory::{self, LocalAccount};
use support::*;
use uuid::Uuid;

const NO_ADMIN_EMAIL: &str = "No active administrator has an email address";

/// An administrator with an email address, signed in.
async fn admin(app: &App) -> Browser {
    let (_, secret) = user(&app.core, "admin@x.org", None, Some("admin")).await;
    let mut b = Browser::new(app);
    b.login("admin@x.org", &secret).await;
    b
}

/// A break-glass administrator without an email address, as
/// `pdms create-admin --username <name>` makes it; returns (id, totp secret).
async fn emailless_admin(app: &App, username: &str) -> (Uuid, Vec<u8>) {
    let done = directory::provision_local_account(
        &app.core,
        &system(),
        LocalAccount {
            name: "Break Glass",
            email: None,
            username: Some(username),
            password: PW,
            admin: true,
        },
    )
    .await
    .unwrap();
    (done.user_id, done.totp_secret)
}

/// A user with local sign-in and a username (no role).
async fn local_with_username(app: &App, email: &str, username: &str) -> Uuid {
    let (id, _) = user(&app.core, email, None, None).await;
    directory::set_username(&app.core.db, &system(), id, Some(username))
        .await
        .unwrap();
    id
}

async fn email_of(app: &App, id: Uuid) -> Option<String> {
    directory::get_user(&app.core.db, id)
        .await
        .unwrap()
        .user
        .email
}

/// Save a user's profile from its page, as the browser would.
async fn save_profile(b: &mut Browser, id: Uuid, name: &str, email: &str) -> Resp {
    let page = b.get(&format!("/admin/users/{id}")).await;
    assert_eq!(page.status, StatusCode::OK);
    b.post(
        &format!("/admin/users/{id}"),
        &[
            ("_csrf", &page.csrf()),
            ("display_name", name),
            ("email", email),
        ],
    )
    .await
}

async fn set_switch(b: &mut Browser, on: bool) -> Resp {
    let page = b.get("/admin/sign-in").await;
    let csrf = page.csrf();
    let mut form = vec![("_csrf", csrf.as_str())];
    if on {
        form.push(("allow_no_email", "true"));
    }
    b.post("/admin/sign-in/local-accounts", &form).await
}

#[tokio::test]
async fn the_switch_is_off_by_default_and_saved_and_audited() {
    let app = app().await;
    let mut b = admin(&app).await;
    let page = b.get("/admin/sign-in").await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(
        page.body
            .contains("Allow accounts without an email address")
    );
    assert!(!page.body.contains(
        r#"name="allow_no_email" value="true" aria-describedby="si-noemail-help" checked"#
    ));
    assert!(!app.core.config().auth.local.allow_no_email);

    let r = set_switch(&mut b, true).await;
    assert!(r.status.is_redirection());
    assert!(
        app.core.config().auth.local.allow_no_email,
        "applied at once"
    );
    assert!(
        actions(&app.core)
            .await
            .contains(&"settings.changed".to_owned())
    );
    let page = b.get("/admin/sign-in").await;
    assert!(
        page.body
            .contains(r#"aria-describedby="si-noemail-help" checked"#)
    );

    set_switch(&mut b, false).await;
    assert!(!app.core.config().auth.local.allow_no_email);
}

#[tokio::test]
async fn a_value_in_the_configuration_file_locks_the_switch() {
    let mut c = config();
    c.auth.local.allow_no_email = false;
    c.locked.insert("auth.local.allow_no_email".into());
    let app = app_with(c).await;
    let mut b = admin(&app).await;
    let page = b.get("/admin/sign-in").await;
    assert!(page.body.contains("si-noemail-help\" disabled"));
    assert!(page.body.contains("Set in the configuration file"));
    set_switch(&mut b, true).await;
    assert!(!app.core.config().auth.local.allow_no_email, "not changed");
}

#[tokio::test]
async fn an_email_can_be_cleared_only_while_the_setting_allows_it() {
    let app = app().await;
    let mut b = admin(&app).await;
    let local = local_with_username(&app, "kiosk@x.org", "kiosk").await;
    let sso_only = directory::create_user(&app.core.db, &system(), "Sso", "sso@x.org", None)
        .await
        .unwrap();

    // Off (the default): the field is required, and a blank post is refused.
    let page = b.get(&format!("/admin/users/{local}")).await;
    assert!(
        page.body
            .contains(r#"type="email" value="kiosk@x.org" required"#)
    );
    save_profile(&mut b, local, "Kiosk", "").await;
    assert_eq!(email_of(&app, local).await.as_deref(), Some("kiosk@x.org"));

    // On: allowed for an account with local sign-in and a username...
    set_switch(&mut b, true).await;
    let page = b.get(&format!("/admin/users/{local}")).await;
    assert!(
        !page
            .body
            .contains(r#"type="email" value="kiosk@x.org" required"#)
    );
    assert!(page.body.contains("Optional for this account"));
    let r = save_profile(&mut b, local, "Kiosk", "").await;
    assert!(r.status.is_redirection());
    assert_eq!(email_of(&app, local).await, None);
    let page = b.get(&format!("/admin/users/{local}")).await;
    assert!(page.body.contains("No email address"));

    // ...but not for one that signs in only with Microsoft.
    let page = b.get(&format!("/admin/users/{sso_only}")).await;
    assert!(
        page.body
            .contains(r#"type="email" value="sso@x.org" required"#)
    );
    save_profile(&mut b, sso_only, "Sso", "").await;
    assert_eq!(email_of(&app, sso_only).await.as_deref(), Some("sso@x.org"));

    // Off again: the account keeps no email, and its profile still saves.
    set_switch(&mut b, false).await;
    let r = save_profile(&mut b, local, "Kiosk Renamed", "").await;
    assert!(r.status.is_redirection());
    let got = directory::get_user(&app.core.db, local).await.unwrap();
    assert_eq!(got.user.display_name, "Kiosk Renamed");
    assert_eq!(got.user.email, None);
}

#[tokio::test]
async fn the_new_user_form_still_needs_an_email() {
    let app = app().await;
    let mut b = admin(&app).await;
    set_switch(&mut b, true).await;
    let page = b.get("/admin/users").await;
    let before = directory::list_users(&app.core.db, "", 100)
        .await
        .unwrap()
        .len();
    b.post(
        "/admin/users",
        &[
            ("_csrf", &page.csrf()),
            ("display_name", "Nobody"),
            ("email", ""),
        ],
    )
    .await;
    let after = directory::list_users(&app.core.db, "", 100)
        .await
        .unwrap()
        .len();
    assert_eq!(after, before);
}

#[tokio::test]
async fn an_account_without_an_email_is_shown_with_its_username() {
    let app = app().await;
    let mut b = admin(&app).await;
    let (keyholder, _) = emailless_admin(&app, "keyholder").await;

    let page = b.get("/admin/users").await;
    assert!(page.body.contains("No email address"));
    let page = b.get(&format!("/admin/users/{keyholder}")).await;
    assert!(page.body.contains("This account has no email address"));
    assert!(page.body.contains("its local sign-in can't be removed"));

    // Pickers: "Name (username)".
    let group = directory::create_group(&app.core.db, &system(), "Ops", "")
        .await
        .unwrap();
    let page = b.get(&format!("/admin/groups/{group}")).await;
    assert!(
        page.body.contains("Break Glass (keyholder)"),
        "{}",
        page.body
    );

    // Reports that list accounts render without an address.
    for key in ["access_roles", "orphaned_accounts"] {
        let r = b.get(&format!("/reports/{key}")).await;
        assert_eq!(r.status, StatusCode::OK, "{key}");
        let r = b.get(&format!("/reports/{key}.csv")).await;
        assert_eq!(r.status, StatusCode::OK, "{key}.csv");
    }
}

#[tokio::test]
async fn administration_warns_when_no_administrator_has_an_email() {
    let app = app().await;
    let (_, secret) = emailless_admin(&app, "keyholder").await;
    let mut b = Browser::new(&app);
    b.login("keyholder", &secret).await;
    assert!(b.has_session(), "signs in with the username");

    for path in ["/admin/users", "/admin/email"] {
        let page = b.get(path).await;
        assert!(page.body.contains(NO_ADMIN_EMAIL), "{path}");
    }

    // An inactive administrator with an email doesn't count...
    let (other, _) = user(&app.core, "other-admin@x.org", None, Some("admin")).await;
    directory::set_user_status(
        &app.core.db,
        &system(),
        other,
        pdms_core::model::UserStatus::Disabled,
    )
    .await
    .unwrap();
    assert!(b.get("/admin/users").await.body.contains(NO_ADMIN_EMAIL));

    // ...an active one does.
    directory::set_user_status(
        &app.core.db,
        &system(),
        other,
        pdms_core::model::UserStatus::Active,
    )
    .await
    .unwrap();
    assert!(!b.get("/admin/users").await.body.contains(NO_ADMIN_EMAIL));
    assert!(!b.get("/admin/email").await.body.contains(NO_ADMIN_EMAIL));
}
