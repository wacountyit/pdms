// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 PDMS contributors
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::field_reassign_with_default
)]
//! `pdms create-admin` (and later `create-local-user`): local accounts made
//! on the server's command line, with or without an email address (FA spec
//! §1.2, D-124).

mod common;

use common::{audit_actions, system, user_in_new_department};
use pdms_authz::role_keys;
use pdms_core::auth::local::login;
use pdms_core::config::Secret;
use pdms_core::directory::{self, LocalAccount};
use pdms_core::{ClientInfo, Config, Core, CoreError};
use pdms_testkit::TestDb;
use uuid::Uuid;

const PW: &str = "correct horse battery staple";
const PW2: &str = "another long enough password";

/// A core whose local sign-in does not require an authenticator code, so the
/// tests can sign in with the password alone.
async fn core_no_totp() -> (Core, TestDb) {
    core_with(false).await
}

/// The same, with "Allow accounts without an email address" on or off.
async fn core_with(allow_no_email: bool) -> (Core, TestDb) {
    let db = pdms_testkit::test_db().await;
    let mut config = Config::default();
    config.auth.local.allow_no_email = allow_no_email;
    config.secret_key = Secret::new(common::MASTER_KEY);
    config.auth.local.require_totp = false;
    let dir = std::env::temp_dir().join(format!("pdms-test-{}", Uuid::new_v4()));
    config.storage.local_path = dir.join("blobs");
    config.storage.spool_path = dir.join("spool");
    let core = Core::new(db.app.clone(), config).unwrap();
    (core, db)
}

fn account<'a>(
    email: Option<&'a str>,
    username: Option<&'a str>,
    password: &'a str,
) -> LocalAccount<'a> {
    LocalAccount {
        name: "Break Glass",
        email,
        username,
        password,
        admin: true,
    }
}

async fn is_global_admin(core: &Core, user: Uuid) -> bool {
    let admin = directory::role_id_by_key(&core.db, role_keys::ADMIN)
        .await
        .unwrap();
    directory::get_user(&core.db, user)
        .await
        .unwrap()
        .roles
        .iter()
        .any(|r| r.role_id == admin && r.department_id.is_none())
}

#[tokio::test]
async fn an_administrator_can_be_created_without_an_email() {
    let (core, _db) = core_no_totp().await;
    let done =
        directory::provision_local_account(&core, &system(), account(None, Some("keyholder"), PW))
            .await
            .unwrap();
    assert!(done.created);
    assert_eq!(done.email, None);
    assert_eq!(done.username.as_deref(), Some("keyholder"));
    assert_eq!(done.authenticator_label(), "keyholder");

    let got = directory::get_user(&core.db, done.user_id).await.unwrap();
    assert_eq!(got.user.email, None);
    assert!(got.user.has_local_login);
    assert!(is_global_admin(&core, done.user_id).await);
    login(&core, "keyholder", PW, "", &ClientInfo::default())
        .await
        .unwrap();

    // Created with a username and no address, in one audited step.
    let changes: serde_json::Value = sqlx::query_scalar(
        "SELECT changes FROM audit_log WHERE action = 'user.created' AND object_id = $1",
    )
    .bind(done.user_id.to_string())
    .fetch_one(&core.db)
    .await
    .unwrap();
    assert_eq!(
        changes,
        serde_json::json!([
            {"field": "display_name", "before": null, "after": "Break Glass"},
            {"field": "username", "before": null, "after": "keyholder"},
        ])
    );
}

#[tokio::test]
async fn running_it_again_resets_the_account_with_that_username() {
    let (core, _db) = core_no_totp().await;
    let first =
        directory::provision_local_account(&core, &system(), account(None, Some("keyholder"), PW))
            .await
            .unwrap();
    // Another administrator, so this one may be disabled.
    directory::provision_local_account(&core, &system(), account(None, Some("second"), PW))
        .await
        .unwrap();
    directory::set_user_status(
        &core.db,
        &system(),
        first.user_id,
        pdms_core::model::UserStatus::Disabled,
    )
    .await
    .unwrap();

    let again =
        directory::provision_local_account(&core, &system(), account(None, Some("KeyHolder"), PW2))
            .await
            .unwrap();
    assert_eq!(again.user_id, first.user_id);
    assert!(!again.created);
    assert_ne!(again.totp_secret, first.totp_secret);

    // Reactivated, with the new password only.
    let c = ClientInfo::default();
    login(&core, "keyholder", PW2, "", &c).await.unwrap();
    assert!(login(&core, "keyholder", PW, "", &c).await.is_err());
    let accounts: i64 = sqlx::query_scalar("SELECT count(*) FROM users")
        .fetch_one(&core.db)
        .await
        .unwrap();
    assert_eq!(accounts, 2);
    let got = directory::get_user(&core.db, first.user_id).await.unwrap();
    assert_eq!(got.user.status, pdms_core::model::UserStatus::Active);
}

