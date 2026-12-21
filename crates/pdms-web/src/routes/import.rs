// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 PDMS contributors
//! Administration → Import documents (BI spec §1.2; D-125): a CSV of existing
//! documents plus their files, checked, then imported by the worker. For
//! global administrators only: every handler checks the role, on top of the
//! admin layer.

use askama::Template;
use axum::Extension;
use axum::extract::{Form, Multipart, Path, Query, State};
use axum::http::{HeaderMap, header};
use axum::response::{Html, IntoResponse, Response};
use pdms_core::CoreError;
use pdms_core::import::batch::{self, Batch, BatchCheck, BatchState};
use pdms_core::import::{Defaults, Severity, lookup, report, template};
use serde::Deserialize;
use tokio::io::AsyncReadExt;
use uuid::Uuid;

use crate::error::{AppError, AppResult};
use crate::middleware::DeferredCsrf;
use crate::session::CurrentUser;
use crate::state::AppState;
use crate::upload;
use crate::views::{FlashMsg, Layout, done, fmt_time, group_digits, human_size, redirect_with};

const LIST: &str = "/admin/import";

fn batch_path(id: Uuid) -> String {
    format!("{LIST}/{id}")
}

fn state_class(s: BatchState) -> &'static str {
    match s {
        BatchState::Preparing => "status-info",
        BatchState::Importing => "status-pending",
        BatchState::Stopped | BatchState::FinishedWithProblems => "status-warning",
        BatchState::Imported => "status-good",
        BatchState::Cancelled => "status-neutral",
    }
}

fn count(n: i32) -> String {
    group_digits(i64::from(n))
}

// ---------------------------------------------------------------------------
// The list and New import
// ---------------------------------------------------------------------------

pub struct BatchRow {
    pub id: Uuid,
    pub when: String,
    pub csv_name: String,
    pub by: String,
    pub state: &'static str,
    pub state_class: &'static str,
    pub rows: String,
    pub created: String,
    pub skipped: String,
    pub failed: usize,
}

#[derive(Template)]
#[template(path = "admin/import_list.html")]
struct ListPage {
    l: Layout,
    batches: Vec<BatchRow>,
    /// (key, name) of active document types.
    types: Vec<(String, String)>,
    /// (code, name) of active departments.
    departments: Vec<(String, String)>,
    max_files: String,
    max_gb: String,
    upload_mb: u64,
}

pub async fn list_page(
    State(state): State<AppState>,
    user: CurrentUser,
    flash: FlashMsg,
) -> AppResult<Html<String>> {
    user.require_global_admin(&state, LIST).await?;
    let batches = batch::list(&state.core, &user.ctx, 200)
        .await?
        .into_iter()
        .map(|b| BatchRow {
            id: b.id,
            when: fmt_time(state.tz, b.created_at),
            by: b.created_by_name.clone(),
            state: b.state.label(),
            state_class: state_class(b.state),
            rows: count(b.total_rows),
            created: count(b.created_count),
            skipped: count(b.skipped_count),
            failed: b.failed.len(),
            csv_name: b.csv_name,
        })
        .collect();
    let lookups = lookup::Lookups::load(&state.core).await?;
    let config = state.core.config();
    let page = ListPage {
        l: Layout::new(&state, &user, flash, "Import documents", "admin").admin_tab("import"),
        batches,
        types: lookups
            .types
            .iter()
            .filter(|t| t.is_active)
            .map(|t| (t.key.clone(), t.name.clone()))
            .collect(),
        departments: lookups
            .departments
            .iter()
            .filter(|d| d.is_active)
            .map(|d| (d.code.clone(), d.name.clone()))
            .collect(),
        max_files: group_digits(i64::from(config.import.max_batch_files)),
        max_gb: format!(
            "{:.0}",
            config.import.max_batch_bytes as f64 / (1024.0 * 1024.0 * 1024.0)
        ),
        upload_mb: config.storage.max_upload_bytes / (1024 * 1024),
    };
    Ok(Html(page.render()?))
}

