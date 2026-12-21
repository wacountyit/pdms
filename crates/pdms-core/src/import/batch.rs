// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 PDMS contributors
//! Imports started on Administration → Import documents (spec §1.2, §3.9).
//!
//! A batch holds the CSV and the files added to it. While it is being
//! prepared it is checked after every change; once started, the worker
//! imports it in short runs (`IMPORT_JOB`), so it survives a restart and a
//! stop takes effect between runs. Only global administrators use batches.

use std::collections::HashMap;
use std::time::Duration;

use chrono::{DateTime, Utc};
use pdms_audit::{AuditEvent, AuthMethod};
use pdms_authz::role_keys;
use pdms_storage::BlobHash;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Uuid;

use super::check::{self, CheckResult, Defaults, FileSource, PlannedFile, staged_key};
use super::forecast::{self, Forecast};
use super::reader;
use super::report;
use super::run::{self, RunOptions, RunOutcome};
use super::staging;
use crate::context::Ctx;
use crate::documents::files::{self, Upload};
use crate::documents::filestore::known_media_type;
use crate::error::{CoreError, CoreResult};
use crate::jobs::{self, Job, JobError, NewJob};
use crate::{ClientInfo, Core};

/// The worker job that imports a batch, one short run at a time.
pub const IMPORT_JOB: &str = "import.batch";
/// The nightly clean-up of batches left unstarted.
pub const CLEANUP_JOB: &str = "import.cleanup";
/// How long one run of `IMPORT_JOB` creates documents before it saves its
/// progress and queues the next: short enough for the page's progress to
/// move, and well within the job time limit.
pub const RUN_BUDGET: Duration = Duration::from_secs(30);
/// A batch still being prepared after this many days without a change is
/// cancelled and its files deleted.
pub const STALE_DAYS: i32 = 14;

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BatchState {
    /// The CSV is in; files are being added and the check shown.
    Preparing,
    /// The worker is importing it.
    Importing,
    /// Stopped by an administrator, or by a problem that hit every row; it
    /// can be resumed.
    Stopped,
    Imported,
    /// Done, but some rows failed on their own (listed).
    FinishedWithProblems,
    Cancelled,
}

impl BatchState {
    pub fn as_str(self) -> &'static str {
        match self {
            BatchState::Preparing => "preparing",
            BatchState::Importing => "importing",
            BatchState::Stopped => "stopped",
            BatchState::Imported => "imported",
            BatchState::FinishedWithProblems => "finished_with_problems",
            BatchState::Cancelled => "cancelled",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            BatchState::Preparing => "Preparing",
            BatchState::Importing => "Importing",
            BatchState::Stopped => "Stopped",
            BatchState::Imported => "Imported",
            BatchState::FinishedWithProblems => "Finished with problems",
            BatchState::Cancelled => "Cancelled",
        }
    }

    fn parse(s: &str) -> CoreResult<Self> {
        Ok(match s {
            "preparing" => BatchState::Preparing,
            "importing" => BatchState::Importing,
            "stopped" => BatchState::Stopped,
            "imported" => BatchState::Imported,
            "finished_with_problems" => BatchState::FinishedWithProblems,
            "cancelled" => BatchState::Cancelled,
            other => return Err(CoreError::internal(format!("import batch state {other}"))),
        })
    }

    /// Nothing more will happen to it.
    pub fn is_finished(self) -> bool {
        matches!(
            self,
            BatchState::Imported | BatchState::FinishedWithProblems | BatchState::Cancelled
        )
    }
}

/// A row that failed on its own during the import.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailedRow {
    pub row: usize,
    pub message: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Batch {
    pub id: Uuid,
    pub created_by: Uuid,
    pub created_by_name: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub state: BatchState,
    pub csv_name: String,
    #[serde(skip)]
    csv_text: String,
    #[serde(skip)]
    csv_sha256: Vec<u8>,
    pub default_type: Option<String>,
    pub default_department: Option<String>,
    pub default_owner: Option<String>,
    /// Rows the import will go through (those that passed the check).
    pub total_rows: i32,
    /// How many of them it has been through.
    pub next_row: i32,
    pub created_count: i32,
    pub skipped_count: i32,
    pub failed: Vec<FailedRow>,
    pub started_by: Option<Uuid>,
    pub started_by_name: Option<String>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
    pub stop_requested: bool,
    pub file_count: i64,
    pub file_bytes: i64,
}

