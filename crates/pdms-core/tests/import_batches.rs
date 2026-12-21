// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 PDMS contributors
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::field_reassign_with_default
)]
//! Bulk import, phase 3: imports started on the Import page (BI spec §1.2,
//! §3.9; D-125). Batches, their files, the checks, the worker's runs, stop,
//! resume, cancel and the clean-up. The page itself is phase 4.

mod common;

use std::path::Path;
use std::time::Duration;

use common::*;
use pdms_authz::{Permission, Scope, Subject};
use pdms_core::config::Secret;
use pdms_core::import::Defaults;
use pdms_core::import::batch::{self, BatchState};
use pdms_core::model::UserStatus;
use pdms_core::{Config, Core, CoreError, Ctx, acl, directory};
use pdms_testkit::TestDb;
use uuid::Uuid;

/// A core with its own import folder and these batch limits.
async fn core_with(max_files: u32, max_bytes: u64) -> (Core, TestDb) {
    let db = pdms_testkit::test_db().await;
    let mut config = Config::default();
    config.secret_key = Secret::new(MASTER_KEY);
    let dir = std::env::temp_dir().join(format!("pdms-test-{}", Uuid::new_v4()));
    config.storage.local_path = dir.join("blobs");
    config.storage.spool_path = dir.join("spool");
    config.storage.import_path = dir.join("import");
    config.import.max_batch_files = max_files;
    config.import.max_batch_bytes = max_bytes;
    (Core::new(db.app.clone(), config).unwrap(), db)
}

async fn core() -> (Core, TestDb) {
    core_with(2_000, 1 << 30).await
}

struct World {
    admin: Uuid,
    owner: Uuid,
    ops: Uuid,
}

/// Members of `dept` may create documents there.
async fn members_create(core: &Core, dept: Uuid) {
    acl::grant(
        &core.db,
        &system(),
        Subject::Department(dept),
        Scope::Department(dept),
        Permission::Create,
        None,
        "test",
    )
    .await
    .unwrap();
}

/// The OPS department with its owner, and a global administrator who is a
/// member of it, so may create its documents.
async fn world(core: &Core) -> World {
    let (owner, dept) = user_in_new_department(core, "OPS", "owner@x.org").await;
    members_create(core, dept).await;
    let admin = directory::create_user(&core.db, &system(), "Admin", "admin@x.org", Some(dept))
        .await
        .unwrap();
    let role = directory::role_id_by_key(&core.db, "admin").await.unwrap();
    directory::assign_role(&core.db, &system(), admin, role, None)
        .await
        .unwrap();
    World {
        admin,
        owner,
        ops: dept,
    }
}

async fn admin_ctx(core: &Core, w: &World) -> Ctx {
    as_user(core, w.admin).await
}

const CSV: &str = "title,type,department,owner,file,reference\n\
                   Lease,other,OPS,owner@x.org,Leases/2019/a.pdf,R1\n\
                   Policy,other,OPS,owner@x.org,b.pdf,R2\n\
                   Paper record,other,OPS,owner@x.org,,R3\n";

async fn new_batch(core: &Core, ctx: &Ctx, csv: &str) -> Uuid {
    batch::create(core, ctx, "docs.csv", csv.as_bytes(), Defaults::default())
        .await
        .unwrap()
}

async fn add(core: &Core, ctx: &Ctx, id: Uuid, files: &[(&str, Vec<u8>)]) -> Vec<batch::AddedFile> {
    let mut uploads = Vec::new();
    for (name, bytes) in files {
        uploads.push(upload(core, name, bytes).await);
    }
    batch::add_files(core, ctx, id, uploads).await.unwrap()
}

async fn state(core: &Core, ctx: &Ctx, id: Uuid) -> BatchState {
    batch::get(core, ctx, id).await.unwrap().state
}

/// Run the worker's job for this batch until it leaves Importing.
async fn run_to_end(core: &Core, id: Uuid, budget: Duration) -> usize {
    let mut runs = 0;
    loop {
        batch::run_batch_with(core, id, false, budget)
            .await
            .unwrap();
        runs += 1;
        let s: String = sqlx::query_scalar("SELECT state FROM import_batches WHERE id = $1")
            .bind(id)
            .fetch_one(&core.db)
            .await
            .unwrap();
        if s != "importing" || runs > 50 {
            return runs;
        }
    }
}