pub async fn create(
    State(state): State<AppState>,
    user: CurrentUser,
    deferred: Option<Extension<DeferredCsrf>>,
    multipart: Multipart,
) -> AppResult<Response> {
    user.require_global_admin(&state, LIST).await?;
    let mut form = upload::read(&state, deferred.map(|e| e.0), multipart).await?;
    let Some(up) = form.file.take() else {
        return Ok(redirect_with(&state, LIST, false, "Choose a CSV file."));
    };
    // One byte over the limit is enough for the reader to say it's too large.
    let mut bytes = Vec::new();
    tokio::fs::File::open(&up.file.path)
        .await
        .map_err(|e| AppError::Core(CoreError::internal(e)))?
        .take(pdms_core::import::reader::MAX_CSV_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(|e| AppError::Core(CoreError::internal(e)))?;
    let defaults = Defaults {
        doc_type: Some(form.get("type").to_owned()),
        department: Some(form.get("department").to_owned()),
        owner: Some(form.get("owner").to_owned()),
    };
    match batch::create(&state.core, &user.ctx, &up.file_name, &bytes, defaults).await {
        Ok(id) => Ok(redirect_with(
            &state,
            &batch_path(id),
            true,
            "Import created. Add the files it names; the check below updates after every change.",
        )),
        Err(e) => done::<()>(&state, LIST, Err(e), ""),
    }
}

#[derive(Deserialize)]
pub struct TemplateQuery {
    #[serde(rename = "type", default)]
    doc_type: String,
}

/// The CSV template for a document type, as `pdms import template` prints it.
pub async fn template_csv(
    State(state): State<AppState>,
    user: CurrentUser,
    Query(q): Query<TemplateQuery>,
) -> AppResult<Response> {
    user.require_global_admin(&state, LIST).await?;
    let lookups = lookup::Lookups::load(&state.core).await?;
    let t = match lookups.doc_type(&q.doc_type) {
        Ok(t) => t,
        Err(m) => return Ok(redirect_with(&state, LIST, false, &m)),
    };
    let bytes = template::template(t, &lookups.fields)?;
    let name: String = t
        .key
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    Ok(csv_download(&format!("import-template-{name}.csv"), bytes))
}

fn csv_download(file_name: &str, body: Vec<u8>) -> Response {
    (
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8".to_owned()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{file_name}\""),
            ),
        ],
        body,
    )
        .into_response()
}

// ---------------------------------------------------------------------------
// One batch
// ---------------------------------------------------------------------------

/// What the progress box shows (also the polled fragment).
pub struct Progress {
    pub id: Uuid,
    pub importing: bool,
    pub state: &'static str,
    pub state_class: &'static str,
    pub done: String,
    pub total: String,
    pub created: String,
    pub skipped: String,
    pub failed: usize,
    pub stop_requested: bool,
}

impl Progress {
    fn of(b: &Batch) -> Self {
        Progress {
            id: b.id,
            importing: b.state == BatchState::Importing,
            state: b.state.label(),
            state_class: state_class(b.state),
            done: count(b.next_row),
            total: count(b.total_rows),
            created: count(b.created_count),
            skipped: count(b.skipped_count),
            failed: b.failed.len(),
            stop_requested: b.stop_requested,
        }
    }
}

pub struct ProblemRow {
    pub place: String,
    pub message: String,
    pub warning: bool,
}

pub struct CheckView {
    pub can_start: bool,
    pub ready: usize,
    pub rows_with_problems: usize,
    pub imported_before: usize,
    pub problems: Vec<ProblemRow>,
    pub stopping: usize,
    pub warnings: usize,
    pub missing: Vec<String>,
    pub unused: Vec<String>,
    pub overdue: usize,
    pub expired: usize,
    pub renewal_due: usize,
    pub reminders: usize,
    pub reminders_by_owner: Vec<(String, usize)>,
}

impl CheckView {
    fn of(c: BatchCheck) -> Self {
        let can_start = c.can_start();
        let r = &c.result;
        let f = c.forecast.unwrap_or_default();
        CheckView {
            can_start,
            ready: r.ready(),
            rows_with_problems: r.rows_with_problems(),
            imported_before: r.imported_before(),
            stopping: r.problems.iter().filter(|p| p.stops_import()).count(),
            warnings: r
                .problems
                .iter()
                .filter(|p| p.severity == Severity::Warning)
                .count(),
            problems: r
                .problems
                .iter()
                .map(|p| ProblemRow {
                    place: report::place(p),
                    message: p.message.clone(),
                    warning: !p.stops_import(),
                })
                .collect(),
            missing: c.missing,
            unused: c.unused,
            overdue: f.overdue,
            expired: f.expired,
            renewal_due: f.renewal_due,
            reminders: f.reminders,
            reminders_by_owner: f.reminders_by_owner.into_iter().collect(),
        }
    }
}

