// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 PDMS contributors
//! The CSV template for a document type: the header row, then a line that
//! describes each column. That line starts with `#`, so an import skips it
//! if it is left in.

use super::reader::{COLUMNS, FIELD_PREFIX, REVIEW_INTERVAL};
use crate::documents::fields::{FieldDef, FieldType};
use crate::documents::types::DocumentType;
use crate::error::{CoreError, CoreResult};

fn describe(column: &str, t: &DocumentType) -> String {
    match column {
        "type" => format!("Required: the document type ({} or {})", t.key, t.name),
        "department" => "Required: department code or name".into(),
        "owner" => "Required: the owner's email address or username".into(),
        "title" => "Required: the title".into(),
        "file" => "The file's path inside the files folder (empty for none)".into(),
        "reference" => "Its number or name in the earlier system".into(),
        "description" => "Description".into(),
        "status" => "Draft, Active (the default) or Archived".into(),
        "visibility" => "department (the default), county-wide or restricted".into(),
        "tags" => "Existing tag names, separated by ;".into(),
        REVIEW_INTERVAL => match t.review_interval_months {
            Some(m) => format!("Months between reviews (default {m})"),
            None => "Months between reviews".into(),
        },
        _ => "Date: YYYY-MM-DD or M/D/YYYY".into(),
    }
}

fn describe_field(f: &FieldDef) -> String {
    let required = if f.required { "Required: " } else { "" };
    let what = match f.field_type {
        FieldType::SingleSelect => format!(
            "one of {}",
            f.options
                .iter()
                .map(|o| o.label.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ),
        FieldType::MultiSelect => format!(
            "any of {}, separated by ;",
            f.options
                .iter()
                .map(|o| o.label.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ),
        FieldType::Boolean => "yes or no".into(),
        FieldType::Date => "date: YYYY-MM-DD or M/D/YYYY".into(),
        FieldType::User => "email address or username".into(),
        FieldType::Department => "department code or name".into(),
        FieldType::Number => "number".into(),
        FieldType::Url => "web address".into(),
        FieldType::Text | FieldType::LongText => "text".into(),
    };
    format!("{required}{}: {what}", f.label)
}

/// The template as CSV bytes. `fields` is every field definition; only the
/// current ones of this type are included, in their form order.
pub fn template(t: &DocumentType, fields: &[FieldDef]) -> CoreResult<Vec<u8>> {
    let mut defs: Vec<&FieldDef> = fields
        .iter()
        .filter(|f| !f.is_deprecated && f.applies_to(t.id))
        .collect();
    defs.sort_by_key(|f| (f.sort_order, f.label.clone()));

    let mut headers: Vec<String> = COLUMNS.iter().map(|c| (*c).to_owned()).collect();
    headers.push(REVIEW_INTERVAL.to_owned());
    let mut notes: Vec<String> = headers.iter().map(|c| describe(c, t)).collect();
    for f in defs {
        headers.push(format!("{FIELD_PREFIX}{}", f.key));
        notes.push(describe_field(f));
    }
    if let Some(first) = notes.first_mut() {
        *first = format!("# {first}");
    }
    let mut w = ::csv::Writer::from_writer(Vec::new());
    w.write_record(&headers).map_err(CoreError::internal)?;
    w.write_record(&notes).map_err(CoreError::internal)?;
    w.into_inner().map_err(CoreError::internal)
}
