// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 PDMS contributors
//! Built-in periodic jobs.

use std::sync::Arc;
use std::time::Duration;

use crate::Core;
use crate::context::Ctx;
use crate::jobs::{JobError, Worker};

pub const SESSIONS_PURGE: &str = "maintenance.sessions_purge";
pub const JOBS_PURGE: &str = "maintenance.jobs_purge";
pub const AUDIT_VERIFY: &str = "maintenance.audit_verify";
pub const PLAN_NOTIFICATIONS: &str = "notifications.plan";
pub const API_LOG_PURGE: &str = "maintenance.api_log_purge";

/// A worker with the built-in handlers and schedule registered.
pub fn worker(core: &Core) -> Worker {
    let w = &core.config().worker;
    let (db1, db2) = (core.db.clone(), core.db.clone());
    let audit_core = core.clone();
    let worker = Worker::new(
        core.db.clone(),
        w.concurrency,
        Duration::from_millis(w.poll_interval_ms),
        w.lease_seconds,
    )
    .run_timeout(w.run_timeout());
    let worker_id = worker.id().to_owned();
    let worker_id2 = worker_id.clone();
    let (planner_core, mail_core) = (core.clone(), core.clone());
    let worker = worker
        .handle(PLAN_NOTIFICATIONS, move |_| {
            let core = planner_core.clone();
            async move {
                let r = crate::notifications::plan(&core, chrono::Utc::now())
                    .await
                    .map_err(|e| e.to_string())?;
                tracing::info!(?r, "notification planning finished");
                Ok(())
            }
        })
        .handle_job(crate::notifications::EMAIL_JOB, move |job| {
            let core = mail_core.clone();
            let worker_id = worker_id.clone();
            async move {
                let id = job
                    .payload
                    .get("delivery_id")
                    .and_then(|v| v.as_str())
                    .and_then(|s| s.parse().ok())
                    .ok_or(JobError::permanent("missing delivery_id"))?;
                crate::notifications::delivery::send_email(&core, id, &worker_id)
                    .await
                    .map_err(JobError::from)
            }
        })
        .every(PLAN_NOTIFICATIONS, Duration::from_secs(15 * 60))
        .handle(SESSIONS_PURGE, move |_| {
            let db = db1.clone();
            async move {
                let n = crate::auth::session::purge_expired(&db, 7)
                    .await
                    .map_err(|e| e.to_string())?;
                tracing::info!(purged = n, "expired sessions purged");
                Ok(())
            }
        })
        .handle(JOBS_PURGE, move |_| {
            let db = db2.clone();
            async move {
                let n = crate::jobs::purge_finished(&db, 30)
                    .await
                    .map_err(|e| e.to_string())?;
                tracing::info!(purged = n, "finished jobs purged");
                Ok(())
            }
        })
        .handle(AUDIT_VERIFY, move |_| {
            let core = audit_core.clone();
            async move {
                let report = crate::audit_log::verify(&core.db, &Ctx::system("scheduled-verify"))
                    .await
                    .map_err(|e| e.to_string())?;
                if report.is_intact() {
                    tracing::info!(entries = report.entries_checked, "audit chain verified");
                    metrics::gauge!("pdms_audit_chain_intact").set(1.0);
                    return Ok(());
                }
                for b in report.breaks.iter().take(20) {
                    tracing::error!(%b, "AUDIT CHAIN BREAK");
                }
                metrics::gauge!("pdms_audit_chain_intact").set(0.0);
                // A log line and a gauge are easy to miss, and a break is
                // evidence that someone changed records outside PDMS.
                notify_chain_break(&core, &report)
                    .await
                    .map_err(|e| e.to_string())
            }
        })
        .every(SESSIONS_PURGE, Duration::from_secs(3600))
        .every(JOBS_PURGE, Duration::from_secs(24 * 3600))
        .every(AUDIT_VERIFY, Duration::from_secs(24 * 3600))
        .handle(crate::integrations::DISPATCH_JOB, {
            let core = core.clone();
            move |_| {
                let core = core.clone();
                async move {
                    let r = crate::integrations::dispatch_all(&core)
                        .await
                        .map_err(|e| e.to_string())?;
                    if r.deliveries > 0 {
                        tracing::info!(?r, "integration events dispatched");
                    }
                    Ok(())
                }
            }
        })
        .handle_job(crate::integrations::DELIVER_JOB, {
            let core = core.clone();
            let worker_id = worker_id2;
            move |job| {
                let core = core.clone();
                let worker_id = worker_id.clone();
                async move {
                    let id = job
                        .payload
                        .get("delivery_id")
                        .and_then(|v| v.as_str())
                        .and_then(|s| s.parse().ok())
                        .ok_or(JobError::permanent("missing delivery_id"))?;
                    crate::integrations::webhooks::deliver(&core, id, &worker_id)
                        .await
                        .map_err(JobError::from)
                }
            }
        })
        .handle(crate::integrations::forward::FORWARD_JOB, {
            let core = core.clone();
            move |_| {
                let core = core.clone();
                async move {
                    crate::integrations::forward::forward(&core)
                        .await
                        .map(|_| ())
                        .map_err(|e| e.to_string())
                }
            }
        })
        .handle(API_LOG_PURGE, {
            let core = core.clone();
            move |_| {
                let core = core.clone();
                async move {
                    let n = crate::api_tokens::purge_request_log(
                        &core.db,
                        core.config().api.request_log_days,
                    )
                    .await
                    .map_err(|e| e.to_string())?;
                    tracing::info!(deleted = n, "API request log purged");
                    Ok(())
                }
            }
        })
        .handle_job(crate::ocr::EXTRACT_JOB, {
            let core = core.clone();
            move |job| {
                let core = core.clone();
                async move {
                    let doc = job
                        .payload
                        .get("document_id")
                        .and_then(|v| v.as_str())
                        .and_then(|s| s.parse().ok())
                        .ok_or(JobError::permanent("missing document_id"))?;
                    let version = job
                        .payload
                        .get("version_no")
                        .and_then(serde_json::Value::as_i64)
                        .and_then(|v| i32::try_from(v).ok())
                        .ok_or(JobError::permanent("missing version_no"))?;
                    let force = job
                        .payload
                        .get("force")
                        .and_then(serde_json::Value::as_bool)
                        .unwrap_or(false);
                    crate::ocr::extract(&core, doc, version, force)
                        .await
                        .map_err(|e| JobError::from(e.to_string()))
                }
            }
        })
        .every(crate::integrations::DISPATCH_JOB, Duration::from_secs(30))
        .every(
            crate::integrations::forward::FORWARD_JOB,
            Duration::from_secs(30),
        )
        .every(API_LOG_PURGE, Duration::from_secs(24 * 3600))
        .handle(crate::graph::certs::EXPIRY_JOB, {
            let core = core.clone();
            move |_| {
                let core = core.clone();
                async move {
                    crate::graph::certs::remind_expiry(&core)
                        .await
                        .map_err(|e| e.to_string())
                }
            }
        })
        .every(
            crate::graph::certs::EXPIRY_JOB,
            Duration::from_secs(24 * 3600),
        );
    use crate::directory::entra_sync;
    let worker = worker
        .handle(entra_sync::SYNC_JOB, {
            let core = core.clone();
            move |job| {
                let core = core.clone();
                async move { entra_sync::run_job(&core, &job.payload).await }
            }
        })
        .handle(entra_sync::TICK_JOB, {
            let core = core.clone();
            move |_| {
                let core = core.clone();
                async move {
                    entra_sync::schedule_daily(&core, chrono::Utc::now())
                        .await
                        .map(|_| ())
                        .map_err(|e| e.to_string())
                }
            }
        });
    let worker = if core.config().entra_sync.enabled {
        worker.every(entra_sync::TICK_JOB, Duration::from_secs(15 * 60))
    } else {
        worker
    };
    // Imports started on the Import page, and the clean-up of unstarted ones.
    use crate::import::batch;
    let worker = worker
        .handle_job(batch::IMPORT_JOB, {
            let core = core.clone();
            move |job| {
                let core = core.clone();
                async move { batch::run_job(&core, &job).await }
            }
        })
        .handle(batch::CLEANUP_JOB, {
            let core = core.clone();
            move |_| {
                let core = core.clone();
                async move {
                    let n = batch::cleanup(&core).await.map_err(|e| e.to_string())?;
                    tracing::info!(cancelled = n, "unstarted imports cleaned up");
                    Ok(())
                }
            }
        })
        .every(batch::CLEANUP_JOB, Duration::from_secs(24 * 3600));
    crate::sharepoint::register_ops_jobs(crate::sharepoint::register_jobs(worker, core), core)
}