pub struct FileRow {
    pub name: String,
    pub size: String,
    pub added: String,
}

#[derive(Template)]
#[template(path = "admin/import_batch.html")]
struct BatchPage {
    l: Layout,
    id: Uuid,
    csv_name: String,
    state: BatchState,
    created: String,
    started: String,
    finished: String,
    defaults: String,
    last_error: Option<String>,
    p: Progress,
    check: Option<CheckView>,
    files: Vec<FileRow>,
    file_bytes: String,
    failed: Vec<batch::FailedRow>,
    upload_mb: u64,
}

impl BatchPage {
    fn preparing(&self) -> bool {
        self.state == BatchState::Preparing
    }
    fn stopped(&self) -> bool {
        self.state == BatchState::Stopped
    }
    fn importing(&self) -> bool {
        self.state == BatchState::Importing
    }
    fn can_cancel(&self) -> bool {
        self.preparing() || self.stopped()
    }
}

fn by_at(
    name: Option<&str>,
    at: Option<chrono::DateTime<chrono::Utc>>,
    tz: chrono_tz::Tz,
) -> String {
    match (name, at) {
        (Some(n), Some(t)) => format!("{} by {n}", fmt_time(tz, t)),
        (None, Some(t)) => fmt_time(tz, t),
        _ => String::new(),
    }
}

pub async fn batch_page(
    State(state): State<AppState>,
    user: CurrentUser,
    flash: FlashMsg,
    Path(id): Path<Uuid>,
) -> AppResult<Html<String>> {
    user.require_global_admin(&state, LIST).await?;
    let b = batch::get(&state.core, &user.ctx, id).await?;
    // The check is only worth showing while it can still change something.
    let check = if matches!(b.state, BatchState::Preparing | BatchState::Stopped) {
        Some(CheckView::of(
            batch::check(&state.core, &user.ctx, id).await?,
        ))
    } else {
        None
    };
    let files = if b.is_preparing() {
        batch::files(&state.core, &user.ctx, id)
            .await?
            .into_iter()
            .map(|f| FileRow {
                name: f.name,
                size: human_size(Some(f.size_bytes)),
                added: fmt_time(state.tz, f.added_at),
            })
            .collect()
    } else {
        Vec::new()
    };
    let mut defaults: Vec<String> = Vec::new();
    for (label, v) in [
        ("type", &b.default_type),
        ("department", &b.default_department),
        ("owner", &b.default_owner),
    ] {
        if let Some(v) = v {
            defaults.push(format!("{label} {v}"));
        }
    }
    let page = BatchPage {
        l: Layout::new(
            &state,
            &user,
            flash,
            &format!("Import: {}", b.csv_name),
            "admin",
        )
        .admin_tab("import"),
        id,
        csv_name: b.csv_name.clone(),
        state: b.state,
        created: by_at(Some(&b.created_by_name), Some(b.created_at), state.tz),
        started: by_at(b.started_by_name.as_deref(), b.started_at, state.tz),
        finished: b
            .finished_at
            .map(|t| fmt_time(state.tz, t))
            .unwrap_or_default(),
        defaults: if defaults.is_empty() {
            "None".to_owned()
        } else {
            defaults.join(", ")
        },
        last_error: b.last_error.clone(),
        p: Progress::of(&b),
        check,
        files,
        file_bytes: human_size(Some(b.file_bytes)),
        failed: b.failed.clone(),
        upload_mb: state.core.config().storage.max_upload_bytes / (1024 * 1024),
    };
    Ok(Html(page.render()?))
}

#[derive(Template)]
#[template(path = "partials/import_progress.html")]
struct ProgressFragment {
    p: Progress,
}

