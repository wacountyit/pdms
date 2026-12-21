// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 PDMS contributors
//! Checking an import: every row becomes a planned document, or problems by
//! row and column (spec §3.2). Nothing is written.

use std::collections::{BTreeMap, HashMap};
use std::path::{Component, Path, PathBuf};

use chrono::NaiveDate;
use pdms_authz::Visibility;
use pdms_storage::sniff;
use pdms_storage::spool::HEAD_BYTES;
use tokio::io::AsyncReadExt;
use uuid::Uuid;

use super::lookup::Lookups;
use super::problem::Problem;
use super::reader::{FIELD_PREFIX, REVIEW_INTERVAL, RawRow};
use super::values;
use crate::Core;
use crate::documents::fields::{self, FieldType};
use crate::documents::{self, DocumentStatus, MetadataInput};
use crate::error::{CoreError, CoreResult};

/// Values for every row, given once (on the command line or the New import
/// form). A value in the row wins.
#[derive(Clone, Debug, Default)]
pub struct Defaults {
    pub doc_type: Option<String>,
    pub department: Option<String>,
    pub owner: Option<String>,
}

/// Where the files named in the `file` column are.
#[derive(Clone, Debug)]
pub enum FileSource {
    /// No files were given: a row that names one is a problem.
    None,
    /// A folder on the server; `file` is a path relative to it.
    Folder(PathBuf),
    /// Files added to an import on the Import page, by [`staged_key`] of
    /// their name. A row's `file` is matched by its last part only.
    Staged(HashMap<String, PlannedFile>),
}

/// How a file added on the Import page is matched to the CSV: the last part
/// of the path (so `Leases/2019/a.pdf` matches `a.pdf`), ignoring case,
/// because Windows names do.
pub fn staged_key(path: &str) -> String {
    path.trim()
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .trim()
        .to_lowercase()
}

/// Where a row's file is looked for, once the source is ready.
enum Files<'a> {
    None,
    Folder(PathBuf),
    Staged(&'a HashMap<String, PlannedFile>),
}

/// A file a planned row will store, checked as an upload would be.
#[derive(Clone, Debug)]
pub struct PlannedFile {
    pub path: PathBuf,
    /// The name it will have in PDMS (the last part of the path).
    pub name: String,
    pub size: u64,
    pub media_type: &'static str,
}

/// A row that passed every check: what `documents::create` will be given.
#[derive(Clone, Debug)]
pub struct PlannedRow {
    pub row: usize,
    /// Recognizes the row if the import is run again (spec §3.5): the
    /// reference, or `file:` and the file's path. `None` if it has neither.
    pub import_key: Option<String>,
    pub reference: Option<String>,
    pub metadata: MetadataInput,
    pub type_name: String,
    pub owner_id: Uuid,
    pub owner_name: String,
    pub status: DocumentStatus,
    /// Archive it straight after it is created (spec §3.6).
    pub archive: bool,
    pub visibility: Visibility,
    pub tags: Vec<String>,
    pub file: Option<PlannedFile>,
    /// As it will be stored: computed from the review cycle when empty.
    pub next_review_date: Option<NaiveDate>,
    /// A live document already came from this row (spec §3.5): the import
    /// skips it.
    pub imported_before: bool,
}

#[derive(Clone, Debug, Default)]
pub struct CheckResult {
    /// Rows read (not counting blank or `#` rows).
    pub rows: usize,
    pub planned: Vec<PlannedRow>,
    /// Problems and warnings, in row order.
    pub problems: Vec<Problem>,
}

impl CheckResult {
    /// Whether anything stops the import.
    pub fn has_problems(&self) -> bool {
        self.problems.iter().any(Problem::stops_import)
    }

    fn problem_rows(&self) -> std::collections::BTreeSet<usize> {
        self.problems
            .iter()
            .filter(|p| p.stops_import() && p.row > 1)
            .map(|p| p.row)
            .collect()
    }

    /// Rows with at least one problem.
    pub fn rows_with_problems(&self) -> usize {
        self.problem_rows().len()
    }

