// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 PDMS contributors
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::field_reassign_with_default
)]
//! Accounts without an email address (FA spec, D-124): the rules that keep a
//! way to sign in, and mail that is skipped instead of failing.

mod common;

use std::sync::Arc;

use chrono::{DateTime, Utc};
use common::{audit_actions, system, user_in_new_department};
use pdms_core::auth::local::login;
use pdms_core::config::Secret;
use pdms_core::documents::{self, DocumentStatus, MetadataInput, NewDocument, types};
use pdms_core::notifications::mailer::MemoryMailer;
use pdms_core::notifications::{self, delivery};
use pdms_core::{ClientInfo, Config, Core, CoreError, directory, schedule};
use pdms_testkit::TestDb;
use uuid::Uuid;

const PW: &str = "correct horse battery staple";
const NEEDS_USERNAME: &str = "This account has no email address, so it needs a username to sign in. Add an email address first.";

/// A core whose local sign-in does not require an authenticator code.
async fn core_no_totp() -> (Core, TestDb) {
    let db = pdms_testkit::test_db().await;
    let mut config = Config::default();
    config.secret_key = Secret::new(common::MASTER_KEY);
    config.auth.local.require_totp = false;
    let dir = std::env::temp_dir().join(format!("pdms-test-{}", Uuid::new_v4()));
    config.storage.local_path = dir.join("blobs");
    config.storage.spool_path = dir.join("spool");
    let core = Core::new(db.app.clone(), config).unwrap();
    (core, db)
}

/// A user with local sign-in, in a new department; returns (user, department).
async fn local_user(core: &Core, code: &str, email: &str) -> (Uuid, Uuid) {
    let (user, dept) = user_in_new_department(core, code, email).await;
    directory::set_local_credentials(&core.db, &core.keys, &system(), user, PW, None)
        .await
        .unwrap();
    (user, dept)
}

/// A local account with a username and no email address, the way an
/// administrator gets one: set a username, then clear the address.
async fn emailless_user(core: &Core, code: &str, username: &str) -> (Uuid, Uuid) {
    let email = format!("{username}@example.org");
    let (user, dept) = local_user(core, code, &email).await;
    directory::set_username(&core.db, &system(), user, Some(username))
        .await
        .unwrap();
    directory::update_user(&core.db, &system(), user, username, None)
        .await
        .unwrap();
    (user, dept)
}

fn validation_message<T: std::fmt::Debug>(r: Result<T, CoreError>) -> String {
    match r {
        Err(CoreError::Validation(m)) => m,
        other => panic!("expected a validation error, got {other:?}"),
    }
}

#[tokio::test]
async fn the_database_requires_an_email_or_a_username() {
    let (core, _db) = core_no_totp().await;
    let (user, _) = local_user(&core, "A", "a@example.org").await;
    let clear = || {
        sqlx::query("UPDATE users SET email = NULL WHERE id = $1")
            .bind(user)
            .execute(&core.db)
    };
    match clear().await {
        Err(sqlx::Error::Database(e)) => assert_eq!(e.constraint(), Some("users_sign_in_name")),
        other => panic!("expected the users_sign_in_name constraint, got {other:?}"),
    }
    directory::set_username(&core.db, &system(), user, Some("alpha"))
        .await
        .unwrap();
    clear().await.unwrap();
}

#[tokio::test]
async fn clearing_an_email_needs_a_username_and_is_audited() {
    let (core, _db) = core_no_totp().await;
    let (user, _) = local_user(&core, "A", "a@example.org").await;

    // No username yet: refused, nothing changed.
    let msg =
        validation_message(directory::update_user(&core.db, &system(), user, "Alpha", None).await);
    assert!(
        msg.contains("needs an email address or a username"),
        "{msg}"
    );
    let got = directory::get_user(&core.db, user).await.unwrap();
    assert_eq!(got.user.email.as_deref(), Some("a@example.org"));

    // An empty string is still an invalid address, not "clear it".
    assert!(matches!(
        directory::update_user(&core.db, &system(), user, "Alpha", Some("")).await,
        Err(CoreError::Validation(_))
    ));

    directory::set_username(&core.db, &system(), user, Some("alpha"))
        .await
        .unwrap();
    directory::update_user(&core.db, &system(), user, "a@example.org", None)
        .await
        .unwrap();
    let got = directory::get_user(&core.db, user).await.unwrap();
    assert_eq!(got.user.email, None);
    assert_eq!(got.user.label(), "a@example.org (alpha)");

    let changes: serde_json::Value = sqlx::query_scalar(
        "SELECT changes FROM audit_log WHERE action = 'user.updated' ORDER BY seq DESC LIMIT 1",
    )
    .fetch_one(&core.db)
    .await
    .unwrap();
    assert_eq!(
        changes,
        serde_json::json!([{"field": "email", "before": "a@example.org", "after": null}])
    );

    // An address can be given back.
    directory::update_user(&core.db, &system(), user, "Alpha", Some("a2@example.org"))
        .await
        .unwrap();
    let got = directory::get_user(&core.db, user).await.unwrap();
    assert_eq!(got.user.email.as_deref(), Some("a2@example.org"));
}

#[tokio::test]
async fn an_account_without_an_email_signs_in_by_username() {
    let (core, _db) = core_no_totp().await;
    emailless_user(&core, "A", "keyholder").await;
    let c = ClientInfo::default();
    login(&core, "keyholder", PW, "", &c).await.unwrap();
    login(&core, "KEYHOLDER", PW, "", &c).await.unwrap();
    // Its old address, or anything with an @, finds nothing.
    assert!(
        login(&core, "keyholder@example.org", PW, "", &c)
            .await
            .is_err()
    );
    assert!(login(&core, "", PW, "", &c).await.is_err());
}

