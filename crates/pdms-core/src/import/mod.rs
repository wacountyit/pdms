// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 PDMS contributors
//! Bulk import of existing documents from a CSV and their files (BI spec,
//! D-125).
//!
//! - [`reader`] reads the CSV into raw rows.
//! - [`check`] turns them into planned documents, or problems by row and
//!   column, without writing anything.
//! - [`forecast`] says what the planned documents would set off: statuses and
//!   reminders.
//! - [`run`] creates them, one at a time, safe to run again.
//! - [`batch`] is the Import page's imports: a CSV and files kept in
//!   [`staging`] until the worker has imported them.
//! - [`template`] and [`report`] are the files people download or read.

pub mod batch;
pub mod check;
pub mod forecast;
pub mod lookup;
pub mod problem;
pub mod reader;
pub mod report;
pub mod run;
pub mod staging;
pub mod template;
pub mod values;

pub use check::{CheckResult, Defaults, FileSource, PlannedFile, PlannedRow, check};
pub use forecast::{Forecast, forecast};
pub use problem::{Problem, Severity};
pub use reader::{RawRow, read};
pub use run::{ImportResult, RunOptions, RunOutcome, import_csv};
