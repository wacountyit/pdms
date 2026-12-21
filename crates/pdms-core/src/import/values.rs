// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 PDMS contributors
//! Parsing the text of one cell. Pure functions; a value is never guessed.

use chrono::NaiveDate;
use pdms_authz::Visibility;

use crate::documents::DocumentStatus;

/// `YYYY-MM-DD`, or `M/D/YYYY` as Excel writes dates in the US. The year
/// must have four digits, so `1/2/26` is refused rather than guessed.
pub fn parse_date(s: &str) -> Result<NaiveDate, String> {
    let s = s.trim();
    let bad = || format!("“{s}” isn't a date. Use YYYY-MM-DD (or M/D/YYYY).");
    if let Ok(d) = NaiveDate::parse_from_str(s, "%Y-%m-%d") {
        if s.len() == 10 {
            return Ok(d);
        }
        return Err(bad());
    }
    let parts: Vec<&str> = s.split('/').collect();
    if let [m, d, y] = parts[..]
        && y.len() == 4
        && (1..=2).contains(&m.len())
        && (1..=2).contains(&d.len())
        && [m, d, y]
            .iter()
            .all(|p| p.bytes().all(|b| b.is_ascii_digit()))
        && let (Ok(m), Ok(d), Ok(y)) = (m.parse(), d.parse(), y.parse())
        && let Some(date) = NaiveDate::from_ymd_opt(y, m, d)
    {
        return Ok(date);
    }
    Err(bad())
}

/// The statuses an import may set (spec §3.6). Returns the status to create
/// with, and whether to archive it straight after.
pub fn parse_status(s: &str) -> Result<(DocumentStatus, bool), String> {
    match s.trim().to_ascii_lowercase().as_str() {
        "draft" => Ok((DocumentStatus::Draft, false)),
        "active" => Ok((DocumentStatus::Active, false)),
        "archived" => Ok((DocumentStatus::Active, true)),
        _ => Err(format!(
            "“{}” isn't a status an import can set. Use Draft, Active or Archived.",
            s.trim()
        )),
    }
}

pub fn parse_visibility(s: &str) -> Result<Visibility, String> {
    match s
        .trim()
        .to_ascii_lowercase()
        .replace(['_', ' '], "-")
        .as_str()
    {
        "department" => Ok(Visibility::Department),
        "county-wide" | "countywide" => Ok(Visibility::CountyWide),
        "restricted" => Ok(Visibility::Restricted),
        _ => Err(format!(
            "“{}” isn't a visibility. Use department, county-wide or restricted.",
            s.trim()
        )),
    }
}

/// Values separated by `;`, trimmed, without empty ones.
pub fn split_list(s: &str) -> Vec<String> {
    s.split(';')
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
        .collect()
}

pub fn parse_yes_no(s: &str) -> Result<bool, String> {
    match s.trim().to_ascii_lowercase().as_str() {
        "yes" | "y" | "true" => Ok(true),
        "no" | "n" | "false" => Ok(false),
        _ => Err(format!("“{}” isn't yes or no.", s.trim())),
    }
}

/// A positive whole number of months, as on the document form.
pub fn parse_months(s: &str) -> Result<i32, String> {
    match s.trim().parse::<i32>() {
        Ok(m) if m > 0 => Ok(m),
        _ => Err(format!("“{}” isn't a number of months.", s.trim())),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn d(s: &str) -> NaiveDate {
        NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
    }

    #[test]
    fn dates_in_both_forms_and_nothing_else() {
        assert_eq!(parse_date("2019-07-01").unwrap(), d("2019-07-01"));
        assert_eq!(parse_date(" 7/1/2019 ").unwrap(), d("2019-07-01"));
        assert_eq!(parse_date("12/31/2020").unwrap(), d("2020-12-31"));
        for bad in [
            "1/2/26",
            "2019-7-1",
            "31/12/2020",
            "2/30/2020",
            "July 1, 2019",
            "",
            "2019/07/01",
            "+1/2/2020",
        ] {
            assert!(parse_date(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn statuses_an_import_may_set() {
        assert_eq!(
            parse_status("draft").unwrap(),
            (DocumentStatus::Draft, false)
        );
        assert_eq!(
            parse_status("Active").unwrap(),
            (DocumentStatus::Active, false)
        );
        assert_eq!(
            parse_status("ARCHIVED").unwrap(),
            (DocumentStatus::Active, true)
        );
        for bad in ["expired", "overdue", "superseded", "in_review", ""] {
            assert!(parse_status(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn visibilities() {
        assert_eq!(
            parse_visibility("Department").unwrap(),
            Visibility::Department
        );
        for s in ["county-wide", "County wide", "county_wide", "countywide"] {
            assert_eq!(parse_visibility(s).unwrap(), Visibility::CountyWide, "{s}");
        }
        assert_eq!(
            parse_visibility("restricted").unwrap(),
            Visibility::Restricted
        );
        assert!(parse_visibility("public").is_err());
    }

    #[test]
    fn lists_yes_no_and_months() {
        assert_eq!(split_list(" a ; ;b;"), vec!["a", "b"]);
        assert!(parse_yes_no("Yes").unwrap());
        assert!(!parse_yes_no("no").unwrap());
        assert!(parse_yes_no("maybe").is_err());
        assert_eq!(parse_months("12").unwrap(), 12);
        assert!(parse_months("0").is_err());
        assert!(parse_months("1.5").is_err());
    }
}