async fn documents(core: &Core) -> Vec<(String, Option<Uuid>)> {
    sqlx::query_as(
        "SELECT title, created_by FROM documents WHERE deleted_at IS NULL ORDER BY title",
    )
    .fetch_all(&core.db)
    .await
    .unwrap()
}

fn dir_exists(p: &Path) -> bool {
    p.exists()
}

#[tokio::test]
async fn only_global_administrators_use_batches() {
    let (core, _db) = core().await;
    let w = world(&core).await;
    let plain = as_user(&core, w.owner).await;
    // A department-scoped administrator isn't a global one.
    let (dept_admin, dept) = user_in_new_department(&core, "HR", "hr@x.org").await;
    let role = directory::role_id_by_key(&core.db, "admin").await.unwrap();
    directory::assign_role(&core.db, &system(), dept_admin, role, Some(dept))
        .await
        .unwrap();
    let dept_admin = as_user(&core, dept_admin).await;
    for ctx in [&plain, &dept_admin, &system()] {
        let err = batch::create(&core, ctx, "docs.csv", CSV.as_bytes(), Defaults::default())
            .await
            .unwrap_err();
        assert!(matches!(err, CoreError::Forbidden(_)), "{err:?}");
        assert!(matches!(
            batch::list(&core, ctx, 10).await.unwrap_err(),
            CoreError::Forbidden(_)
        ));
    }
    let admin = admin_ctx(&core, &w).await;
    let id = new_batch(&core, &admin, CSV).await;
    for ctx in [&plain, &dept_admin] {
        assert!(matches!(
            batch::get(&core, ctx, id).await.unwrap_err(),
            CoreError::Forbidden(_)
        ));
        assert!(matches!(
            batch::start(&core, ctx, id).await.unwrap_err(),
            CoreError::Forbidden(_)
        ));
    }
}

#[tokio::test]
async fn a_csv_that_cant_be_read_makes_no_batch() {
    let (core, _db) = core().await;
    let w = world(&core).await;
    let admin = admin_ctx(&core, &w).await;
    let err = batch::create(
        &core,
        &admin,
        "docs.csv",
        b"titel\nA\n",
        Defaults::default(),
    )
    .await
    .unwrap_err();
    match err {
        CoreError::Validation(m) => assert!(m.contains("titel"), "{m}"),
        other => panic!("{other:?}"),
    }
    assert!(batch::list(&core, &admin, 10).await.unwrap().is_empty());
}