/// Run the worker until `shutdown`, building it again whenever the settings
/// change (S1): which jobs it runs, and how, depends on them. Each round
/// stops cleanly (running jobs finish first) before the next starts.
/// Tell every administrator that the audit chain is broken: once per break,
/// keyed by the first broken entry, so the daily check doesn't repeat it.
async fn notify_chain_break(
    core: &Core,
    report: &pdms_audit::VerifyReport,
) -> crate::error::CoreResult<()> {
    let Some(first) = report.breaks.first() else {
        return Ok(());
    };
    let count = if report.truncated {
        format!("at least {}", report.breaks.len())
    } else {
        report.breaks.len().to_string()
    };
    let mut tx = core.db.begin().await?;
    crate::sharepoint::status::notify_admins(
        &mut tx,
        core,
        crate::notifications::actions::Notice {
            subject: "The audit log failed its integrity check".into(),
            body: format!(
                "The daily check found {count} problem(s), the first at entry {}: entries may have \
                 been changed or removed outside PDMS. Take a copy of the database before anything \
                 else changes, then follow \"Audit log\" in the administrator guide.",
                first.seq
            ),
            link: "/audit".into(),
            document_id: None,
            appointment_id: None,
            dedupe_key: format!("audit-chain-break:{}", first.seq),
        },
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

pub async fn run_worker(
    core: Core,
    shutdown: tokio::sync::watch::Receiver<bool>,
    settings: tokio::sync::watch::Receiver<i64>,
) {
    run_worker_with_status(core, shutdown, settings, Arc::default()).await;
}

/// [`run_worker`], reporting liveness to `status` (the worker's status port).
pub async fn run_worker_with_status(
    core: Core,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
    mut settings: tokio::sync::watch::Receiver<i64>,
    status: Arc<crate::jobs::WorkerStatus>,
) {
    let mut watching = true;
    loop {
        let (stop, stopped) = tokio::sync::watch::channel(false);
        let round = tokio::spawn(worker(&core).status(status.clone()).run(stopped));
        let restart = loop {
            if *shutdown.borrow() {
                break false;
            }
            tokio::select! {
                r = shutdown.changed() => {
                    if r.is_err() || *shutdown.borrow() {
                        break false;
                    }
                }
                r = settings.changed(), if watching => {
                    if r.is_ok() {
                        break true;
                    }
                    // The settings watcher ended: keep running as we are.
                    watching = false;
                }
            }
        };
        let _ = stop.send(true);
        let _ = round.await;
        if !restart {
            break;
        }
        tracing::info!("settings changed; the worker restarted with them");
    }
}