    /// New rows that passed every check of their own.
    pub fn ready(&self) -> usize {
        let bad = self.problem_rows();
        self.planned
            .iter()
            .filter(|p| !bad.contains(&p.row) && !p.imported_before)
            .count()
    }

    /// Rows a live document already came from; an import skips them.
    pub fn imported_before(&self) -> usize {
        self.planned.iter().filter(|p| p.imported_before).count()
    }
}

const DATE_COLUMNS: [&str; 6] = [
    "execution_date",
    "effective_date",
    "last_review_date",
    "next_review_date",
    "renewal_date",
    "expiration_date",
];

/// Check every row. Problems are collected for all rows, so one pass lists
/// everything to fix.
pub async fn check(
    core: &Core,
    rows: &[RawRow],
    defaults: &Defaults,
    files: &FileSource,
) -> CoreResult<CheckResult> {
    let lookups = Lookups::load(core).await?;
    let mut result = CheckResult {
        rows: rows.len(),
        ..Default::default()
    };

    // Defaults are checked once, not on every row.
    for (column, value, ok) in [
        (
            "type",
            &defaults.doc_type,
            defaults
                .doc_type
                .as_deref()
                .map(|v| lookups.doc_type(v).map(|_| ())),
        ),
        (
            "department",
            &defaults.department,
            defaults
                .department
                .as_deref()
                .map(|v| lookups.department(v).map(|_| ())),
        ),
        (
            "owner",
            &defaults.owner,
            defaults
                .owner
                .as_deref()
                .map(|v| lookups.person(v).map(|_| ())),
        ),
    ] {
        if let (Some(_), Some(Err(e))) = (value, ok) {
            result
                .problems
                .push(Problem::new(0, Some(column), format!("Default: {e}")));
        }
    }
    if result.has_problems() {
        return Ok(result);
    }

    let files = match files {
        FileSource::Folder(dir) => match tokio::fs::canonicalize(dir).await {
            Ok(r) if r.is_dir() => Files::Folder(r),
            _ => {
                result.problems.push(Problem::file(format!(
                    "The files folder {} doesn't exist or isn't a folder.",
                    dir.display()
                )));
                return Ok(result);
            }
        },
        FileSource::Staged(map) => {
            result.problems.extend(name_clashes(rows));
            Files::Staged(map)
        }
        FileSource::None => Files::None,
    };

    for raw in rows {
        match check_row(core, &lookups, raw, defaults, &files).await? {
            Ok(planned) => result.planned.push(planned),
            Err(problems) => result.problems.extend(problems),
        }
    }
    duplicates(rows, &mut result);
    mark_imported_before(core, &mut result.planned).await?;
    result.problems.sort_by_key(|p| p.row);
    Ok(result)
}

/// On the Import page files are matched by name only, so two rows naming
/// different paths with the same name can't both be right.
fn name_clashes(rows: &[RawRow]) -> Vec<Problem> {
    let mut by_name: BTreeMap<String, Vec<(usize, String)>> = BTreeMap::new();
    for raw in rows {
        if let Some(f) = raw.get("file") {
            by_name
                .entry(staged_key(f))
                .or_default()
                .push((raw.row, rel_key(f)));
        }
    }
    let mut out = Vec::new();
    for (name, uses) in by_name {
        let first = &uses[0].1;
        if uses.iter().any(|(_, p)| p != first) {
            for (row, _) in &uses {
                out.push(Problem::new(
                    *row,
                    Some("file"),
                    format!(
                        "Rows {} name different files called “{name}”. Files added here are matched by name, so rename one.",
                        list(&uses.iter().map(|(r, _)| *r).collect::<Vec<_>>())
                    ),
                ));
            }
        }
    }
    out
}

/// Which rows a live document already came from (spec §3.5).
async fn mark_imported_before(core: &Core, planned: &mut [PlannedRow]) -> CoreResult<()> {
    let keys: Vec<String> = planned
        .iter()
        .filter_map(|p| p.import_key.clone())
        .collect();
    if keys.is_empty() {
        return Ok(());
    }
    let found: std::collections::HashSet<String> = sqlx::query_scalar!(
        r#"SELECT import_ref AS "k!" FROM documents
            WHERE import_ref = ANY($1) AND deleted_at IS NULL"#,
        &keys
    )
    .fetch_all(&core.db)
    .await?
    .into_iter()
    .collect();
    for p in planned {
        p.imported_before = p.import_key.as_ref().is_some_and(|k| found.contains(k));
    }
    Ok(())
}