#[tokio::test]
async fn a_batch_is_prepared_checked_and_imported_by_the_worker() {
    let (core, _db) = core().await;
    let w = world(&core).await;
    let admin = admin_ctx(&core, &w).await;
    let id = new_batch(&core, &admin, CSV).await;
    let b = batch::get(&core, &admin, id).await.unwrap();
    assert_eq!(
        (b.state, b.csv_name.as_str()),
        (BatchState::Preparing, "docs.csv")
    );

    // Nothing added yet: both files are missing, and it can't start.
    let c = batch::check(&core, &admin, id).await.unwrap();
    assert_eq!(c.missing, vec!["Leases/2019/a.pdf", "b.pdf"]);
    assert!(!c.can_start());
    assert!(matches!(
        batch::start(&core, &admin, id).await.unwrap_err(),
        CoreError::Validation(_)
    ));

    // Files are matched by name, ignoring case and the folder.
    let r = add(
        &core,
        &admin,
        id,
        &[("A.PDF", pdf("a")), ("spare.pdf", pdf("spare"))],
    )
    .await;
    assert!(r.iter().all(|f| f.error.is_none()), "{r:?}");
    let c = batch::check(&core, &admin, id).await.unwrap();
    assert_eq!(c.missing, vec!["b.pdf"]);
    assert_eq!(c.unused, vec!["spare.pdf"]);
    add(&core, &admin, id, &[("b.pdf", pdf("b"))]).await;
    batch::remove_file(&core, &admin, id, "SPARE.pdf")
        .await
        .unwrap();
    let names: Vec<String> = batch::files(&core, &admin, id)
        .await
        .unwrap()
        .into_iter()
        .map(|f| f.name)
        .collect();
    assert_eq!(names, vec!["A.PDF", "b.pdf"]);
    let c = batch::check(&core, &admin, id).await.unwrap();
    assert!(c.can_start(), "{:?} {:?}", c.result.problems, c.missing);
    assert!(c.unused.is_empty());

    batch::start(&core, &admin, id).await.unwrap();
    assert_eq!(state(&core, &admin, id).await, BatchState::Importing);
    let queued: i64 = sqlx::query_scalar("SELECT count(*) FROM jobs WHERE kind = $1")
        .bind(batch::IMPORT_JOB)
        .fetch_one(&core.db)
        .await
        .unwrap();
    assert_eq!(queued, 1, "the worker is asked to import it");
    // Files can't change once it has started.
    let err = batch::add_files(
        &core,
        &admin,
        id,
        vec![upload(&core, "c.pdf", &pdf("c")).await],
    )
    .await
    .unwrap_err();
    assert!(matches!(err, CoreError::Conflict(_)));

    run_to_end(&core, id, batch::RUN_BUDGET).await;
    let b = batch::get(&core, &admin, id).await.unwrap();
    assert_eq!(b.state, BatchState::Imported);
    assert_eq!(
        (b.total_rows, b.next_row, b.created_count, b.skipped_count),
        (3, 3, 3, 0)
    );
    assert!(b.finished_at.is_some());
    assert_eq!(b.started_by, Some(w.admin));
    let docs = documents(&core).await;
    assert_eq!(docs.len(), 3);
    assert!(
        docs.iter().all(|(_, by)| *by == Some(w.admin)),
        "the administrator who started it is the creator"
    );
    assert!(
        !dir_exists(&pdms_core::import::staging::batch_dir(&core, id)),
        "staged files are deleted when it finishes"
    );
    let actions = audit_actions(&core).await;
    for a in [
        "import.batch_created",
        "import.files_added",
        "import.file_removed",
        "import.started",
        "document.created",
        "import.finished",
    ] {
        assert!(actions.contains(&a.to_owned()), "{a}");
    }
}

#[tokio::test]
async fn added_files_are_checked_scanned_and_limited() {
    let (core, _db) = core_with(2, 1 << 20).await;
    let w = world(&core).await;
    let admin = admin_ctx(&core, &w).await;
    let id = new_batch(&core, &admin, CSV).await;
    let r = add(
        &core,
        &admin,
        id,
        &[
            ("a.pdf", pdf("a")),
            (
                "tool.exe",
                b"MZ\x90\x00\x03\x00\x00\x00\x04\x00\x00\x00\xff\xff\x00\x00".to_vec(),
            ),
            ("b.pdf", pdf("b")),
            ("c.pdf", pdf("c")),
        ],
    )
    .await;
    let errors: Vec<(&str, bool)> = r
        .iter()
        .map(|f| (f.name.as_str(), f.error.is_some()))
        .collect();
    assert_eq!(
        errors,
        vec![
            ("a.pdf", false),
            ("tool.exe", true),
            ("b.pdf", false),
            ("c.pdf", true)
        ]
    );
    assert!(
        r[3].error
            .as_deref()
            .unwrap()
            .contains("most files allowed")
    );
    assert!(
        audit_actions(&core)
            .await
            .contains(&"document.upload_rejected".to_owned())
    );

    // Replacing a file (the same name, any case) doesn't count as another.
    let r = add(&core, &admin, id, &[("A.pdf", pdf("a, corrected"))]).await;
    assert_eq!(r[0].error, None);
    assert_eq!(batch::files(&core, &admin, id).await.unwrap().len(), 2);

    // The size limit.
    let big = [pdf("big"), vec![b' '; 2 << 20]].concat();
    batch::remove_file(&core, &admin, id, "b.pdf")
        .await
        .unwrap();
    let r = add(&core, &admin, id, &[("big.pdf", big)]).await;
    assert!(
        r[0].error.as_deref().unwrap().contains("more than 1 MB"),
        "{r:?}"
    );
}