#[tokio::test]
async fn an_email_still_works_and_a_reset_by_email_adds_the_username() {
    let (core, _db) = core_no_totp().await;
    let done = directory::provision_local_account(
        &core,
        &system(),
        account(Some("it-admin@example.org"), None, PW),
    )
    .await
    .unwrap();
    assert_eq!(done.authenticator_label(), "it-admin@example.org");
    assert_eq!(done.username, None);

    let again = directory::provision_local_account(
        &core,
        &system(),
        account(Some("IT-Admin@example.org"), Some("sysadmin"), PW2),
    )
    .await
    .unwrap();
    assert_eq!(again.user_id, done.user_id);
    assert_eq!(again.username.as_deref(), Some("sysadmin"));
    assert_eq!(again.email.as_deref(), Some("it-admin@example.org"));
    login(&core, "sysadmin", PW2, "", &ClientInfo::default())
        .await
        .unwrap();
}

#[tokio::test]
async fn a_username_and_an_email_of_two_accounts_change_nothing() {
    let (core, _db) = core_no_totp().await;
    directory::provision_local_account(&core, &system(), account(None, Some("keyholder"), PW))
        .await
        .unwrap();
    let (other, _) = user_in_new_department(&core, "A", "someone@example.org").await;
    let before = audit_actions(&core).await.len();

    match directory::provision_local_account(
        &core,
        &system(),
        account(Some("someone@example.org"), Some("keyholder"), PW2),
    )
    .await
    {
        Err(CoreError::Conflict(m)) => assert!(m.contains("two different accounts"), "{m}"),
        other => panic!("expected a conflict, got {other:?}"),
    }
    assert_eq!(audit_actions(&core).await.len(), before);
    assert!(!is_global_admin(&core, other).await);
    login(&core, "keyholder", PW, "", &ClientInfo::default())
        .await
        .unwrap();
}

#[tokio::test]
async fn bad_requests_are_refused_before_anything_changes() {
    let (core, _db) = core_no_totp().await;
    let cases = [
        (account(None, None, PW), "neither an email nor a username"),
        (
            account(None, Some("  "), PW),
            "a blank username and no email",
        ),
        (account(None, Some("has space"), PW), "an invalid username"),
        (
            account(Some("not-an-address"), Some("ok-name"), PW),
            "an invalid email",
        ),
        (
            account(None, Some("keyholder"), "short"),
            "a short password",
        ),
    ];
    for (a, why) in cases {
        assert!(
            matches!(
                directory::provision_local_account(&core, &system(), a).await,
                Err(CoreError::Validation(_))
            ),
            "{why}"
        );
    }
    assert!(audit_actions(&core).await.is_empty());
    let accounts: i64 = sqlx::query_scalar("SELECT count(*) FROM users")
        .fetch_one(&core.db)
        .await
        .unwrap();
    assert_eq!(accounts, 0);
}

#[tokio::test]
async fn without_the_admin_flag_roles_are_left_alone() {
    // Without an email, so the setting must be on.
    let (core, _db) = core_with(true).await;
    let done = directory::provision_local_account(
        &core,
        &system(),
        LocalAccount {
            admin: false,
            ..account(None, Some("kiosk"), PW)
        },
    )
    .await
    .unwrap();
    assert!(!is_global_admin(&core, done.user_id).await);
    assert!(
        directory::get_user(&core.db, done.user_id)
            .await
            .unwrap()
            .roles
            .is_empty()
    );
}

fn local_user<'a>(email: Option<&'a str>, username: Option<&'a str>) -> LocalAccount<'a> {
    LocalAccount {
        admin: false,
        ..account(email, username, PW)
    }
}

#[tokio::test]
async fn create_local_user_needs_the_setting_to_leave_out_the_email() {
    let (core, _db) = core_with(false).await;
    match directory::provision_local_account(&core, &system(), local_user(None, Some("kiosk")))
        .await
    {
        Err(CoreError::Validation(m)) => assert_eq!(m, directory::NO_EMAIL_OFF),
        other => panic!("expected a validation error, got {other:?}"),
    }
    assert!(audit_actions(&core).await.is_empty());

    // With an email it works whatever the setting, and gives no role.
    let done = directory::provision_local_account(
        &core,
        &system(),
        local_user(Some("kiosk@example.org"), Some("kiosk")),
    )
    .await
    .unwrap();
    assert!(!is_global_admin(&core, done.user_id).await);

    // The break-glass administrator never needs the setting.
    directory::provision_local_account(&core, &system(), account(None, Some("keyholder"), PW))
        .await
        .unwrap();
}

#[tokio::test]
async fn with_the_setting_on_a_local_user_can_have_no_email() {
    let (core, _db) = core_with(true).await;
    let done =
        directory::provision_local_account(&core, &system(), local_user(None, Some("kiosk")))
            .await
            .unwrap();
    assert_eq!(done.email, None);
    assert!(!is_global_admin(&core, done.user_id).await);
    login(&core, "kiosk", PW, "", &ClientInfo::default())
        .await
        .unwrap();
}

#[tokio::test]
async fn resetting_an_account_that_has_no_email_needs_no_setting() {
    let (core, _db) = core_with(false).await;
    // Made while the break-glass rule allowed it, then reset as a local user
    // with the setting off: no new email-less account, so it is allowed.
    let first =
        directory::provision_local_account(&core, &system(), account(None, Some("keyholder"), PW))
            .await
            .unwrap();
    let again = directory::provision_local_account(
        &core,
        &system(),
        LocalAccount {
            password: PW2,
            ..local_user(None, Some("keyholder"))
        },
    )
    .await
    .unwrap();
    assert_eq!(again.user_id, first.user_id);
    // A reset leaves roles alone: still an administrator.
    assert!(is_global_admin(&core, again.user_id).await);
}