#[tokio::test]
async fn the_last_way_to_sign_in_cannot_be_removed() {
    let (core, _db) = core_no_totp().await;
    let (user, _) = emailless_user(&core, "A", "keyholder").await;
    let before = audit_actions(&core).await.len();

    // Clearing the username.
    for cleared in [None, Some("  ")] {
        let msg =
            validation_message(directory::set_username(&core.db, &system(), user, cleared).await);
        assert_eq!(msg, NEEDS_USERNAME);
    }
    // Removing local sign-in, which would clear the username.
    let msg =
        validation_message(directory::remove_local_credentials(&core.db, &system(), user).await);
    assert_eq!(msg, NEEDS_USERNAME);

    // Nothing changed, nothing audited.
    let got = directory::get_user(&core.db, user).await.unwrap();
    assert_eq!(got.user.username.as_deref(), Some("keyholder"));
    assert!(got.user.has_local_login);
    assert_eq!(audit_actions(&core).await.len(), before);

    // Renaming is fine; with an address back, the username can go too.
    directory::set_username(&core.db, &system(), user, Some("keyholder2"))
        .await
        .unwrap();
    directory::update_user(&core.db, &system(), user, "K", Some("k@example.org"))
        .await
        .unwrap();
    directory::remove_local_credentials(&core.db, &system(), user)
        .await
        .unwrap();
    let got = directory::get_user(&core.db, user).await.unwrap();
    assert_eq!(got.user.username, None);
    assert!(!got.user.has_local_login);
}

fn morning(core: &Core) -> DateTime<Utc> {
    schedule::local_today(Utc::now(), core.config().timezone())
        .and_hms_opt(16, 0, 0)
        .unwrap()
        .and_utc()
}

/// A document owned by `owner` whose review is due today, so the default
/// rules notify its owner in PDMS and by email.
async fn due_document(core: &Core, dept: Uuid, owner: Uuid) -> Uuid {
    let other = types::type_by_key(&core.db, "other").await.unwrap().id;
    documents::create(
        core,
        &system(),
        NewDocument {
            visibility: Default::default(),
            metadata: MetadataInput {
                title: "Due today".into(),
                document_type_id: other,
                department_id: dept,
                next_review_date: Some(schedule::local_today(Utc::now(), core.config().timezone())),
                ..Default::default()
            },
            owner_id: owner,
            status: DocumentStatus::Active,
            tags: vec![],
            file: None,
            note: String::new(),
        },
    )
    .await
    .unwrap()
}

/// (channel, status, skip_reason) of every delivery to `user`.
async fn deliveries_to(core: &Core, user: Uuid) -> Vec<(String, String, Option<String>)> {
    sqlx::query_as(
        "SELECT channel::text, status::text, skip_reason FROM notification_deliveries
          WHERE user_id = $1 ORDER BY channel::text",
    )
    .bind(user)
    .fetch_all(&core.db)
    .await
    .unwrap()
}

#[tokio::test]
async fn an_account_without_an_email_gets_in_app_notices_only() {
    let (core, _db) = core_no_totp().await;
    let mail = MemoryMailer::default();
    core.set_mailer(Arc::new(mail.clone()));
    let (owner, dept) = emailless_user(&core, "A", "keyholder").await;
    due_document(&core, dept, owner).await;

    notifications::plan(&core, morning(&core)).await.unwrap();
    assert_eq!(
        deliveries_to(&core, owner).await,
        vec![
            (
                "email".to_owned(),
                "skipped".to_owned(),
                Some("no email address".to_owned())
            ),
            ("in_app".to_owned(), "sent".to_owned(), None),
        ]
    );
    let email_jobs: i64 =
        sqlx::query_scalar("SELECT count(*) FROM jobs WHERE kind = 'notifications.email'")
            .fetch_one(&core.db)
            .await
            .unwrap();
    assert_eq!(email_jobs, 0);
    assert!(mail.messages().is_empty());
}

#[tokio::test]
async fn mail_queued_before_the_address_was_cleared_is_skipped_not_failed() {
    let (core, _db) = core_no_totp().await;
    let mail = MemoryMailer::default();
    core.set_mailer(Arc::new(mail.clone()));
    let (owner, dept) = local_user(&core, "A", "keyholder@example.org").await;
    due_document(&core, dept, owner).await;
    notifications::plan(&core, morning(&core)).await.unwrap();
    let pending: Uuid = sqlx::query_scalar(
        "SELECT id FROM notification_deliveries
          WHERE user_id = $1 AND channel = 'email' AND status = 'pending'",
    )
    .bind(owner)
    .fetch_one(&core.db)
    .await
    .unwrap();

    directory::set_username(&core.db, &system(), owner, Some("keyholder"))
        .await
        .unwrap();
    directory::update_user(&core.db, &system(), owner, "Keyholder", None)
        .await
        .unwrap();

    delivery::send_email(&core, pending, "test").await.unwrap();
    let (status, reason, attempts): (String, Option<String>, i32) = sqlx::query_as(
        "SELECT status::text, skip_reason, attempts FROM notification_deliveries WHERE id = $1",
    )
    .bind(pending)
    .fetch_one(&core.db)
    .await
    .unwrap();
    assert_eq!(status, "skipped");
    assert_eq!(reason.as_deref(), Some("no email address"));
    assert_eq!(attempts, 0);
    assert!(mail.messages().is_empty());
}