#[tokio::test]
async fn files_with_the_same_name_in_different_folders_clash() {
    let (core, _db) = core().await;
    let w = world(&core).await;
    let admin = admin_ctx(&core, &w).await;
    let csv = "title,type,department,owner,file\n\
               A,other,OPS,owner@x.org,2019/scan.pdf\n\
               B,other,OPS,owner@x.org,2020/scan.pdf\n\
               C,other,OPS,owner@x.org,2020/scan.pdf\n";
    let id = new_batch(&core, &admin, csv).await;
    add(&core, &admin, id, &[("scan.pdf", pdf("s"))]).await;
    let c = batch::check(&core, &admin, id).await.unwrap();
    let rows: Vec<usize> = c
        .result
        .problems
        .iter()
        .filter(|p| p.message.contains("matched by name"))
        .map(|p| p.row)
        .collect();
    assert_eq!(rows, vec![2, 3, 4]);
    assert!(!c.can_start());
}

#[tokio::test]
async fn one_import_runs_at_a_time_and_can_be_stopped_resumed_or_cancelled() {
    let (core, _db) = core().await;
    let w = world(&core).await;
    let admin = admin_ctx(&core, &w).await;
    let csv = "title,type,department,owner,reference\n\
               A,other,OPS,owner@x.org,R1\n\
               B,other,OPS,owner@x.org,R2\n\
               C,other,OPS,owner@x.org,R3\n";
    let first = new_batch(&core, &admin, csv).await;
    let second = new_batch(
        &core,
        &admin,
        "title,type,department,owner\nX,other,OPS,owner@x.org\n",
    )
    .await;
    batch::start(&core, &admin, first).await.unwrap();
    match batch::start(&core, &admin, second).await.unwrap_err() {
        CoreError::Conflict(m) => assert!(m.contains("Another import is running"), "{m}"),
        other => panic!("{other:?}"),
    }

    // One document per run, then a stop between runs.
    batch::run_batch_with(&core, first, false, Duration::ZERO)
        .await
        .unwrap();
    assert_eq!(documents(&core).await.len(), 1);
    batch::request_stop(&core, &admin, first).await.unwrap();
    batch::run_batch_with(&core, first, false, Duration::ZERO)
        .await
        .unwrap();
    let b = batch::get(&core, &admin, first).await.unwrap();
    assert_eq!(b.state, BatchState::Stopped);
    assert_eq!(
        b.last_error.as_deref(),
        Some("Stopped by an administrator.")
    );
    assert_eq!(
        documents(&core).await.len(),
        1,
        "the stop took effect before the next document"
    );
    assert!(matches!(
        batch::request_stop(&core, &admin, first).await.unwrap_err(),
        CoreError::Conflict(_)
    ));

    // Now the other one may run; the stopped one waits for it.
    batch::start(&core, &admin, second).await.unwrap();
    assert!(matches!(
        batch::start(&core, &admin, first).await.unwrap_err(),
        CoreError::Conflict(_)
    ));
    run_to_end(&core, second, batch::RUN_BUDGET).await;

    // Resume carries on from where it stopped.
    batch::start(&core, &admin, first).await.unwrap();
    let runs = run_to_end(&core, first, Duration::ZERO).await;
    assert_eq!(runs, 2, "two documents left, one per run");
    let b = batch::get(&core, &admin, first).await.unwrap();
    assert_eq!((b.state, b.created_count), (BatchState::Imported, 3));
    assert_eq!(documents(&core).await.len(), 4);
    let actions = audit_actions(&core).await;
    for a in ["import.stop_requested", "import.resumed"] {
        assert!(actions.contains(&a.to_owned()), "{a}");
    }

    // A finished import can't be cancelled; a prepared one can, and its files go.
    assert!(matches!(
        batch::cancel(&core, &admin, first).await.unwrap_err(),
        CoreError::Conflict(_)
    ));
    let third = new_batch(&core, &admin, CSV).await;
    add(&core, &admin, third, &[("b.pdf", pdf("b"))]).await;
    let dir = pdms_core::import::staging::batch_dir(&core, third);
    assert!(dir_exists(&dir));
    batch::cancel(&core, &admin, third).await.unwrap();
    assert_eq!(state(&core, &admin, third).await, BatchState::Cancelled);
    assert!(!dir_exists(&dir));
    assert!(matches!(
        batch::add_files(
            &core,
            &admin,
            third,
            vec![upload(&core, "a.pdf", &pdf("a")).await]
        )
        .await
        .unwrap_err(),
        CoreError::Conflict(_)
    ));
}