impl Batch {
    pub fn defaults(&self) -> Defaults {
        Defaults {
            doc_type: self.default_type.clone(),
            department: self.default_department.clone(),
            owner: self.default_owner.clone(),
        }
    }

    /// Whether it is waiting for an administrator: files can be added, and
    /// it can be started.
    pub fn is_preparing(&self) -> bool {
        self.state == BatchState::Preparing
    }

    /// The counts so far, as one run's outcome (for `import.finished`).
    fn totals(&self, stopped: Option<String>, finished: bool) -> RunOutcome {
        RunOutcome {
            created: usize::try_from(self.created_count).unwrap_or(0),
            skipped: usize::try_from(self.skipped_count).unwrap_or(0),
            failed: self
                .failed
                .iter()
                .map(|f| (f.row, f.message.clone()))
                .collect(),
            next: (!finished).then(|| usize::try_from(self.next_row).unwrap_or(0)),
            stopped,
        }
    }
}

/// A file added to a batch.
#[derive(Clone, Debug, Serialize)]
pub struct StagedName {
    pub name: String,
    pub size_bytes: i64,
    pub media_type: String,
    pub added_at: DateTime<Utc>,
}

/// What adding one file came to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AddedFile {
    pub name: String,
    /// Why it wasn't added.
    pub error: Option<String>,
}

/// The check of a batch as the page shows it.
#[derive(Clone, Debug)]
pub struct BatchCheck {
    pub result: CheckResult,
    pub forecast: Option<Forecast>,
    /// Files the CSV names that haven't been added, as the CSV names them.
    pub missing: Vec<String>,
    /// Files added that no row names.
    pub unused: Vec<String>,
}

impl BatchCheck {
    /// Whether **Import** may be offered.
    pub fn can_start(&self) -> bool {
        !self.result.has_problems() && self.missing.is_empty() && !self.result.planned.is_empty()
    }
}

fn require_admin(ctx: &Ctx) -> CoreResult<()> {
    match ctx.principal() {
        Some(p) if p.has_org_role(role_keys::ADMIN) => Ok(()),
        _ => Err(CoreError::Forbidden(None)),
    }
}

fn empty_to_none(s: Option<String>) -> Option<String> {
    s.map(|v| v.trim().to_owned()).filter(|v| !v.is_empty())
}

fn count(n: usize) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

async fn load(db: &PgPool, id: Uuid) -> CoreResult<Batch> {
    let r = sqlx::query!(
        r#"SELECT b.id, b.created_by, c.display_name AS created_by_name, b.created_at, b.updated_at,
                  b.state, b.csv_name, b.csv_text, b.csv_sha256, b.default_type, b.default_department,
                  b.default_owner, b.total_rows, b.next_row, b.created_count, b.skipped_count, b.failed,
                  b.started_by, s.display_name AS "started_by_name?", b.started_at, b.finished_at,
                  b.last_error, b.stop_requested,
                  (SELECT count(*) FROM import_batch_files f WHERE f.batch_id = b.id) AS "file_count!",
                  (SELECT coalesce(sum(size_bytes), 0)::bigint FROM import_batch_files f
                    WHERE f.batch_id = b.id) AS "file_bytes!"
             FROM import_batches b
             JOIN users c ON c.id = b.created_by
             LEFT JOIN users s ON s.id = b.started_by
            WHERE b.id = $1"#,
        id
    )
    .fetch_optional(db)
    .await?
    .ok_or(CoreError::NotFound)?;
    Ok(Batch {
        id: r.id,
        created_by: r.created_by,
        created_by_name: r.created_by_name,
        created_at: r.created_at,
        updated_at: r.updated_at,
        state: BatchState::parse(&r.state)?,
        csv_name: r.csv_name,
        csv_text: r.csv_text,
        csv_sha256: r.csv_sha256,
        default_type: r.default_type,
        default_department: r.default_department,
        default_owner: r.default_owner,
        total_rows: r.total_rows,
        next_row: r.next_row,
        created_count: r.created_count,
        skipped_count: r.skipped_count,
        failed: serde_json::from_value(r.failed).unwrap_or_default(),
        started_by: r.started_by,
        started_by_name: r.started_by_name,
        started_at: r.started_at,
        finished_at: r.finished_at,
        last_error: r.last_error,
        stop_requested: r.stop_requested,
        file_count: r.file_count,
        file_bytes: r.file_bytes,
    })
}