/// Repeated references are problems, found on every row (even one with
/// other problems); a file on two rows, and rows that can't be recognized
/// again, are warnings.
fn duplicates(rows: &[RawRow], result: &mut CheckResult) {
    let mut by_reference: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for raw in rows {
        if let Some(r) = raw.get("reference") {
            by_reference.entry(r).or_default().push(raw.row);
        }
    }
    let mut by_file: BTreeMap<&Path, Vec<usize>> = BTreeMap::new();
    for p in &result.planned {
        if let Some(f) = &p.file {
            by_file.entry(f.path.as_path()).or_default().push(p.row);
        }
    }
    let mut found = Vec::new();
    for (reference, rows) in by_reference.iter().filter(|(_, r)| r.len() > 1) {
        for row in rows {
            found.push(Problem::new(
                *row,
                Some("reference"),
                format!(
                    "The reference “{reference}” is on more than one row ({}). Each document needs its own.",
                    list(rows)
                ),
            ));
        }
    }
    for rows in by_file.values().filter(|r| r.len() > 1) {
        for row in rows {
            found.push(Problem::warning(
                *row,
                Some("file"),
                format!(
                    "The same file is on rows {}. Each becomes its own document.",
                    list(rows)
                ),
            ));
        }
    }
    for p in result.planned.iter().filter(|p| p.import_key.is_none()) {
        found.push(Problem::warning(
            p.row,
            None,
            "This row has no reference and no file, so it can't be recognized if the import is run again, and would be created twice.",
        ));
    }
    result.problems.extend(found);
}