#[tokio::test]
async fn a_long_import_is_split_into_runs_without_creating_twice() {
    let (core, _db) = core().await;
    let w = world(&core).await;
    let admin = admin_ctx(&core, &w).await;
    let mut csv = "title,type,department,owner,reference\n".to_owned();
    for i in 0..5 {
        csv.push_str(&format!("Doc {i},other,OPS,owner@x.org,R{i}\n"));
    }
    let id = new_batch(&core, &admin, &csv).await;
    batch::start(&core, &admin, id).await.unwrap();

    // A run that finds the batch already being run (a job handed out twice
    // after a crash) does nothing.
    let key = i64::from_be_bytes(id.as_bytes()[..8].try_into().unwrap());
    let mut other = core.db.acquire().await.unwrap();
    sqlx::query("SELECT pg_advisory_lock($1)")
        .bind(key)
        .execute(&mut *other)
        .await
        .unwrap();
    batch::run_batch_with(&core, id, false, Duration::ZERO)
        .await
        .unwrap();
    assert!(documents(&core).await.is_empty());
    sqlx::query("SELECT pg_advisory_unlock($1)")
        .bind(key)
        .execute(&mut *other)
        .await
        .unwrap();
    drop(other);

    let runs = run_to_end(&core, id, Duration::ZERO).await;
    assert_eq!(runs, 5);
    let queued: i64 = sqlx::query_scalar("SELECT count(*) FROM jobs WHERE kind = $1")
        .bind(batch::IMPORT_JOB)
        .fetch_one(&core.db)
        .await
        .unwrap();
    assert_eq!(
        queued, 5,
        "the start, then one per run that ran out of time"
    );
    // Running the job again after it finished changes nothing.
    batch::run_batch(&core, id, false).await.unwrap();
    assert_eq!(documents(&core).await.len(), 5);
}

#[tokio::test]
async fn an_import_stops_when_something_it_needs_changes() {
    let (core, _db) = core().await;
    let w = world(&core).await;
    let admin = admin_ctx(&core, &w).await;
    let csv = "title,type,department,owner\nA,other,OPS,owner@x.org\n";

    // The owner is disabled after it started.
    let id = new_batch(&core, &admin, csv).await;
    batch::start(&core, &admin, id).await.unwrap();
    directory::set_user_status(&core.db, &system(), w.owner, UserStatus::Disabled)
        .await
        .unwrap();
    batch::run_batch(&core, id, false).await.unwrap();
    let b = batch::get(&core, &admin, id).await.unwrap();
    assert_eq!(b.state, BatchState::Stopped);
    assert!(b.last_error.unwrap().contains("Something changed"));
    assert!(matches!(
        batch::start(&core, &admin, id).await.unwrap_err(),
        CoreError::Validation(_)
    ));
    directory::set_user_status(&core.db, &system(), w.owner, UserStatus::Active)
        .await
        .unwrap();

    // The administrator who started it is no longer one.
    let role = directory::role_id_by_key(&core.db, "admin").await.unwrap();
    let starter =
        directory::create_user(&core.db, &system(), "Starter", "starter@x.org", Some(w.ops))
            .await
            .unwrap();
    let assignment = directory::assign_role(&core.db, &system(), starter, role, None)
        .await
        .unwrap();
    batch::start(&core, &as_user(&core, starter).await, id)
        .await
        .unwrap();
    // `started_by` keeps the first starter; resume as that one instead.
    sqlx::query("UPDATE import_batches SET started_by = $2 WHERE id = $1")
        .bind(id)
        .bind(starter)
        .execute(&core.db)
        .await
        .unwrap();
    directory::revoke_role(&core.db, &system(), assignment)
        .await
        .unwrap();
    batch::run_batch(&core, id, false).await.unwrap();
    let b = batch::get(&core, &admin, id).await.unwrap();
    assert_eq!(b.state, BatchState::Stopped);
    assert!(
        b.last_error
            .unwrap()
            .contains("no longer an active administrator")
    );
    assert!(documents(&core).await.is_empty());
}