fn batch_event(ctx: &Ctx, action: &str, b: &Batch) -> AuditEvent {
    run::import_event(ctx, action, b.id, &b.csv_name)
}

/// Start a batch from an uploaded CSV. A CSV that can't be read (an unknown
/// column, not UTF-8, too many rows) is refused, and no batch is made.
pub async fn create(
    core: &Core,
    ctx: &Ctx,
    csv_name: &str,
    bytes: &[u8],
    defaults: Defaults,
) -> CoreResult<Uuid> {
    require_admin(ctx)?;
    let rows = reader::read(bytes).map_err(|problems| {
        CoreError::Validation(
            problems
                .iter()
                .take(5)
                .map(|p| format!("{}: {}", report::place(p), p.message))
                .collect::<Vec<_>>()
                .join(" "),
        )
    })?;
    let text = std::str::from_utf8(bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes))
        .map_err(|_| CoreError::validation("The CSV isn't UTF-8 text."))?;
    let name = pdms_storage::spool::sanitize_file_name(csv_name);
    let sha = Sha256::digest(bytes).to_vec();
    let id = Uuid::now_v7();
    let user = ctx.user_id().ok_or(CoreError::Forbidden(None))?;
    let mut tx = core.db.begin().await?;
    sqlx::query!(
        "INSERT INTO import_batches (id, created_by, csv_name, csv_text, csv_sha256,
                                     default_type, default_department, default_owner)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
        id,
        user,
        name,
        text,
        sha,
        empty_to_none(defaults.doc_type),
        empty_to_none(defaults.department),
        empty_to_none(defaults.owner),
    )
    .execute(&mut *tx)
    .await?;
    let e = run::import_event(ctx, "import.batch_created", id, &name)
        .context("csv_sha256", hex::encode(&sha))
        .context("rows", count(rows.len()));
    pdms_audit::append(&mut tx, vec![e]).await?;
    tx.commit().await?;
    Ok(id)
}

pub async fn get(core: &Core, ctx: &Ctx, id: Uuid) -> CoreResult<Batch> {
    require_admin(ctx)?;
    load(&core.db, id).await
}

/// The most recent batches first.
pub async fn list(core: &Core, ctx: &Ctx, limit: i64) -> CoreResult<Vec<Batch>> {
    require_admin(ctx)?;
    let ids = sqlx::query_scalar!(
        "SELECT id FROM import_batches ORDER BY created_at DESC LIMIT $1",
        limit
    )
    .fetch_all(&core.db)
    .await?;
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        out.push(load(&core.db, id).await?);
    }
    Ok(out)
}

pub async fn files(core: &Core, ctx: &Ctx, id: Uuid) -> CoreResult<Vec<StagedName>> {
    require_admin(ctx)?;
    Ok(sqlx::query_as!(
        StagedName,
        "SELECT name, size_bytes, media_type, added_at FROM import_batch_files
          WHERE batch_id = $1 ORDER BY name_key",
        id
    )
    .fetch_all(&core.db)
    .await?)
}

