#![allow(
// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 PDMS contributors
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::field_reassign_with_default
)]
mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use common::*;
use pdms_core::jobs::{self, JobStatus, NewJob, Worker};
use serde_json::json;

#[tokio::test]
async fn idempotency_key_prevents_duplicates() {
    let (core, _db) = core().await;
    let a = jobs::enqueue(&core.db, NewJob::new("t", json!({})).idempotency_key("k1"))
        .await
        .unwrap();
    let b = jobs::enqueue(&core.db, NewJob::new("t", json!({})).idempotency_key("k1"))
        .await
        .unwrap();
    assert!(a.is_some() && b.is_none());
}

#[tokio::test]
async fn expired_lease_is_reclaimed_by_another_worker() {
    let (core, _db) = core().await;
    jobs::enqueue(&core.db, NewJob::new("t", json!({})))
        .await
        .unwrap();
    let job = jobs::claim(&core.db, "default", "w1", 1)
        .await
        .unwrap()
        .unwrap();
    assert!(
        jobs::claim(&core.db, "default", "w2", 1)
            .await
            .unwrap()
            .is_none(),
        "leased job is not claimable"
    );
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let again = jobs::claim(&core.db, "default", "w2", 30)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(again.id, job.id);
    assert_eq!(again.attempts, 2);
    assert!(
        !jobs::complete(&core.db, job.id, "w1").await.unwrap(),
        "stale worker cannot complete"
    );
    assert!(jobs::complete(&core.db, job.id, "w2").await.unwrap());
}

#[tokio::test]
async fn failures_back_off_then_die() {
    let (core, _db) = core().await;
    jobs::enqueue(&core.db, NewJob::new("t", json!({})).max_attempts(2))
        .await
        .unwrap();
    let j = jobs::claim(&core.db, "default", "w", 30)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        jobs::fail(&core.db, &j, "w", "boom").await.unwrap(),
        JobStatus::Pending
    );
    assert!(
        jobs::claim(&core.db, "default", "w", 30)
            .await
            .unwrap()
            .is_none(),
        "backoff delays retry"
    );
    sqlx::query("UPDATE jobs SET run_at = now()")
        .execute(&core.db)
        .await
        .unwrap();
    let j = jobs::claim(&core.db, "default", "w", 30)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        jobs::fail(&core.db, &j, "w", "boom").await.unwrap(),
        JobStatus::Dead
    );
}