fn list(rows: &[usize]) -> String {
    rows.iter()
        .map(usize::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

async fn check_row(
    core: &Core,
    lookups: &Lookups,
    raw: &RawRow,
    defaults: &Defaults,
    files: &Files<'_>,
) -> CoreResult<Result<PlannedRow, Vec<Problem>>> {
    let row = raw.row;
    let mut problems = Vec::new();
    let mut problem = |column: Option<&str>, message: String| {
        problems.push(Problem::new(row, column, message));
    };

    let given = |column: &str, default: &Option<String>| -> Option<String> {
        raw.get(column)
            .map(str::to_owned)
            .or_else(|| default.clone())
    };

    let doc_type = match given("type", &defaults.doc_type) {
        None => {
            problem(Some("type"), "Give a document type.".into());
            None
        }
        Some(v) => match lookups.doc_type(&v) {
            Ok(t) => Some(t),
            Err(e) => {
                problem(Some("type"), e);
                None
            }
        },
    };
    let department = match given("department", &defaults.department) {
        None => {
            problem(Some("department"), "Give a department.".into());
            None
        }
        Some(v) => match lookups.department(&v) {
            Ok(d) => Some(d),
            Err(e) => {
                problem(Some("department"), e);
                None
            }
        },
    };
    let owner = match given("owner", &defaults.owner) {
        None => {
            problem(Some("owner"), "Give an owner.".into());
            None
        }
        Some(v) => match lookups.person(&v) {
            Ok(p) => Some(p),
            Err(e) => {
                problem(Some("owner"), e);
                None
            }
        },
    };
    let title = raw.get("title").unwrap_or_default().to_owned();
    if title.is_empty() {
        problem(Some("title"), "Give a title.".into());
    }

    let (status, archive) = match raw.get("status").map(values::parse_status) {
        None => (DocumentStatus::Active, false),
        Some(Ok(s)) => s,
        Some(Err(e)) => {
            problem(Some("status"), e);
            (DocumentStatus::Active, false)
        }
    };
    let visibility = match raw.get("visibility").map(values::parse_visibility) {
        None => Visibility::Department,
        Some(Ok(v)) => v,
        Some(Err(e)) => {
            problem(Some("visibility"), e);
            Visibility::Department
        }
    };

    let mut dates: HashMap<&str, NaiveDate> = HashMap::new();
    for column in DATE_COLUMNS {
        if let Some(v) = raw.get(column) {
            match values::parse_date(v) {
                Ok(d) => {
                    dates.insert(column, d);
                }
                Err(e) => problem(Some(column), e),
            }
        }
    }
    let review_interval_months = match raw.get(REVIEW_INTERVAL).map(values::parse_months) {
        None => None,
        Some(Ok(m)) => Some(m),
        Some(Err(e)) => {
            problem(Some(REVIEW_INTERVAL), e);
            None
        }
    };

    let mut tags = Vec::new();
    for t in raw.get("tags").map(values::split_list).unwrap_or_default() {
        match lookups.tag(&t) {
            Ok(name) => tags.push(name),
            Err(e) => problem(Some("tags"), e),
        }
    }

    let mut custom: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (column, value) in &raw.cells {
        let Some(key) = column.strip_prefix(FIELD_PREFIX) else {
            continue;
        };
        let value = value.trim();
        if value.is_empty() {
            continue;
        }
        let Some(def) = lookups.field(key) else {
            problem(
                Some(column),
                format!("There's no custom field with the key “{}”.", key.trim()),
            );
            continue;
        };
        if let Some(t) = doc_type
            && !def.applies_to(t.id)
        {
            problem(
                Some(column),
                format!("“{}” isn't a field of {} documents.", def.label, t.name),
            );
            continue;
        }
        match field_input(lookups, def, value) {
            Ok(input) => match fields::parse_value(def, &input) {
                Ok(_) => {
                    custom.insert(def.key.clone(), input);
                }
                Err(e) => problem(Some(column), format!("{} {e}", def.label)),
            },
            Err(e) => problem(Some(column), e),
        }
    }

    let reference = raw.get("reference").map(str::to_owned);
    if reference.as_ref().is_some_and(|r| r.chars().count() > 500) {
        problem(
            Some("reference"),
            "The reference is longer than 500 characters.".into(),
        );
    }
    let file = match raw.get("file") {
        None => None,
        Some(rel) => match files {
            Files::None => {
                problem(
                    Some("file"),
                    "This row names a file, but no files folder was given.".into(),
                );
                None
            }
            Files::Folder(root) => match resolve_file(core, root, rel).await {
                Ok(f) => Some((rel_key(rel), f)),
                Err(e) => {
                    problem(Some("file"), e);
                    None
                }
            },
            Files::Staged(map) => match map.get(&staged_key(rel)) {
                Some(f) => Some((rel_key(rel), f.clone())),
                None => {
                    problem(
                        Some("file"),
                        format!(
                            "The file “{}” hasn't been added to this import.",
                            rel.trim()
                        ),
                    );
                    None
                }
            },
        },
    };

    // Stop here if anything is missing: the full validation needs them all.
    let (Some(doc_type), Some(department), Some(owner)) = (doc_type, department, owner) else {
        return Ok(Err(problems));
    };
    if !problems.is_empty() {
        return Ok(Err(problems));
    }

    let metadata = MetadataInput {
        title,
        description: raw.get("description").unwrap_or_default().to_owned(),
        document_type_id: doc_type.id,
        department_id: department.id,
        execution_date: dates.get("execution_date").copied(),
        effective_date: dates.get("effective_date").copied(),
        last_review_date: dates.get("last_review_date").copied(),
        next_review_date: dates.get("next_review_date").copied(),
        renewal_date: dates.get("renewal_date").copied(),
        expiration_date: dates.get("expiration_date").copied(),
        review_interval_months,
        custom,
    };
    // Everything `documents::create` checks, with its own messages.
    let next_review_date = match documents::validate_new(core, &metadata, owner.id).await {
        Ok(d) => d,
        Err(CoreError::Validation(m)) => {
            return Ok(Err(vec![Problem::new(row, None, capitalize(&m))]));
        }
        Err(e) => return Err(e),
    };

    let import_key = reference
        .clone()
        .or_else(|| file.as_ref().map(|(key, _)| format!("file:{key}")));
    Ok(Ok(PlannedRow {
        row,
        import_key,
        reference,
        metadata,
        type_name: doc_type.name.clone(),
        owner_id: owner.id,
        owner_name: owner.name.clone(),
        status,
        archive,
        visibility,
        tags,
        file: file.map(|(_, f)| f),
        next_review_date,
        imported_before: false,
    }))
}

/// A size limit in words: MB when it is at least one.
fn size_text(bytes: u64) -> String {
    const MB: u64 = 1024 * 1024;
    if bytes >= MB {
        format!("{} MB", bytes / MB)
    } else {
        format!("{bytes} bytes")
    }
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

/// What the document form would send for this field, from a cell.
fn field_input(
    lookups: &Lookups,
    def: &fields::FieldDef,
    value: &str,
) -> Result<Vec<String>, String> {
    let option = |v: &str| -> Result<String, String> {
        def.options
            .iter()
            .find(|o| o.value == v.trim() || o.label.trim().eq_ignore_ascii_case(v.trim()))
            .map(|o| o.value.clone())
            .ok_or_else(|| {
                format!(
                    "“{}” isn't one of the choices for {}: {}.",
                    v.trim(),
                    def.label,
                    def.options
                        .iter()
                        .map(|o| o.label.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            })
    };
    Ok(match def.field_type {
        FieldType::SingleSelect => vec![option(value)?],
        FieldType::MultiSelect => values::split_list(value)
            .iter()
            .map(|v| option(v))
            .collect::<Result<_, _>>()?,
        FieldType::Boolean => vec![values::parse_yes_no(value)?.to_string()],
        FieldType::Date => vec![values::parse_date(value)?.format("%Y-%m-%d").to_string()],
        FieldType::User => vec![lookups.person(value)?.id.to_string()],
        FieldType::Department => vec![lookups.department(value)?.id.to_string()],
        FieldType::Text | FieldType::LongText | FieldType::Number | FieldType::Url => {
            vec![value.to_owned()]
        }
    })
}

/// The path as written in the CSV, with `/` separators: part of the import
/// key, so the same row is recognized from Windows or Linux.
fn rel_key(rel: &str) -> String {
    rel.trim().replace('\\', "/")
}

/// Find a file inside the files folder and check it as an upload would be:
/// not empty, within the size limit, and of a type PDMS accepts.
async fn resolve_file(core: &Core, root: &Path, given: &str) -> Result<PlannedFile, String> {
    let key = rel_key(given);
    let path = Path::new(&key);
    // Messages show the path as written in the CSV.
    let rel = given.trim();
    let outside = || {
        format!("“{rel}” must be a path inside the files folder, without “..” or a drive letter.")
    };
    if key.contains(':')
        || path
            .components()
            .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
    {
        return Err(outside());
    }
    let full = match tokio::fs::canonicalize(root.join(path)).await {
        Ok(p) => p,
        Err(_) => return Err(format!("The file “{rel}” isn't in the files folder.")),
    };
    // Also stops a link that leads out of the folder.
    if !full.starts_with(root) {
        return Err(outside());
    }
    let meta = tokio::fs::metadata(&full)
        .await
        .map_err(|e| format!("The file “{rel}” can't be read: {e}"))?;
    if !meta.is_file() {
        return Err(format!("“{rel}” isn't a file."));
    }
    let limit = core.config().storage.max_upload_bytes;
    if meta.len() == 0 {
        return Err(format!("The file “{rel}” is empty."));
    }
    if meta.len() > limit {
        return Err(format!(
            "The file “{rel}” is larger than the upload limit ({}).",
            size_text(limit)
        ));
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| key.clone());
    let mut head = Vec::with_capacity(HEAD_BYTES);
    let read = async {
        let f = tokio::fs::File::open(&full).await?;
        f.take(HEAD_BYTES as u64).read_to_end(&mut head).await
    };
    read.await
        .map_err(|e| format!("The file “{rel}” can't be read: {e}"))?;
    let detected = sniff::detect(&head, &name).map_err(|e| format!("“{rel}”: {e}"))?;
    Ok(PlannedFile {
        path: full,
        name,
        size: meta.len(),
        media_type: detected.media_type,
    })
}