/// Add files (one round of the picker). Each is checked and scanned as an
/// upload is; one that is refused is reported and the others are added. A
/// file with a name the batch already has replaces it.
pub async fn add_files(
    core: &Core,
    ctx: &Ctx,
    id: Uuid,
    uploads: Vec<Upload>,
) -> CoreResult<Vec<AddedFile>> {
    require_admin(ctx)?;
    let batch = load(&core.db, id).await?;
    if !batch.is_preparing() {
        return Err(CoreError::Conflict(
            "Files can only be added while the import is being prepared.".into(),
        ));
    }
    let limits = &core.config().import;
    let mut existing: HashMap<String, (i64, Vec<u8>)> = sqlx::query!(
        "SELECT name_key, size_bytes, sha256 FROM import_batch_files WHERE batch_id = $1",
        id
    )
    .fetch_all(&core.db)
    .await?
    .into_iter()
    .map(|r| (r.name_key, (r.size_bytes, r.sha256)))
    .collect();
    let mut total: i64 = existing.values().map(|(s, _)| *s).sum();

    let mut results = Vec::new();
    // (name, key, sha256, size, media type) of the files to record.
    let mut added: Vec<(String, String, Vec<u8>, i64, &'static str)> = Vec::new();
    let mut replaced: Vec<Vec<u8>> = Vec::new();
    for u in uploads {
        let name = u.file_name.clone();
        let key = staged_key(&name);
        let size = i64::try_from(u.file.size).unwrap_or(i64::MAX);
        let before = existing.get(&key).map(|(s, _)| *s);
        let files_after = existing.len() + usize::from(before.is_none());
        let bytes_after = total - before.unwrap_or(0) + size;
        let refuse = if key.is_empty() {
            Some("The file has no name.".to_owned())
        } else if files_after > usize::try_from(limits.max_batch_files).unwrap_or(usize::MAX) {
            Some(format!(
                "This import already holds the most files allowed ({}). Split the documents into several imports.",
                limits.max_batch_files
            ))
        } else if u64::try_from(bytes_after).unwrap_or(u64::MAX) > limits.max_batch_bytes {
            Some(format!(
                "This import would hold more than {} MB of files. Split the documents into several imports.",
                limits.max_batch_bytes / (1024 * 1024)
            ))
        } else {
            None
        };
        if let Some(error) = refuse {
            results.push(AddedFile {
                name,
                error: Some(error),
            });
            continue;
        }
        // Checked and scanned as an upload is; a refusal is audited there.
        let stored = match files::ingest(core, ctx, None, &u).await {
            Ok(s) => s,
            Err(CoreError::Validation(m)) => {
                results.push(AddedFile {
                    name,
                    error: Some(m),
                });
                continue;
            }
            Err(e) => return Err(e),
        };
        staging::stage(core, id, &u.file).await?;
        let sha = stored.sha256.0.to_vec();
        if let Some((_, old)) = existing.insert(key.clone(), (size, sha.clone()))
            && old != sha
        {
            replaced.push(old);
        }
        total = bytes_after;
        added.push((name.clone(), key, sha, size, stored.media_type));
        results.push(AddedFile { name, error: None });
    }

    if !added.is_empty() {
        let mut tx = core.db.begin().await?;
        for (name, key, sha, size, media_type) in &added {
            sqlx::query!(
                "INSERT INTO import_batch_files (batch_id, name, name_key, sha256, size_bytes, media_type)
                 VALUES ($1, $2, $3, $4, $5, $6)
                 ON CONFLICT (batch_id, name_key) DO UPDATE
                    SET name = EXCLUDED.name, sha256 = EXCLUDED.sha256,
                        size_bytes = EXCLUDED.size_bytes, media_type = EXCLUDED.media_type,
                        added_at = now()",
                id,
                name,
                key,
                sha,
                size,
                media_type,
            )
            .execute(&mut *tx)
            .await?;
        }
        sqlx::query!(
            "UPDATE import_batches SET updated_at = now() WHERE id = $1",
            id
        )
        .execute(&mut *tx)
        .await?;
        let e = batch_event(ctx, "import.files_added", &batch)
            .context(
                "files",
                added.iter().map(|a| a.0.clone()).collect::<Vec<_>>(),
            )
            .context(
                "sha256",
                added.iter().map(|a| hex::encode(&a.2)).collect::<Vec<_>>(),
            )
            .context("size_bytes", added.iter().map(|a| a.3).collect::<Vec<_>>());
        pdms_audit::append(&mut tx, vec![e]).await?;
        tx.commit().await?;
    }
    for old in replaced {
        remove_if_unused(core, id, &old).await?;
    }
    Ok(results)
}

/// Delete a staged file that no name in the batch uses any more.
async fn remove_if_unused(core: &Core, id: Uuid, sha: &[u8]) -> CoreResult<()> {
    let used = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM import_batch_files WHERE batch_id = $1 AND sha256 = $2) AS "e!""#,
        id,
        sha
    )
    .fetch_one(&core.db)
    .await?;
    if !used && let Ok(bytes) = <[u8; 32]>::try_from(sha) {
        staging::remove(core, id, &BlobHash(bytes)).await?;
    }
    Ok(())
}

