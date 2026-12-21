// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 PDMS contributors
//! Reading the import CSV into raw rows (spec §2).

use std::collections::BTreeMap;

use super::problem::Problem;

/// Largest CSV accepted, to keep a check fast (spec §2).
pub const MAX_CSV_BYTES: usize = 10 * 1024 * 1024;
/// Most rows in one CSV (spec §2). A larger set goes in several CSVs.
pub const MAX_ROWS: usize = 5_000;

/// The columns an import understands, besides `field:<key>`.
pub const COLUMNS: [&str; 16] = [
    "type",
    "department",
    "owner",
    "title",
    "file",
    "reference",
    "description",
    "status",
    "visibility",
    "tags",
    "execution_date",
    "effective_date",
    "last_review_date",
    "next_review_date",
    "renewal_date",
    "expiration_date",
];
/// Also understood; kept apart so `COLUMNS` stays the template's order.
pub const REVIEW_INTERVAL: &str = "review_interval_months";
/// Prefix of a custom field's column.
pub const FIELD_PREFIX: &str = "field:";

/// One row of the CSV: its spreadsheet row number (the header is row 1) and
/// its non-empty cells by lower-cased column name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawRow {
    pub row: usize,
    pub cells: BTreeMap<String, String>,
}

impl RawRow {
    /// The trimmed cell, if it has anything in it.
    pub fn get(&self, column: &str) -> Option<&str> {
        self.cells
            .get(column)
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
    }
}

fn known(column: &str) -> bool {
    COLUMNS.contains(&column)
        || column == REVIEW_INTERVAL
        || column
            .strip_prefix(FIELD_PREFIX)
            .is_some_and(|k| !k.trim().is_empty())
}

/// Read the CSV with the standard limits.
pub fn read(bytes: &[u8]) -> Result<Vec<RawRow>, Vec<Problem>> {
    read_with_limits(bytes, MAX_CSV_BYTES, MAX_ROWS)
}

/// Read the CSV: UTF-8 (a leading byte-order mark is fine), comma-separated,
/// with a header row. Fully blank rows, and rows whose first cell starts with
/// `#` (the template's description line), are skipped.
pub fn read_with_limits(
    bytes: &[u8],
    max_bytes: usize,
    max_rows: usize,
) -> Result<Vec<RawRow>, Vec<Problem>> {
    if bytes.len() > max_bytes {
        return Err(vec![Problem::file(format!(
            "The CSV is larger than {} MB. Split it into several files.",
            max_bytes / (1024 * 1024)
        ))]);
    }
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    if std::str::from_utf8(bytes).is_err() {
        return Err(vec![Problem::file(
            "The CSV isn't UTF-8 text. In Excel, save it as “CSV UTF-8 (Comma delimited)”.",
        )]);
    }
    let mut reader = ::csv::ReaderBuilder::new()
        .has_headers(true)
        .flexible(true)
        .from_reader(bytes);
    let headers: Vec<String> = match reader.headers() {
        Ok(h) => h.iter().map(|c| c.trim().to_lowercase()).collect(),
        Err(e) => return Err(vec![Problem::file(format!("The CSV can't be read: {e}"))]),
    };
    if headers.iter().all(String::is_empty) {
        return Err(vec![Problem::file(
            "The CSV is empty. Its first row must name the columns.",
        )]);
    }

    let mut problems = Vec::new();
    let mut seen = BTreeMap::new();
    for (i, h) in headers.iter().enumerate() {
        if h.is_empty() {
            continue;
        }
        if !known(h) {
            problems.push(Problem::new(
                1,
                Some(h),
                format!("“{h}” isn't a column an import understands. Check the spelling against the template."),
            ));
        }
        if let Some(first) = seen.insert(h.as_str(), i)
            && first != i
        {
            problems.push(Problem::new(
                1,
                Some(h),
                format!("The column “{h}” appears twice."),
            ));
        }
    }
    if !seen.contains_key("title") {
        problems.push(Problem::new(
            1,
            Some("title"),
            "There's no “title” column. Every document needs a title.",
        ));
    }
    if !problems.is_empty() {
        return Err(problems);
    }

    // Row numbers as a spreadsheet shows them: one per record, even when a
    // quoted cell spans lines, plus any empty lines (which the reader skips).
    let newlines = |r: &::csv::StringRecord| -> u64 {
        r.iter()
            .map(|c| c.bytes().filter(|b| *b == b'\n').count() as u64)
            .sum()
    };
    let mut prev_row = 1;
    let mut prev_end_line = 1 + reader.headers().map(newlines).unwrap_or(0);
    let mut rows = Vec::new();
    for record in reader.records() {
        let record = match record {
            Ok(r) => r,
            Err(e) => {
                prev_row += 1;
                problems.push(Problem::new(
                    prev_row,
                    None,
                    format!("This row can't be read: {e}"),
                ));
                continue;
            }
        };
        let start = record
            .position()
            .map_or(prev_end_line + 1, ::csv::Position::line);
        let skipped = start.saturating_sub(prev_end_line + 1);
        let row = prev_row + 1 + usize::try_from(skipped).unwrap_or(0);
        prev_row = row;
        prev_end_line = start + newlines(&record);
        if record.iter().all(|c| c.trim().is_empty()) {
            continue;
        }
        if record
            .iter()
            .next()
            .is_some_and(|c| c.trim_start().starts_with('#'))
        {
            continue;
        }
        if rows.len() >= max_rows {
            return Err(vec![Problem::file(format!(
                "The CSV has more than {max_rows} rows. Split it into several files."
            ))]);
        }
        if record.len() > headers.len() {
            problems.push(Problem::new(
                row,
                None,
                format!(
                    "This row has {} cells, but there are only {} columns. Check for a stray comma.",
                    record.len(),
                    headers.len()
                ),
            ));
            continue;
        }
        let mut cells = BTreeMap::new();
        for (h, c) in headers.iter().zip(record.iter()) {
            if c.trim().is_empty() {
                continue;
            }
            if h.is_empty() {
                problems.push(Problem::new(
                    row,
                    None,
                    "A cell has a value but its column has no name in the first row.",
                ));
                continue;
            }
            cells.insert(h.clone(), c.to_owned());
        }
        rows.push(RawRow { row, cells });
    }
    if problems.is_empty() {
        Ok(rows)
    } else {
        Err(problems)
    }
}