/// The progress box, polled by the page while the import runs. Once it has
/// stopped or finished, the whole page is reloaded to show the results.
pub async fn progress(
    State(state): State<AppState>,
    user: CurrentUser,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> AppResult<Response> {
    user.require_global_admin(&state, LIST).await?;
    let b = batch::get(&state.core, &user.ctx, id).await?;
    let p = Progress::of(&b);
    let reload = !p.importing && headers.contains_key("hx-request");
    let html = Html(ProgressFragment { p }.render()?);
    Ok(if reload {
        ([("HX-Refresh", "true")], html).into_response()
    } else {
        html.into_response()
    })
}

/// The check's problems as a CSV, to fix in the spreadsheet.
pub async fn problems_csv(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
) -> AppResult<Response> {
    user.require_global_admin(&state, LIST).await?;
    let c = batch::check(&state.core, &user.ctx, id).await?;
    let body = report::problems_csv(&c.result.problems)?;
    Ok(csv_download("import-problems.csv", body))
}

/// The most refusals named in one message (it travels in a cookie).
const MAX_NAMED: usize = 5;

pub async fn add_files(
    State(state): State<AppState>,
    user: CurrentUser,
    deferred: Option<Extension<DeferredCsrf>>,
    Path(id): Path<Uuid>,
    multipart: Multipart,
) -> AppResult<Response> {
    user.require_global_admin(&state, LIST).await?;
    let to = batch_path(id);
    let form = match upload::read_many(&state, deferred.map(|e| e.0), multipart).await {
        Ok(f) => f,
        Err(AppError::Core(CoreError::Validation(m))) => {
            return Ok(redirect_with(
                &state,
                &to,
                false,
                &format!("{m} No files were added."),
            ));
        }
        Err(e) => return Err(e),
    };
    if form.files.is_empty() {
        return Ok(redirect_with(&state, &to, false, "Choose files to add."));
    }
    let results = match batch::add_files(&state.core, &user.ctx, id, form.files).await {
        Ok(r) => r,
        Err(e) => return done::<()>(&state, &to, Err(e), ""),
    };
    let added = results.iter().filter(|r| r.error.is_none()).count();
    let refused: Vec<String> = results
        .iter()
        .filter_map(|r| r.error.as_ref().map(|e| format!("{}: {e}", r.name)))
        .collect();
    let mut msg = format!("Added {added} file{}.", if added == 1 { "" } else { "s" });
    if !refused.is_empty() {
        msg.push_str(&format!(" Not added ({}): ", refused.len()));
        msg.push_str(&refused[..refused.len().min(MAX_NAMED)].join(" "));
        if refused.len() > MAX_NAMED {
            msg.push_str(&format!(" …and {} more.", refused.len() - MAX_NAMED));
        }
    }
    Ok(redirect_with(&state, &to, refused.is_empty(), &msg))
}

#[derive(Deserialize)]
pub struct NameForm {
    name: String,
}

pub async fn remove_file(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
    Form(f): Form<NameForm>,
) -> AppResult<Response> {
    user.require_global_admin(&state, LIST).await?;
    let r = batch::remove_file(&state.core, &user.ctx, id, &f.name).await;
    done(&state, &batch_path(id), r, &format!("Removed {}.", f.name))
}

pub async fn start(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
) -> AppResult<Response> {
    user.require_global_admin(&state, LIST).await?;
    let r = batch::start(&state.core, &user.ctx, id).await;
    done(
        &state,
        &batch_path(id),
        r,
        "Import started. It runs in the background: you can leave this page.",
    )
}

pub async fn resume(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
) -> AppResult<Response> {
    user.require_global_admin(&state, LIST).await?;
    let r = batch::start(&state.core, &user.ctx, id).await;
    done(
        &state,
        &batch_path(id),
        r,
        "Import resumed from where it stopped.",
    )
}

pub async fn stop(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
) -> AppResult<Response> {
    user.require_global_admin(&state, LIST).await?;
    let r = batch::request_stop(&state.core, &user.ctx, id).await;
    done(
        &state,
        &batch_path(id),
        r,
        "The import will stop within a minute. The documents already created stay, and it can be resumed.",
    )
}

pub async fn cancel(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
) -> AppResult<Response> {
    user.require_global_admin(&state, LIST).await?;
    let r = batch::cancel(&state.core, &user.ctx, id).await;
    done(
        &state,
        &batch_path(id),
        r,
        "Import cancelled, and its files deleted. Documents already created stay.",
    )
}