/// Take a file out of a batch that is being prepared.
pub async fn remove_file(core: &Core, ctx: &Ctx, id: Uuid, name: &str) -> CoreResult<()> {
    require_admin(ctx)?;
    let batch = load(&core.db, id).await?;
    if !batch.is_preparing() {
        return Err(CoreError::Conflict(
            "Files can only be removed while the import is being prepared.".into(),
        ));
    }
    let mut tx = core.db.begin().await?;
    let removed = sqlx::query!(
        "DELETE FROM import_batch_files WHERE batch_id = $1 AND name_key = $2
         RETURNING name, sha256",
        id,
        staged_key(name)
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(CoreError::NotFound)?;
    sqlx::query!(
        "UPDATE import_batches SET updated_at = now() WHERE id = $1",
        id
    )
    .execute(&mut *tx)
    .await?;
    let e = batch_event(ctx, "import.file_removed", &batch)
        .context("file", removed.name)
        .context("sha256", hex::encode(&removed.sha256));
    pdms_audit::append(&mut tx, vec![e]).await?;
    tx.commit().await?;
    remove_if_unused(core, id, &removed.sha256).await
}

/// The batch's files, as the check wants them.
async fn staged(core: &Core, id: Uuid) -> CoreResult<HashMap<String, PlannedFile>> {
    Ok(sqlx::query!(
        "SELECT name, name_key, sha256, size_bytes, media_type FROM import_batch_files WHERE batch_id = $1",
        id
    )
    .fetch_all(&core.db)
    .await?
    .into_iter()
    .map(|r| {
        (
            r.name_key,
            PlannedFile {
                path: staging::file_path(core, id, &r.sha256),
                name: r.name,
                size: u64::try_from(r.size_bytes).unwrap_or(0),
                media_type: known_media_type(&r.media_type),
            },
        )
    })
    .collect())
}

/// Check a batch as `ctx` would import it: the CSV, the files, and that
/// `ctx` may create documents in each row's department (spec §5).
async fn check_inner(core: &Core, ctx: &Ctx, batch: &Batch) -> CoreResult<BatchCheck> {
    let rows = match reader::read(batch.csv_text.as_bytes()) {
        Ok(rows) => rows,
        Err(problems) => {
            return Ok(BatchCheck {
                result: CheckResult {
                    problems,
                    ..Default::default()
                },
                forecast: None,
                missing: Vec::new(),
                unused: Vec::new(),
            });
        }
    };
    let map = staged(core, batch.id).await?;
    let mut missing = Vec::new();
    let mut used = std::collections::HashSet::new();
    for raw in &rows {
        if let Some(f) = raw.get("file") {
            let key = staged_key(f);
            if map.contains_key(&key) {
                used.insert(key);
            } else if !missing.iter().any(|m: &String| staged_key(m) == key) {
                missing.push(f.to_owned());
            }
        }
    }
    let mut unused: Vec<String> = map
        .iter()
        .filter(|(k, _)| !used.contains(*k))
        .map(|(_, f)| f.name.clone())
        .collect();
    unused.sort();
    let mut result = check::check(core, &rows, &batch.defaults(), &FileSource::Staged(map)).await?;
    let creatable: std::collections::HashSet<Uuid> =
        crate::documents::access::creatable_departments(core, ctx)
            .await?
            .into_iter()
            .map(|(id, _)| id)
            .collect();
    for p in &result.planned {
        if !creatable.contains(&p.metadata.department_id) {
            result.problems.push(super::Problem::new(
                p.row,
                Some("department"),
                "You don't have permission to create documents in this department.",
            ));
        }
    }
    result.problems.sort_by_key(|p| p.row);
    let forecast = if result.planned.is_empty() {
        None
    } else {
        Some(forecast::forecast(core, &result.planned, Utc::now()).await?)
    };
    Ok(BatchCheck {
        result,
        forecast,
        missing,
        unused,
    })
}

/// Check the batch as it stands (run again after every change).
pub async fn check(core: &Core, ctx: &Ctx, id: Uuid) -> CoreResult<BatchCheck> {
    require_admin(ctx)?;
    let batch = load(&core.db, id).await?;
    check_inner(core, ctx, &batch).await
}

fn enqueue_key(id: Uuid, what: &str) -> String {
    format!("import:{id}:{what}")
}

/// **Import**: check again and, if nothing stops it, hand it to the worker.
/// Also **Resume** for a stopped batch, which carries on where it stopped.
pub async fn start(core: &Core, ctx: &Ctx, id: Uuid) -> CoreResult<()> {
    require_admin(ctx)?;
    let batch = load(&core.db, id).await?;
    let resuming = match batch.state {
        BatchState::Preparing => false,
        BatchState::Stopped => true,
        _ => {
            return Err(CoreError::Conflict(format!(
                "This import is {} and can't be started.",
                batch.state.label().to_lowercase()
            )));
        }
    };
    let checked = check_inner(core, ctx, &batch).await?;
    if !checked.can_start() {
        return Err(CoreError::validation(
            "This import can't start until every problem is fixed and every file is added.",
        ));
    }
    let user = ctx.user_id().ok_or(CoreError::Forbidden(None))?;
    let total = i32::try_from(checked.result.planned.len()).unwrap_or(i32::MAX);
    let mut tx = core.db.begin().await?;
    let updated = sqlx::query!(
        "UPDATE import_batches
            SET state = 'importing', started_by = coalesce(started_by, $2),
                started_at = coalesce(started_at, now()), total_rows = $3,
                stop_requested = false, last_error = NULL, updated_at = now()
          WHERE id = $1 AND state IN ('preparing', 'stopped')",
        id,
        user,
        total,
    )
    .execute(&mut *tx)
    .await
    .map_err(|e| {
        CoreError::conflict_on_unique(
            e,
            "Another import is running. Start this one when it has finished.",
        )
    })?;
    if updated.rows_affected() == 0 {
        return Err(CoreError::Conflict(
            "This import changed meanwhile. Reload the page.".into(),
        ));
    }
    let e = if resuming {
        batch_event(ctx, "import.resumed", &batch).context("from_row", i64::from(batch.next_row))
    } else {
        run::started_event(
            ctx,
            id,
            &batch.csv_name,
            &hex::encode(&batch.csv_sha256),
            checked.result.planned.len(),
            None,
        )
    };
    pdms_audit::append(&mut tx, vec![e]).await?;
    jobs::enqueue(
        &mut *tx,
        NewJob::new(IMPORT_JOB, json!({ "batch_id": id }))
            .idempotency_key(enqueue_key(id, &format!("start:{}", Uuid::now_v7())))
            .max_attempts(6),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

/// **Stop**: the import stops before its next run; the documents already
/// created stay, and it can be resumed.
pub async fn request_stop(core: &Core, ctx: &Ctx, id: Uuid) -> CoreResult<()> {
    require_admin(ctx)?;
    let batch = load(&core.db, id).await?;
    let mut tx = core.db.begin().await?;
    let updated = sqlx::query!(
        "UPDATE import_batches SET stop_requested = true, updated_at = now()
          WHERE id = $1 AND state = 'importing'",
        id
    )
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() == 0 {
        return Err(CoreError::Conflict("This import isn't running.".into()));
    }
    pdms_audit::append(
        &mut tx,
        vec![batch_event(ctx, "import.stop_requested", &batch)],
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

/// **Cancel** a batch that hasn't started, or has stopped: its files are
/// deleted; documents already created stay.
pub async fn cancel(core: &Core, ctx: &Ctx, id: Uuid) -> CoreResult<()> {
    require_admin(ctx)?;
    let batch = load(&core.db, id).await?;
    cancel_inner(core, ctx, &batch, None).await
}

async fn cancel_inner(
    core: &Core,
    ctx: &Ctx,
    batch: &Batch,
    reason: Option<&str>,
) -> CoreResult<()> {
    let mut tx = core.db.begin().await?;
    let updated = sqlx::query!(
        "UPDATE import_batches SET state = 'cancelled', finished_at = now(), updated_at = now()
          WHERE id = $1 AND state IN ('preparing', 'stopped')",
        batch.id
    )
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() == 0 {
        return Err(CoreError::Conflict(
            "Only an import that hasn't started, or has stopped, can be cancelled.".into(),
        ));
    }
    let mut e = batch_event(ctx, "import.cancelled", batch);
    if let Some(r) = reason {
        e = e.context("reason", r);
    }
    pdms_audit::append(&mut tx, vec![e]).await?;
    tx.commit().await?;
    staging::purge(core, batch.id).await
}

// ---------------------------------------------------------------------------
// The worker
// ---------------------------------------------------------------------------

/// The `IMPORT_JOB` handler.
pub async fn run_job(core: &Core, job: &Job) -> Result<(), JobError> {
    let id: Uuid = job
        .payload
        .get("batch_id")
        .and_then(|v| v.as_str())
        .and_then(|s| s.parse().ok())
        .ok_or(JobError::permanent("missing batch_id"))?;
    run_batch(core, id, job.attempts >= job.max_attempts)
        .await
        .map_err(|e| JobError::from(e.to_string()))
}

/// One run of a batch. Only one runs at a time for a batch (an advisory
/// lock), so a job run twice after a crash can't import side by side.
/// `last_attempt`: when this run stops on a failure, the batch becomes
/// Stopped instead of being retried.
pub async fn run_batch(core: &Core, id: Uuid, last_attempt: bool) -> CoreResult<()> {
    run_batch_with(core, id, last_attempt, RUN_BUDGET).await
}

/// [`run_batch`] with another time budget (tests split a run into one
/// document per run with `Duration::ZERO`).
pub async fn run_batch_with(
    core: &Core,
    id: Uuid,
    last_attempt: bool,
    budget: Duration,
) -> CoreResult<()> {
    let key = i64::from_be_bytes(id.as_bytes()[..8].try_into().unwrap_or([0; 8]));
    let mut lock = core.db.acquire().await?;
    let got = sqlx::query_scalar!(r#"SELECT pg_try_advisory_lock($1) AS "got!""#, key)
        .fetch_one(&mut *lock)
        .await?;
    if !got {
        return Ok(());
    }
    let result = run_locked(core, id, last_attempt, budget).await;
    let _ = sqlx::query_scalar!(r#"SELECT pg_advisory_unlock($1) AS "ok!""#, key)
        .fetch_one(&mut *lock)
        .await;
    result
}

async fn run_locked(core: &Core, id: Uuid, last_attempt: bool, budget: Duration) -> CoreResult<()> {
    let batch = load(&core.db, id).await?;
    if batch.state != BatchState::Importing {
        return Ok(());
    }
    // Act as the administrator who started it, so the documents show them
    // as their creator and the usual access check applies.
    let system = Ctx::system("worker:import");
    let Some(user) = batch.started_by else {
        return stop(
            core,
            &system,
            &batch,
            "No one is recorded as having started it.",
        )
        .await;
    };
    let ctx = match crate::auth::principal::load(&core.db, user).await {
        Ok(p) if p.has_org_role(role_keys::ADMIN) => {
            let name = batch.started_by_name.clone().unwrap_or_default();
            Ctx::user(p, &name, AuthMethod::System, &ClientInfo::default())
        }
        _ => {
            let why = format!(
                "{} is no longer an active administrator, so the import stopped. Another administrator can resume it.",
                batch
                    .started_by_name
                    .as_deref()
                    .unwrap_or("The person who started it")
            );
            return stop(core, &system, &batch, &why).await;
        }
    };
    if batch.stop_requested {
        return stop(core, &ctx, &batch, "Stopped by an administrator.").await;
    }
    let checked = check_inner(core, &ctx, &batch).await?;
    if !checked.can_start() {
        return stop(
            core,
            &ctx,
            &batch,
            "Something changed since the import started (a person, department, type, tag or permission). Check the import page, then resume.",
        )
        .await;
    }
    let planned = &checked.result.planned;
    let opts = RunOptions {
        batch: id,
        by: None,
        budget: Some(budget),
    };
    let start = usize::try_from(batch.next_row).unwrap_or(0);
    let out = run::run(core, &ctx, planned, start, &opts, |_, _| {}).await?;

    let next = out.next.unwrap_or(planned.len());
    let mut failed = batch.failed.clone();
    failed.extend(out.failed.iter().map(|(row, message)| FailedRow {
        row: *row,
        message: message.clone(),
    }));
    let mut after = batch.clone();
    after.next_row = i32::try_from(next).unwrap_or(i32::MAX);
    after.created_count += i32::try_from(out.created).unwrap_or(0);
    after.skipped_count += i32::try_from(out.skipped).unwrap_or(0);
    after.failed = failed;
    let finished = out.next.is_none();
    let state = match (&out.stopped, finished) {
        (Some(_), _) if last_attempt => BatchState::Stopped,
        (None, true) if after.failed.is_empty() => BatchState::Imported,
        (None, true) => BatchState::FinishedWithProblems,
        _ => BatchState::Importing,
    };

    let mut tx = core.db.begin().await?;
    sqlx::query!(
        "UPDATE import_batches
            SET state = $2, next_row = $3, created_count = $4, skipped_count = $5, failed = $6,
                last_error = $7, updated_at = now(),
                finished_at = CASE WHEN $2 IN ('imported', 'finished_with_problems') THEN now() END
          WHERE id = $1",
        id,
        state.as_str(),
        after.next_row,
        after.created_count,
        after.skipped_count,
        serde_json::to_value(&after.failed).map_err(CoreError::internal)?,
        out.stopped.clone(),
    )
    .execute(&mut *tx)
    .await?;
    match state {
        BatchState::Importing if out.stopped.is_none() => {
            // The time budget ran out: queue the next run.
            jobs::enqueue(
                &mut *tx,
                NewJob::new(IMPORT_JOB, json!({ "batch_id": id }))
                    .idempotency_key(enqueue_key(id, &format!("at:{next}")))
                    .max_attempts(6),
            )
            .await?;
        }
        BatchState::Importing => {}
        _ => {
            let e = run::finished_event(
                &ctx,
                id,
                &batch.csv_name,
                None,
                &after.totals(out.stopped.clone(), finished),
            );
            pdms_audit::append(&mut tx, vec![e]).await?;
        }
    }
    tx.commit().await?;
    if state.is_finished() {
        staging::purge(core, id).await?;
    }
    match (&out.stopped, state) {
        // A failure that hit every row: retry later, from where it stopped.
        (Some(why), BatchState::Importing) => Err(CoreError::Unavailable(why.clone())),
        _ => Ok(()),
    }
}

/// Stop a batch, saying why. It can be resumed.
async fn stop(core: &Core, ctx: &Ctx, batch: &Batch, why: &str) -> CoreResult<()> {
    let mut tx = core.db.begin().await?;
    sqlx::query!(
        "UPDATE import_batches
            SET state = 'stopped', stop_requested = false, last_error = $2, updated_at = now()
          WHERE id = $1 AND state = 'importing'",
        batch.id,
        why
    )
    .execute(&mut *tx)
    .await?;
    let e = run::finished_event(
        ctx,
        batch.id,
        &batch.csv_name,
        None,
        &batch.totals(Some(why.to_owned()), false),
    );
    pdms_audit::append(&mut tx, vec![e]).await?;
    tx.commit().await?;
    Ok(())
}

/// Cancel batches left unstarted for `STALE_DAYS` and delete their files.
pub async fn cleanup(core: &Core) -> CoreResult<usize> {
    let ids = sqlx::query_scalar!(
        "SELECT id FROM import_batches
          WHERE state = 'preparing' AND updated_at < now() - make_interval(days => $1)",
        STALE_DAYS
    )
    .fetch_all(&core.db)
    .await?;
    let ctx = Ctx::system("maintenance");
    let mut n = 0;
    for id in ids {
        let batch = load(&core.db, id).await?;
        match cancel_inner(
            core,
            &ctx,
            &batch,
            Some("unused for 14 days; its files were deleted"),
        )
        .await
        {
            Ok(()) => n += 1,
            // Started meanwhile.
            Err(CoreError::Conflict(_)) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(n)
}
