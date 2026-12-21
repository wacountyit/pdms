// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 PDMS contributors
//! Problems found in an import, by row and column.

use serde::Serialize;

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    /// Stops the import: nothing is created while any row has one.
    Problem,
    /// Worth knowing, but doesn't stop the import.
    Warning,
}

impl Severity {
    pub fn label(self) -> &'static str {
        match self {
            Severity::Problem => "Problem",
            Severity::Warning => "Warning",
        }
    }
}

/// One finding. `row` is the spreadsheet's row number (the header is row 1);
/// 0 means the file as a whole, or a default given for every row.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Problem {
    pub row: usize,
    pub column: Option<String>,
    pub message: String,
    pub severity: Severity,
}

impl Problem {
    pub fn new(row: usize, column: Option<&str>, message: impl Into<String>) -> Self {
        Problem {
            row,
            column: column.map(str::to_owned),
            message: message.into(),
            severity: Severity::Problem,
        }
    }

    pub fn warning(row: usize, column: Option<&str>, message: impl Into<String>) -> Self {
        Problem {
            severity: Severity::Warning,
            ..Problem::new(row, column, message)
        }
    }

    /// About the whole file, not one row.
    pub fn file(message: impl Into<String>) -> Self {
        Problem::new(0, None, message)
    }

    pub fn stops_import(&self) -> bool {
        self.severity == Severity::Problem
    }
}