#[tokio::test]
async fn workers_process_each_job_exactly_once() {
    let (core, _db) = core().await;
    for i in 0..50 {
        jobs::enqueue(&core.db, NewJob::new("count", json!({ "i": i })))
            .await
            .unwrap();
    }
    let runs = Arc::new(AtomicUsize::new(0));
    let (tx, rx) = tokio::sync::watch::channel(false);
    let handles: Vec<_> = (0..3)
        .map(|_| {
            let runs = runs.clone();
            let w = Worker::new(core.db.clone(), 4, Duration::from_millis(20), 30).handle(
                "count",
                move |_| {
                    let runs = runs.clone();
                    async move {
                        runs.fetch_add(1, Ordering::SeqCst);
                        Ok(())
                    }
                },
            );
            tokio::spawn(w.run(rx.clone()))
        })
        .collect();
    for _ in 0..100 {
        let left: i64 = sqlx::query_scalar("SELECT count(*) FROM jobs WHERE status <> 'succeeded'")
            .fetch_one(&core.db)
            .await
            .unwrap();
        if left == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    tx.send(true).unwrap();
    for h in handles {
        h.await.unwrap();
    }
    assert_eq!(runs.load(Ordering::SeqCst), 50);
}

#[tokio::test]
async fn periodic_scheduling_is_idempotent_across_workers() {
    let (core, _db) = core().await;
    let w1 = pdms_core::maintenance::worker(&core);
    let w2 = pdms_core::maintenance::worker(&core);
    w1.schedule_periodic().await.unwrap();
    w2.schedule_periodic().await.unwrap();
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM jobs")
        .fetch_one(&core.db)
        .await
        .unwrap();
    assert_eq!(
        n, 9,
        "sessions, jobs, audit, notification planning, event dispatch, audit forwarding, API log purge, certificate expiry, import clean-up"
    );
}

/// Run one worker until the job leaves `running`/`pending`, or 20 s pass.
async fn wait_until_settled(core: &pdms_core::Core, id: uuid::Uuid) -> (String, Option<String>) {
    for _ in 0..200 {
        let (status, err): (String, Option<String>) =
            sqlx::query_as("SELECT status::text, last_error FROM jobs WHERE id = $1")
                .bind(id)
                .fetch_one(&core.db)
                .await
                .unwrap();
        let retry_scheduled = status == "pending" && err.is_some();
        if status == "succeeded" || status == "dead" || retry_scheduled {
            return (status, err);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("job {id} did not settle");
}

#[tokio::test]
async fn a_long_job_keeps_its_lease_and_runs_once() {
    let (core, _db) = core().await;
    let id = jobs::enqueue(&core.db, NewJob::new("slow", json!({})))
        .await
        .unwrap()
        .unwrap();
    let runs = Arc::new(AtomicUsize::new(0));
    let (tx, rx) = tokio::sync::watch::channel(false);
    // A 3 s lease, renewed every second, for a job that takes 6 s.
    let w = {
        let runs = runs.clone();
        Worker::new(core.db.clone(), 1, Duration::from_millis(20), 3).handle("slow", move |_| {
            let runs = runs.clone();
            async move {
                runs.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_secs(6)).await;
                Ok::<(), String>(())
            }
        })
    };
    let handle = tokio::spawn(w.run(rx));
    // Well past the original lease, another worker still can't take it.
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert!(
        jobs::claim(&core.db, "default", "other", 30)
            .await
            .unwrap()
            .is_none(),
        "the running job's lease was renewed"
    );
    let (status, _) = wait_until_settled(&core, id).await;
    tx.send(true).unwrap();
    handle.await.unwrap();
    assert_eq!(status, "succeeded");
    assert_eq!(runs.load(Ordering::SeqCst), 1);
}

/// A worker that dies (here: its task is aborted) stops its jobs too, so their
/// leases lapse and another worker takes them over, as after a real crash.
#[tokio::test]
async fn a_crashed_worker_stops_renewing_its_jobs_leases() {
    let (core, _db) = core().await;
    let id = jobs::enqueue(&core.db, NewJob::new("stuck", json!({})))
        .await
        .unwrap()
        .unwrap();
    let started = Arc::new(AtomicUsize::new(0));
    let (_tx, rx) = tokio::sync::watch::channel(false);
    let w = {
        let started = started.clone();
        Worker::new(core.db.clone(), 1, Duration::from_millis(20), 1).handle("stuck", move |_| {
            let started = started.clone();
            async move {
                started.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_secs(60)).await;
                Ok::<(), String>(())
            }
        })
    };
    let handle = tokio::spawn(w.run(rx));
    for _ in 0..100 {
        if started.load(Ordering::SeqCst) > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(started.load(Ordering::SeqCst), 1, "the job started");
    handle.abort();
    let _ = handle.await;
    // Past the 1 s lease: had the job outlived its worker, it would still be
    // renewing it.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let taken = jobs::claim(&core.db, "default", "other", 30).await.unwrap();
    assert_eq!(
        taken.map(|j| j.id),
        Some(id),
        "another worker took the job over"
    );
}

#[tokio::test]
async fn a_run_past_its_time_limit_is_stopped_and_retried() {
    let (core, _db) = core().await;
    let id = jobs::enqueue(&core.db, NewJob::new("hang", json!({})))
        .await
        .unwrap()
        .unwrap();
    let (tx, rx) = tokio::sync::watch::channel(false);
    let w = Worker::new(core.db.clone(), 1, Duration::from_millis(20), 30)
        .run_timeout(Some(Duration::from_secs(1)))
        .handle("hang", |_| async {
            tokio::time::sleep(Duration::from_secs(3600)).await;
            Ok::<(), String>(())
        });
    let handle = tokio::spawn(w.run(rx));
    let (status, err) = wait_until_settled(&core, id).await;
    tx.send(true).unwrap();
    handle.await.unwrap();
    assert_eq!(status, "pending", "retried later, not dead");
    assert!(err.unwrap().contains("timed out after 1 s"));
}

#[tokio::test]
async fn a_permanent_failure_goes_straight_to_dead() {
    let (core, _db) = core().await;
    let bad = jobs::enqueue(&core.db, NewJob::new("bad", json!({})))
        .await
        .unwrap()
        .unwrap();
    let flaky = jobs::enqueue(&core.db, NewJob::new("flaky", json!({})))
        .await
        .unwrap()
        .unwrap();
    let (tx, rx) = tokio::sync::watch::channel(false);
    let w = Worker::new(core.db.clone(), 2, Duration::from_millis(20), 30)
        .handle_job("bad", |_| async {
            Err(jobs::JobError::permanent("missing document_id"))
        })
        .handle("flaky", |_| async { Err("service unavailable".to_owned()) });
    let handle = tokio::spawn(w.run(rx));
    let (bad_status, bad_err) = wait_until_settled(&core, bad).await;
    let (flaky_status, _) = wait_until_settled(&core, flaky).await;
    tx.send(true).unwrap();
    handle.await.unwrap();
    assert_eq!(bad_status, "dead");
    assert_eq!(bad_err.as_deref(), Some("missing document_id"));
    assert_eq!(flaky_status, "pending", "an ordinary failure still retries");
}

#[tokio::test]
async fn a_broken_audit_chain_notifies_administrators_once() {
    let (core, db) = core().await;
    let (admin, _) = user_in_new_department(&core, "IT", "admin@x.org").await;
    let role: uuid::Uuid = sqlx::query_scalar("SELECT id FROM roles WHERE key = 'admin'")
        .fetch_one(&core.db)
        .await
        .unwrap();
    pdms_core::directory::assign_role(&core.db, &system(), admin, role, None)
        .await
        .unwrap();
    // Someone with database superuser access rewrites an early entry.
    let mut tx = db.superuser.begin().await.unwrap();
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("UPDATE audit_log SET changes = '[]' WHERE seq = (SELECT min(seq) FROM audit_log)")
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();

    // The daily check runs twice; administrators hear about it once.
    for _ in 0..2 {
        let id = jobs::enqueue(
            &core.db,
            NewJob::new(pdms_core::maintenance::AUDIT_VERIFY, json!(null)),
        )
        .await
        .unwrap()
        .unwrap();
        let (tx, rx) = tokio::sync::watch::channel(false);
        let handle = tokio::spawn(pdms_core::maintenance::worker(&core).run(rx));
        let (status, err) = wait_until_settled(&core, id).await;
        tx.send(true).unwrap();
        handle.await.unwrap();
        assert_eq!(status, "succeeded", "{err:?}");
    }
    let (n, subject): (i64, Option<String>) = sqlx::query_as(
        "SELECT count(*), max(subject) FROM notifications WHERE dedupe_key LIKE 'audit-chain-break:%'",
    )
    .fetch_one(&core.db)
    .await
    .unwrap();
    assert_eq!(n, 1);
    assert_eq!(
        subject.as_deref(),
        Some("The audit log failed its integrity check")
    );
    let delivered: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM notification_deliveries d JOIN notifications n ON n.id = d.notification_id
          WHERE n.dedupe_key LIKE 'audit-chain-break:%' AND d.user_id = $1 AND d.channel = 'in_app'",
    )
    .bind(admin)
    .fetch_one(&core.db)
    .await
    .unwrap();
    assert_eq!(delivered, 1, "the administrator has it in PDMS");
}
