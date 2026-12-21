// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 PDMS contributors
//! Importing: creating the documents a check planned (spec §3.1, §3.4,
//! §3.5). Each document is created by `documents::create_imported`, one at a
//! time, so one that is created stays created whatever happens next.

use std::time::{Duration, Instant};

use pdms_audit::{AuditEvent, Category, Outcome as AuditOutcome};
use pdms_storage::spool::{SpoolError, SpoolWriter, sanitize_file_name};
use serde::Serialize;
use sha2::{Digest, Sha256};
use tokio::io::AsyncReadExt;
use uuid::Uuid;

use super::check::{self, CheckResult, Defaults, FileSource, PlannedFile, PlannedRow};
use super::lookup::Lookups;
use super::reader;
use crate::Core;
use crate::context::Ctx;
use crate::documents::files::Upload;
use crate::documents::{self, DocumentStatus, ImportInfo, NewDocument};
use crate::error::{CoreError, CoreResult};

/// The note on an imported document's first version.
pub const VERSION_NOTE: &str = "Imported";

#[derive(Clone, Debug)]
pub struct RunOptions {
    pub batch: Uuid,
    /// Who ran it, when the actor is the system.
    pub by: Option<String>,
    /// Stop after this long, between documents, so a worker can split the
    /// work into runs. `None` runs to the end.
    pub budget: Option<Duration>,
}

/// What a run did.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct RunOutcome {
    pub created: usize,
    /// Rows a live document already came from.
    pub skipped: usize,
    /// (row, why) for rows that failed on their own, such as a file the virus
    /// scanner rejected. The run went on past them.
    pub failed: Vec<(usize, String)>,
    /// Where the next run carries on (an index into the planned rows), when
    /// this one stopped early.
    pub next: Option<usize>,
    /// Why it stopped early, when that wasn't the time budget.
    pub stopped: Option<String>,
}

/// Create the planned documents from `start_at` (an index into `planned`).
/// `progress` is told (done, total) after each row.
pub async fn run(
    core: &Core,
    ctx: &Ctx,
    planned: &[PlannedRow],
    start_at: usize,
    opts: &RunOptions,
    mut progress: impl FnMut(usize, usize),
) -> CoreResult<RunOutcome> {
    let started = Instant::now();
    let total = planned.len();
    let mut out = RunOutcome::default();
    for (i, p) in planned.iter().enumerate().skip(start_at) {
        if i > start_at && opts.budget.is_some_and(|b| started.elapsed() >= b) {
            out.next = Some(i);
            break;
        }
        if imported_before(core, p).await? {
            out.skipped += 1;
            progress(i + 1, total);
            continue;
        }
        match import_row(core, ctx, p, opts).await {
            Ok(None) => out.created += 1,
            Ok(Some(warning)) => {
                out.created += 1;
                out.failed.push((p.row, warning));
            }
            Err(CoreError::Conflict(m)) if m == documents::ALREADY_IMPORTED => out.skipped += 1,
            // Wrong with this row only: report it and go on.
            Err(CoreError::Validation(m)) => out.failed.push((p.row, m)),
            // Will hit every row (the database, SharePoint, the disk): stop
            // here, so running again carries on from this row.
            Err(e) => {
                out.next = Some(i);
                out.stopped = Some(format!("Row {}: {e}", p.row));
                break;
            }
        }
        progress(i + 1, total);
    }
    Ok(out)
}

async fn imported_before(core: &Core, p: &PlannedRow) -> CoreResult<bool> {
    let Some(key) = &p.import_key else {
        return Ok(false);
    };
    Ok(sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM documents WHERE import_ref = $1 AND deleted_at IS NULL) AS "e!""#,
        key
    )
    .fetch_one(&core.db)
    .await?)
}

/// Create one document. `Ok(Some(..))` means it was created but something
/// after that didn't work (archiving it).
async fn import_row(
    core: &Core,
    ctx: &Ctx,
    p: &PlannedRow,
    opts: &RunOptions,
) -> CoreResult<Option<String>> {
    let file = match &p.file {
        Some(f) => Some(spool(core, f).await?),
        None => None,
    };
    let new = NewDocument {
        metadata: p.metadata.clone(),
        owner_id: p.owner_id,
        status: p.status,
        visibility: p.visibility,
        tags: p.tags.clone(),
        file,
        note: VERSION_NOTE.to_owned(),
    };
    let info = ImportInfo {
        batch: opts.batch,
        row: p.row,
        key: p.import_key.clone(),
        reference: p.reference.clone(),
        by: opts.by.clone(),
    };
    let id = documents::create_imported(core, ctx, new, &info).await?;
    if p.archive
        && let Err(e) = documents::change_status(
            core,
            ctx,
            id,
            DocumentStatus::Archived,
            "Imported as archived",
        )
        .await
    {
        return Ok(Some(format!("Imported, but it couldn't be archived: {e}")));
    }
    Ok(None)
}

/// Copy the file into the upload spool, as a browser upload arrives, so it
/// gets exactly the same checks.
async fn spool(core: &Core, f: &PlannedFile) -> CoreResult<Upload> {
    let unreadable = |e: std::io::Error| {
        CoreError::Validation(format!("The file “{}” can't be read: {e}", f.name))
    };
    let storage = &core.config().storage;
    let mut w = SpoolWriter::create(&storage.spool_path, storage.max_upload_bytes)
        .await
        .map_err(|e| CoreError::internal(format!("upload spool: {e}")))?;
    let mut src = tokio::fs::File::open(&f.path).await.map_err(unreadable)?;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = src.read(&mut buf).await.map_err(unreadable)?;
        if n == 0 {
            break;
        }
        w.write(&buf[..n]).await.map_err(|e| match e {
            SpoolError::TooLarge { .. } => CoreError::Validation(format!(
                "The file “{}” is larger than the upload limit.",
                f.name
            )),
            SpoolError::Io(e) => CoreError::internal(format!("upload spool: {e}")),
        })?;
    }
    let file = w
        .finish()
        .await
        .map_err(|e| CoreError::internal(format!("upload spool: {e}")))?;
    Ok(Upload {
        file,
        file_name: sanitize_file_name(&f.name),
    })
}

