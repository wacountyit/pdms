// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 PDMS contributors
//! The check's results, as text for the command line and as a CSV of the
//! problems to send back to whoever filled in the sheet.

use std::fmt::Write as _;

use super::check::CheckResult;
use super::forecast::Forecast;
use super::problem::Problem;
use crate::error::{CoreError, CoreResult};

fn plural(n: usize, word: &str) -> String {
    if n == 1 {
        format!("1 {word}")
    } else {
        format!("{n} {word}s")
    }
}

/// Where a problem is, in words: "Row 12, owner", or "The file".
pub fn place(p: &Problem) -> String {
    let at = match p.row {
        0 => "The file".to_owned(),
        n => format!("Row {n}"),
    };
    match &p.column {
        Some(c) => format!("{at}, {c}"),
        None => at,
    }
}

/// The problems, then the summary and the forecast.
pub fn summary_text(result: &CheckResult, forecast: Option<&Forecast>) -> String {
    let mut out = String::new();
    for p in &result.problems {
        let _ = writeln!(out, "{}: {}: {}", p.severity.label(), place(p), p.message);
    }
    if !result.problems.is_empty() {
        out.push('\n');
    }
    let warnings = result.problems.iter().filter(|p| !p.stops_import()).count();
    let _ = writeln!(out, "Rows: {}", result.rows);
    let _ = writeln!(out, "Ready to import: {}", result.ready());
    let _ = writeln!(
        out,
        "Imported before (will be skipped): {}",
        result.imported_before()
    );
    let _ = writeln!(out, "Rows with problems: {}", result.rows_with_problems());
    if result
        .problems
        .iter()
        .any(|p| p.stops_import() && p.row <= 1)
    {
        let _ = writeln!(out, "Problems with the file as a whole: see above");
    }
    let _ = writeln!(out, "Warnings: {warnings}");
    let with_files = result.planned.iter().filter(|p| p.file.is_some()).count();
    let _ = writeln!(out, "Documents with a file: {with_files}");
    if let Some(f) = forecast {
        let _ = writeln!(out, "\nOnce imported, the next scheduler run would:");
        let _ = writeln!(
            out,
            "- mark {} Overdue, {} Expired and {} Renewal Due;",
            f.overdue, f.expired, f.renewal_due
        );
        let _ = writeln!(
            out,
            "- send {} at the next send hour, by the documents' owner:",
            plural(f.reminders, "reminder")
        );
        for (owner, n) in &f.reminders_by_owner {
            let _ = writeln!(out, "    {owner}: {n}");
        }
    }
    if result.has_problems() {
        let _ = writeln!(
            out,
            "\nNothing can be imported until every problem is fixed."
        );
    } else {
        let _ = writeln!(out, "\nNo problems: this CSV can be imported.");
    }
    out
}

/// The problems as CSV: row, column, severity, message.
pub fn problems_csv(problems: &[Problem]) -> CoreResult<Vec<u8>> {
    let mut w = ::csv::Writer::from_writer(Vec::new());
    w.write_record(["row", "column", "severity", "message"])
        .map_err(CoreError::internal)?;
    for p in problems {
        let row = p.row.to_string();
        w.write_record([
            row.as_str(),
            p.column.as_deref().unwrap_or(""),
            p.severity.label(),
            p.message.as_str(),
        ])
        .map_err(CoreError::internal)?;
    }
    w.into_inner().map_err(CoreError::internal)
}