#[tokio::test]
async fn batches_left_unstarted_for_14_days_are_cancelled() {
    let (core, _db) = core().await;
    let w = world(&core).await;
    let admin = admin_ctx(&core, &w).await;
    let old = new_batch(&core, &admin, CSV).await;
    add(&core, &admin, old, &[("b.pdf", pdf("b"))]).await;
    let fresh = new_batch(&core, &admin, CSV).await;
    sqlx::query("UPDATE import_batches SET updated_at = now() - interval '15 days' WHERE id = $1")
        .bind(old)
        .execute(&core.db)
        .await
        .unwrap();
    assert_eq!(batch::cleanup(&core).await.unwrap(), 1);
    assert_eq!(state(&core, &admin, old).await, BatchState::Cancelled);
    assert_eq!(state(&core, &admin, fresh).await, BatchState::Preparing);
    assert!(!dir_exists(&pdms_core::import::staging::batch_dir(
        &core, old
    )));
    let context: serde_json::Value =
        sqlx::query_scalar("SELECT context FROM audit_log WHERE action = 'import.cancelled'")
            .fetch_one(&core.db)
            .await
            .unwrap();
    assert!(context["reason"].as_str().unwrap().contains("14 days"));
    assert_eq!(batch::cleanup(&core).await.unwrap(), 0, "only once");
}

#[tokio::test]
async fn rows_the_administrator_cant_create_are_problems() {
    let (core, _db) = core().await;
    let w = world(&core).await;
    // HR doesn't let the administrator (a member of OPS) create documents.
    user_in_new_department(&core, "HR", "hr@x.org").await;
    let admin = admin_ctx(&core, &w).await;
    let csv = "title,type,department,owner\n\
               A,other,OPS,owner@x.org\n\
               B,other,HR,hr@x.org\n";
    let id = new_batch(&core, &admin, csv).await;
    let c = batch::check(&core, &admin, id).await.unwrap();
    let rows: Vec<(usize, Option<String>)> = c
        .result
        .problems
        .iter()
        .filter(|p| p.stops_import())
        .map(|p| (p.row, p.column.clone()))
        .collect();
    assert_eq!(rows, vec![(3, Some("department".to_owned()))]);
    assert!(!c.can_start());
    assert!(matches!(
        batch::start(&core, &admin, id).await.unwrap_err(),
        CoreError::Validation(_)
    ));
}

#[tokio::test]
async fn the_worker_runs_an_import_to_the_end() {
    let (core, _db) = core().await;
    let w = world(&core).await;
    let admin = admin_ctx(&core, &w).await;
    let id = new_batch(&core, &admin, CSV).await;
    add(
        &core,
        &admin,
        id,
        &[("a.pdf", pdf("a")), ("b.pdf", pdf("b"))],
    )
    .await;
    batch::start(&core, &admin, id).await.unwrap();

    let (tx, rx) = tokio::sync::watch::channel(false);
    let worker = tokio::spawn(pdms_core::maintenance::worker(&core).run(rx));
    let mut finished = false;
    for _ in 0..200 {
        if state(&core, &admin, id).await != BatchState::Importing {
            finished = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    tx.send(true).unwrap();
    worker.await.unwrap();
    assert!(finished, "the worker didn't finish the import");
    let b = batch::get(&core, &admin, id).await.unwrap();
    assert_eq!((b.state, b.created_count), (BatchState::Imported, 3));
}