/// An import's own audit event (not a document's).
pub(crate) fn import_event(ctx: &Ctx, action: &str, batch: Uuid, csv_name: &str) -> AuditEvent {
    AuditEvent::new(Category::Admin, action, ctx.actor.clone(), "import")
        .object(batch, Some(csv_name))
        .context("import_batch", batch.to_string())
}

/// `import.started`: which CSV, how many rows, and who ran it.
pub(crate) fn started_event(
    ctx: &Ctx,
    batch: Uuid,
    csv_name: &str,
    csv_sha256: &str,
    rows: usize,
    by: Option<&str>,
) -> AuditEvent {
    let e = import_event(ctx, "import.started", batch, csv_name)
        .context("csv_sha256", csv_sha256)
        .context("rows", i64::try_from(rows).unwrap_or(i64::MAX));
    match by {
        Some(by) => e.context("import_by", by),
        None => e,
    }
}

/// `import.finished`: the counts, and whether it stopped early.
pub(crate) fn finished_event(
    ctx: &Ctx,
    batch: Uuid,
    csv_name: &str,
    by: Option<&str>,
    out: &RunOutcome,
) -> AuditEvent {
    let mut e = import_event(ctx, "import.finished", batch, csv_name)
        .context("created", i64::try_from(out.created).unwrap_or(i64::MAX))
        .context("skipped", i64::try_from(out.skipped).unwrap_or(i64::MAX))
        .context(
            "failed",
            i64::try_from(out.failed.len()).unwrap_or(i64::MAX),
        )
        .context("stopped_early", out.next.is_some());
    if let Some(why) = &out.stopped {
        e = e.context("stopped_because", why.clone());
    }
    if let Some(by) = by {
        e = e.context("import_by", by);
    }
    if out.next.is_some() || !out.failed.is_empty() {
        e = e.outcome(AuditOutcome::Failure);
    }
    e
}

/// Record `import.started` on its own (the command line: no change of state
/// goes with it).
pub async fn record_started(
    core: &Core,
    ctx: &Ctx,
    batch: Uuid,
    csv_name: &str,
    csv_sha256: &str,
    rows: usize,
    by: Option<&str>,
) -> CoreResult<()> {
    let e = started_event(ctx, batch, csv_name, csv_sha256, rows, by);
    pdms_audit::record(&core.db, vec![e]).await?;
    Ok(())
}

/// Record `import.finished` on its own (the command line).
pub async fn record_finished(
    core: &Core,
    ctx: &Ctx,
    batch: Uuid,
    csv_name: &str,
    by: Option<&str>,
    out: &RunOutcome,
) -> CoreResult<()> {
    let e = finished_event(ctx, batch, csv_name, by, out);
    pdms_audit::record(&core.db, vec![e]).await?;
    Ok(())
}

/// What importing a CSV came to.
#[derive(Debug)]
pub enum ImportResult {
    /// Something stopped it before anything was created: fix and run again.
    Refused(CheckResult),
    Done {
        batch: Uuid,
        outcome: RunOutcome,
    },
}

/// The command line's import: read and check the CSV; if nothing stops it,
/// create every new row in one run, with its start and end audited.
#[allow(clippy::too_many_arguments)]
pub async fn import_csv(
    core: &Core,
    ctx: &Ctx,
    csv_name: &str,
    bytes: &[u8],
    defaults: &Defaults,
    files: &FileSource,
    by: Option<&str>,
    progress: impl FnMut(usize, usize),
) -> CoreResult<ImportResult> {
    // `--by` names a real, active person, so a typo can't reach the audit log.
    let by = match by {
        Some(b) => {
            let lookups = Lookups::load(core).await?;
            let p = lookups.person(b).map_err(CoreError::Validation)?;
            Some(match (&p.email, &p.username) {
                (Some(e), _) => format!("{} <{e}>", p.name),
                (None, Some(u)) => format!("{} ({u})", p.name),
                (None, None) => p.name.clone(),
            })
        }
        None => None,
    };
    let rows = match reader::read(bytes) {
        Ok(rows) => rows,
        Err(problems) => {
            return Ok(ImportResult::Refused(CheckResult {
                problems,
                ..Default::default()
            }));
        }
    };
    let result = check::check(core, &rows, defaults, files).await?;
    if result.has_problems() {
        return Ok(ImportResult::Refused(result));
    }
    let batch = Uuid::now_v7();
    let sha = hex::encode(Sha256::digest(bytes));
    record_started(
        core,
        ctx,
        batch,
        csv_name,
        &sha,
        result.planned.len(),
        by.as_deref(),
    )
    .await?;
    let opts = RunOptions {
        batch,
        by: by.clone(),
        budget: None,
    };
    let outcome = run(core, ctx, &result.planned, 0, &opts, progress).await?;
    record_finished(core, ctx, batch, csv_name, by.as_deref(), &outcome).await?;
    Ok(ImportResult::Done { batch, outcome })
}
