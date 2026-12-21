// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 PDMS contributors
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::field_reassign_with_default
)]
//! Bulk import, phase 1: reading and checking a CSV (BI spec §2, §3.2, §3.6;
//! D-125). Nothing is written to the database yet.

mod common;

use std::path::{Path, PathBuf};

use chrono::{NaiveDate, Utc};
use common::*;
use pdms_authz::Visibility;
use pdms_core::config::Secret;
use pdms_core::documents::fields::{self, FieldSpec, FieldType, SelectOption};
use pdms_core::documents::{DocumentStatus, tags, types};
use pdms_core::import::{
    self, CheckResult, Defaults, FileSource, Problem, Severity, reader, report, template,
};
use pdms_core::model::UserStatus;
use pdms_core::{Config, Core, directory};
use pdms_testkit::TestDb;
use uuid::Uuid;

const HEADER: &str = "title,type,department,owner,file,reference,status";
const PW: &str = "correct horse battery staple";

/// A core whose upload limit is small, so "too large" is quick to test.
async fn core_with_limit(limit: u64) -> (Core, TestDb) {
    let db = pdms_testkit::test_db().await;
    let mut config = Config::default();
    config.secret_key = Secret::new(MASTER_KEY);
    let dir = std::env::temp_dir().join(format!("pdms-test-{}", Uuid::new_v4()));
    config.storage.local_path = dir.join("blobs");
    config.storage.spool_path = dir.join("spool");
    config.storage.max_upload_bytes = limit;
    (Core::new(db.app.clone(), config).unwrap(), db)
}

/// The OPS department and its owner, `owner@x.org` (username `opsowner`).
async fn setup(core: &Core) -> (Uuid, Uuid) {
    let (owner, dept) = user_in_new_department(core, "OPS", "owner@x.org").await;
    directory::set_local_credentials(&core.db, &core.keys, &system(), owner, PW, None)
        .await
        .unwrap();
    directory::set_username(&core.db, &system(), owner, Some("opsowner"))
        .await
        .unwrap();
    (dept, owner)
}

/// A fresh folder holding these files.
fn folder(files: &[(&str, &[u8])]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pdms-import-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    for (name, bytes) in files {
        let path = dir.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }
    dir
}

async fn check_in(
    core: &Core,
    csv: &str,
    files: Option<&Path>,
    defaults: &Defaults,
) -> CheckResult {
    let rows = import::read(csv.as_bytes()).unwrap();
    let source = files.map_or(FileSource::None, |p| FileSource::Folder(p.to_owned()));
    import::check(core, &rows, defaults, &source).await.unwrap()
}

async fn check(core: &Core, csv: &str) -> CheckResult {
    check_in(core, csv, None, &Defaults::default()).await
}

/// The stopping problems as (row, column) pairs.
fn places(r: &CheckResult) -> Vec<(usize, Option<String>)> {
    r.problems
        .iter()
        .filter(|p| p.stops_import())
        .map(|p| (p.row, p.column.clone()))
        .collect()
}

fn message_at<'a>(r: &'a CheckResult, row: usize, column: &str) -> &'a str {
    r.problems
        .iter()
        .find(|p| p.row == row && p.column.as_deref() == Some(column))
        .map(|p| p.message.as_str())
        .unwrap_or_else(|| panic!("no problem at row {row}, {column}: {:?}", r.problems))
}

fn date(s: &str) -> NaiveDate {
    s.parse().unwrap()
}

// --- Reading -----------------------------------------------------------------

#[test]
fn the_csv_is_read_as_excel_writes_it() {
    let csv = "\u{feff}Title,TYPE , Owner\n\
               \"Lease, Main St\",contract,owner@x.org\n\
               \n\
               # a note line,ignored,\n\
               \"Two\nlines\",policy\n\
               ,,\n\
               Last,policy,a\n";
    let rows = import::read(csv.as_bytes()).unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].row, 2);
    assert_eq!(rows[0].get("title"), Some("Lease, Main St"));
    assert_eq!(rows[0].get("type"), Some("contract"));
    assert_eq!(rows[1].get("title"), Some("Two\nlines"));
    assert_eq!(rows[1].get("owner"), None, "a short row is fine");
    assert_eq!(rows[2].row, 7, "row numbers are the spreadsheet's");
}

#[test]
fn a_bad_header_or_file_is_refused_before_any_row() {
    let only = |r: Result<Vec<import::RawRow>, Vec<Problem>>| r.unwrap_err();

    let p = only(import::read(b"titel,type\nA,policy\n"));
    assert!(p.iter().any(|p| p.column.as_deref() == Some("titel")));
    assert!(
        p.iter().any(|p| p.column.as_deref() == Some("title")),
        "no title column"
    );

    let p = only(import::read(b"title,Title\nA,B\n"));
    assert!(p[0].message.contains("appears twice"), "{p:?}");

    let p = only(import::read(b"title,field:\nA,B\n"));
    assert_eq!(p[0].column.as_deref(), Some("field:"));

    let p = only(import::read(b"title,type\n\xff\xfe,x\n"));
    assert!(p[0].message.contains("UTF-8"));

    let p = only(import::read(b""));
    assert!(p[0].message.contains("empty"));

    let p = only(reader::read_with_limits(b"title\nA\nB\nC\n", 1024, 2));
    assert!(p[0].message.contains("more than 2 rows"));

    let p = only(reader::read_with_limits(&[b'a'; 2048], 1024, 10));
    assert!(p[0].message.contains("larger than"));

    let p = only(import::read(b"title,type\nA,policy,extra\n"));
    assert_eq!(p[0].row, 2);

    // A field column with any key reads; whether it exists is checked later.
    assert!(import::read(b"title,field:anything\nA,B\n").is_ok());
}

// --- Lookups and defaults ----------------------------------------------------

#[tokio::test]
async fn types_departments_and_owners_are_found_by_code_name_email_or_username() {
    let (core, _db) = core().await;
    setup(&core).await;
    let csv = format!(
        "{HEADER}\n\
         A,contract,OPS,owner@x.org,,,\n\
         B,Policy,ops,OWNER@X.ORG,,,\n\
         C,interlocal agreement (ila),OPS,opsowner,,,\n"
    );
    let r = check(&core, &csv).await;
    assert!(!r.has_problems(), "{:?}", r.problems);
    assert_eq!(r.planned.len(), 3);
    assert_eq!(r.planned[1].type_name, "Policy");
    assert_eq!(r.planned[2].owner_name, "owner@x.org");
    assert_eq!(r.planned[0].status, DocumentStatus::Active);
    assert_eq!(r.planned[0].visibility, Visibility::Department);
}

#[tokio::test]
async fn inactive_and_unknown_values_are_problems() {
    let (core, _db) = core().await;
    let (dept, owner) = setup(&core).await;
    let (gone, _) = user_in_new_department(&core, "OLD", "gone@x.org").await;
    directory::set_user_status(&core.db, &system(), gone, UserStatus::Disabled)
        .await
        .unwrap();
    let old = directory::list_departments(&core.db)
        .await
        .unwrap()
        .into_iter()
        .find(|d| d.code == "OLD")
        .unwrap();
    directory::update_department(&core.db, &system(), old.id, "OLD", false)
        .await
        .unwrap();
    let _ = (dept, owner);
    let csv = format!(
        "{HEADER}\n\
         A,nosuch,OPS,owner@x.org,,,\n\
         B,policy,NOPE,owner@x.org,,,\n\
         C,policy,OLD,owner@x.org,,,\n\
         D,policy,OPS,gone@x.org,,,\n\
         E,policy,OPS,nobody@x.org,,,\n\
         ,policy,OPS,owner@x.org,,,\n"
    );
    let r = check(&core, &csv).await;
    assert_eq!(
        places(&r),
        vec![
            (2, Some("type".into())),
            (3, Some("department".into())),
            (4, Some("department".into())),
            (5, Some("owner".into())),
            (6, Some("owner".into())),
            (7, Some("title".into())),
        ]
    );
    assert!(message_at(&r, 4, "department").contains("inactive"));
    assert!(message_at(&r, 5, "owner").contains("isn't an active user"));
    assert!(r.planned.is_empty());
}

#[tokio::test]
async fn defaults_fill_empty_cells_and_a_row_value_wins() {
    let (core, _db) = core().await;
    setup(&core).await;
    user_in_new_department(&core, "HR", "hr@x.org").await;
    let defaults = Defaults {
        doc_type: Some("policy".into()),
        department: Some("OPS".into()),
        owner: Some("owner@x.org".into()),
    };
    let csv = "title,type,department,owner\nA,,,\nB,contract,HR,hr@x.org\n";
    let r = check_in(&core, csv, None, &defaults).await;
    assert!(!r.has_problems(), "{:?}", r.problems);
    assert_eq!(r.planned[0].type_name, "Policy");
    assert_eq!(r.planned[0].owner_name, "owner@x.org");
    assert_eq!(r.planned[1].type_name, "Contract");
    assert_eq!(r.planned[1].owner_name, "hr@x.org");

    // A bad default is reported once, not on every row.
    let bad = Defaults {
        department: Some("NOPE".into()),
        ..defaults
    };
    let r = check_in(
        &core,
        "title,type,owner\nA,policy,owner@x.org\nB,policy,owner@x.org\n",
        None,
        &bad,
    )
    .await;
    assert_eq!(places(&r), vec![(0, Some("department".into()))]);
    assert!(r.problems[0].message.starts_with("Default:"));
}

#[tokio::test]
async fn rows_without_type_department_or_owner_need_a_default() {
    let (core, _db) = core().await;
    setup(&core).await;
    let r = check(&core, "title\nA\n").await;
    assert_eq!(
        places(&r),
        vec![
            (2, Some("type".into())),
            (2, Some("department".into())),
            (2, Some("owner".into())),
        ]
    );
}

// --- Values ------------------------------------------------------------------

#[tokio::test]
async fn statuses_visibility_dates_and_review_cycle() {
    let (core, _db) = core().await;
    setup(&core).await;
    let csv = "title,type,department,owner,status,visibility,effective_date,last_review_date,review_interval_months,expiration_date\n\
               A,policy,OPS,owner@x.org,archived,County-wide,7/1/2019,2025-01-01,,\n\
               B,policy,OPS,owner@x.org,draft,restricted,,2025-01-01,6,\n\
               C,policy,OPS,owner@x.org,Expired,public,2019-13-01,,0,\n\
               D,policy,OPS,owner@x.org,,,2020-01-01,,,2019-01-01\n";
    let r = check(&core, csv).await;
    let a = &r.planned[0];
    assert_eq!((a.status, a.archive), (DocumentStatus::Active, true));
    assert_eq!(a.visibility, Visibility::CountyWide);
    assert_eq!(a.metadata.effective_date, Some(date("2019-07-01")));
    let policy_cycle = types::type_by_key(&core.db, "policy")
        .await
        .unwrap()
        .review_interval_months
        .unwrap();
    assert_eq!(
        a.next_review_date,
        Some(pdms_core::schedule::next_review(
            date("2025-01-01"),
            policy_cycle
        )),
        "computed from the type's review cycle, as create would"
    );
    let b = &r.planned[1];
    assert_eq!((b.status, b.archive), (DocumentStatus::Draft, false));
    assert_eq!(b.next_review_date, Some(date("2025-07-01")));
    assert_eq!(
        places(&r),
        vec![
            (4, Some("status".into())),
            (4, Some("visibility".into())),
            (4, Some("effective_date".into())),
            (4, Some("review_interval_months".into())),
            (5, None),
        ]
    );
    // The document rules' own message, from documents::validate_new.
    let d = r.problems.iter().find(|p| p.row == 5).unwrap();
    assert!(
        d.message.contains("expiration date is before"),
        "{}",
        d.message
    );
}

#[tokio::test]
async fn tags_are_looked_up_and_never_created() {
    let (core, _db) = core().await;
    setup(&core).await;
    tags::create_curated(&core.db, &system(), "Grant-funded", tags::DEFAULT_COLOR, "")
        .await
        .unwrap();
    let before = tags::list(&core.db).await.unwrap().len();
    let csv = "title,type,department,owner,tags\n\
               A,policy,OPS,owner@x.org,grant-funded; \n\
               B,policy,OPS,owner@x.org,Grant-funded;Brand new\n";
    let r = check(&core, csv).await;
    assert_eq!(r.planned[0].tags, vec!["Grant-funded"]);
    assert_eq!(places(&r), vec![(3, Some("tags".into()))]);
    assert!(message_at(&r, 3, "tags").contains("Brand new"));
    assert_eq!(tags::list(&core.db).await.unwrap().len(), before);
}

#[tokio::test]
async fn custom_fields_take_what_the_form_would_send() {
    let (core, _db) = core().await;
    setup(&core).await;
    let contract = types::type_by_key(&core.db, "contract").await.unwrap().id;
    let policy = types::type_by_key(&core.db, "policy").await.unwrap().id;
    let spec = |label: &str, required: bool, options: &[(&str, &str)]| FieldSpec {
        label: label.into(),
        help_text: String::new(),
        required,
        options: options
            .iter()
            .map(|(v, l)| SelectOption {
                value: (*v).into(),
                label: (*l).into(),
            })
            .collect(),
        validation: Default::default(),
        default_value: None,
        sort_order: 0,
    };
    let ctx = system();
    fields::create(
        &core.db,
        &ctx,
        "fund",
        FieldType::SingleSelect,
        Some(contract),
        spec("Fund", false, &[("gf", "General Fund"), ("grant", "Grant")]),
    )
    .await
    .unwrap();
    fields::create(
        &core.db,
        &ctx,
        "areas",
        FieldType::MultiSelect,
        Some(contract),
        spec("Areas", false, &[("n", "North"), ("s", "South")]),
    )
    .await
    .unwrap();
    fields::create(
        &core.db,
        &ctx,
        "signed",
        FieldType::Boolean,
        Some(contract),
        spec("Signed", false, &[]),
    )
    .await
    .unwrap();
    fields::create(
        &core.db,
        &ctx,
        "manager",
        FieldType::User,
        Some(contract),
        spec("Manager", false, &[]),
    )
    .await
    .unwrap();
    fields::create(
        &core.db,
        &ctx,
        "amount",
        FieldType::Number,
        Some(contract),
        spec("Amount", false, &[]),
    )
    .await
    .unwrap();
    fields::create(
        &core.db,
        &ctx,
        "policy_no",
        FieldType::Text,
        Some(policy),
        spec("Policy number", true, &[]),
    )
    .await
    .unwrap();

    let csv = "title,type,department,owner,field:fund,field:areas,field:signed,field:manager,field:amount,field:policy_no,field:nosuch\n\
               A,contract,OPS,owner@x.org,general fund,North;s,yes,opsowner,\"$1,200.50\",,\n\
               B,contract,OPS,owner@x.org,Bonds,East,maybe,nobody,lots,P-1,x\n\
               C,policy,OPS,owner@x.org,,,,,,,\n\
               D,policy,OPS,owner@x.org,,,,,,P-7,\n";
    let r = check(&core, csv).await;
    let a = &r.planned[0].metadata.custom;
    assert_eq!(a["fund"], vec!["gf"]);
    assert_eq!(a["areas"], vec!["n", "s"]);
    assert_eq!(a["signed"], vec!["true"]);
    assert_eq!(a["amount"], vec!["$1,200.50"]);
    assert_eq!(a["manager"].len(), 1);
    assert!(message_at(&r, 3, "field:fund").contains("General Fund, Grant"));
    for column in [
        "field:areas",
        "field:signed",
        "field:manager",
        "field:amount",
        "field:nosuch",
    ] {
        message_at(&r, 3, column);
    }
    assert!(message_at(&r, 3, "field:policy_no").contains("isn't a field of Contract"));
    // A required field left empty: the document rules' message.
    assert!(
        r.problems.iter().any(|p| p.row == 4 && p.column.is_none()),
        "{:?}",
        r.problems
    );
    assert!(r.planned.iter().any(|p| p.row == 5));
}

// --- Files -------------------------------------------------------------------

#[tokio::test]
async fn files_are_checked_as_uploads_are() {
    let (core, _db) = core_with_limit(1000).await;
    setup(&core).await;
    let outside = folder(&[("secret.pdf", &pdf("outside"))]);
    let dir = folder(&[
        ("sub/ok.pdf", &pdf("ok")),
        ("empty.pdf", b""),
        ("big.pdf", &[pdf("big"), vec![b' '; 2000]].concat()),
        (
            "tool.exe",
            b"MZ\x90\x00\x03\x00\x00\x00\x04\x00\x00\x00\xff\xff\x00\x00",
        ),
    ]);
    #[cfg(unix)]
    std::os::unix::fs::symlink(outside.join("secret.pdf"), dir.join("link.pdf")).unwrap();

    let csv = "title,type,department,owner,file\n\
               A,policy,OPS,owner@x.org,sub/ok.pdf\n\
               B,policy,OPS,owner@x.org,sub\\ok.pdf\n\
               C,policy,OPS,owner@x.org,missing.pdf\n\
               D,policy,OPS,owner@x.org,empty.pdf\n\
               E,policy,OPS,owner@x.org,big.pdf\n\
               F,policy,OPS,owner@x.org,tool.exe\n\
               G,policy,OPS,owner@x.org,../secret.pdf\n\
               H,policy,OPS,owner@x.org,/etc/hostname\n\
               I,policy,OPS,owner@x.org,C:\\secret.pdf\n\
               J,policy,OPS,owner@x.org,link.pdf\n\
               K,policy,OPS,owner@x.org,sub\n\
               L,policy,OPS,owner@x.org,\n";
    let r = check_in(&core, csv, Some(&dir), &Defaults::default()).await;
    let a = r.planned[0].file.as_ref().unwrap();
    assert_eq!(a.name, "ok.pdf");
    assert_eq!(a.media_type, "application/pdf");
    assert_eq!(r.planned[0].import_key.as_deref(), Some("file:sub/ok.pdf"));
    assert_eq!(
        r.planned[1].import_key.as_deref(),
        Some("file:sub/ok.pdf"),
        "Windows separators give the same key"
    );
    assert!(message_at(&r, 4, "file").contains("isn't in the files folder"));
    assert!(message_at(&r, 5, "file").contains("empty"));
    assert!(message_at(&r, 6, "file").contains("upload limit"));
    assert!(message_at(&r, 7, "file").contains("not accepted"));
    for row in [8, 9, 10] {
        assert!(
            message_at(&r, row, "file").contains("inside the files folder"),
            "row {row}"
        );
    }
    #[cfg(unix)]
    assert!(
        message_at(&r, 11, "file").contains("inside the files folder"),
        "a link out"
    );
    assert!(message_at(&r, 12, "file").contains("isn't a file"));
    let l = r.planned.iter().find(|p| p.row == 13).unwrap();
    assert!(l.file.is_none(), "a row may have no file");

    // A row that names a file needs a folder.
    let r = check(
        &core,
        "title,type,department,owner,file\nA,policy,OPS,owner@x.org,ok.pdf\n",
    )
    .await;
    assert!(message_at(&r, 2, "file").contains("no files folder"));

    // A folder that isn't there is one problem for the whole file.
    let r = check_in(
        &core,
        "title\nA\n",
        Some(Path::new("/nonexistent-pdms-import")),
        &Defaults::default(),
    )
    .await;
    assert_eq!(places(&r), vec![(0, None)]);
}

#[tokio::test]
async fn repeated_references_are_problems_and_other_repeats_are_warnings() {
    let (core, _db) = core().await;
    setup(&core).await;
    let dir = folder(&[("a.pdf", &pdf("a"))]);
    let csv = "title,type,department,owner,file,reference\n\
               A,policy,OPS,owner@x.org,a.pdf,OLD-1\n\
               B,policy,OPS,owner@x.org,a.pdf,OLD-2\n\
               C,nosuch,OPS,owner@x.org,,OLD-1\n\
               D,policy,OPS,owner@x.org,,\n";
    let r = check_in(&core, csv, Some(&dir), &Defaults::default()).await;
    assert!(message_at(&r, 2, "reference").contains("2, 4"));
    assert!(
        message_at(&r, 4, "reference").contains("2, 4"),
        "found on a row with other problems too"
    );
    let warnings: Vec<(usize, Option<&str>)> = r
        .problems
        .iter()
        .filter(|p| p.severity == Severity::Warning)
        .map(|p| (p.row, p.column.as_deref()))
        .collect();
    assert_eq!(
        warnings,
        vec![(2, Some("file")), (3, Some("file")), (5, None)]
    );
    assert_eq!(
        r.planned[0].import_key.as_deref(),
        Some("OLD-1"),
        "the reference is the key"
    );
    assert_eq!(r.ready(), 2, "rows 3 and 5");
    assert_eq!(r.rows_with_problems(), 2);
}

#[tokio::test]
async fn a_check_writes_nothing() {
    let (core, _db) = core().await;
    setup(&core).await;
    let audit_before = audit_actions(&core).await.len();
    let docs = || async {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM documents")
            .fetch_one(&core.db)
            .await
            .unwrap()
    };
    let docs_before = docs().await;
    let dir = folder(&[("a.pdf", &pdf("a"))]);
    let r = check_in(
        &core,
        "title,type,department,owner,file\nA,policy,OPS,owner@x.org,a.pdf\n",
        Some(&dir),
        &Defaults::default(),
    )
    .await;
    assert!(!r.has_problems());
    import::forecast(&core, &r.planned, Utc::now())
        .await
        .unwrap();
    assert_eq!(audit_actions(&core).await.len(), audit_before);
    assert_eq!(docs().await, docs_before);
}

// --- Forecast, template, report ----------------------------------------------

#[tokio::test]
async fn the_forecast_counts_statuses_and_reminders_by_owner() {
    let (core, _db) = core().await;
    setup(&core).await;
    let today = pdms_core::schedule::local_today(Utc::now(), core.config().timezone());
    let ago = |days: i64| {
        (today - chrono::Duration::days(days))
            .format("%Y-%m-%d")
            .to_string()
    };
    let csv = format!(
        "title,type,department,owner,status,next_review_date,expiration_date\n\
         Old review,contract,OPS,owner@x.org,,{two_years},\n\
         Expired,contract,OPS,owner@x.org,,,{yesterday}\n\
         Draft,contract,OPS,owner@x.org,draft,{two_years},\n\
         Archived,contract,OPS,owner@x.org,archived,{two_years},\n\
         Current,contract,OPS,opsowner,,,\n",
        two_years = ago(730),
        yesterday = ago(1),
    );
    let r = check(&core, &csv).await;
    assert!(!r.has_problems(), "{:?}", r.problems);
    let f = import::forecast(&core, &r.planned, Utc::now())
        .await
        .unwrap();
    assert_eq!((f.overdue, f.expired, f.renewal_due), (1, 1, 0));
    assert!(f.reminders >= 1, "an overdue review repeats");
    assert_eq!(f.reminders_by_owner.get("owner@x.org"), Some(&f.reminders));
    let text = report::summary_text(&r, Some(&f));
    assert!(text.contains("mark 1 Overdue, 1 Expired"), "{text}");
    assert!(text.contains("can be imported"));
}

#[tokio::test]
async fn the_template_lists_this_types_columns_and_reads_back_empty() {
    let (core, _db) = core().await;
    let contract = types::type_by_key(&core.db, "contract").await.unwrap();
    let policy = types::type_by_key(&core.db, "policy").await.unwrap();
    let spec = |label: &str| FieldSpec {
        label: label.into(),
        help_text: String::new(),
        required: false,
        options: vec![],
        validation: Default::default(),
        default_value: None,
        sort_order: 0,
    };
    fields::create(
        &core.db,
        &system(),
        "vendor",
        FieldType::Text,
        Some(contract.id),
        spec("Vendor"),
    )
    .await
    .unwrap();
    fields::create(
        &core.db,
        &system(),
        "policy_no",
        FieldType::Text,
        Some(policy.id),
        spec("Policy number"),
    )
    .await
    .unwrap();
    let old = fields::create(
        &core.db,
        &system(),
        "old",
        FieldType::Text,
        Some(contract.id),
        spec("Old"),
    )
    .await
    .unwrap();
    fields::set_deprecated(&core.db, &system(), old, true)
        .await
        .unwrap();

    let all = fields::list(&core.db).await.unwrap();
    let bytes = template::template(&contract, &all).unwrap();
    let text = String::from_utf8(bytes.clone()).unwrap();
    let header = text.lines().next().unwrap();
    assert!(header.starts_with("type,department,owner,title,file,reference"));
    assert!(header.contains("review_interval_months"));
    assert!(header.contains("field:vendor"));
    assert!(!header.contains("field:policy_no"));
    assert!(!header.contains("field:old"));
    assert!(text.lines().nth(1).unwrap().starts_with("# Required"));
    assert_eq!(
        import::read(&bytes).unwrap(),
        vec![],
        "the description line is skipped"
    );
}

#[test]
fn problems_go_back_as_csv() {
    let csv = report::problems_csv(&[
        Problem::new(3, Some("owner"), "Give an owner."),
        Problem::warning(4, None, "A note, with a comma."),
        Problem::file("The CSV is too big."),
    ])
    .unwrap();
    assert_eq!(
        String::from_utf8(csv).unwrap(),
        "row,column,severity,message\n\
         3,owner,Problem,Give an owner.\n\
         4,,Warning,\"A note, with a comma.\"\n\
         0,,Problem,The CSV is too big.\n"
    );
}

// --- Importing (phase 2) -------------------------------------------------------

/// Rejects any file whose bytes contain `INFECTED`.
#[derive(Debug)]
struct MarkerScanner;

#[async_trait::async_trait]
impl pdms_storage::scan::VirusScanner for MarkerScanner {
    fn name(&self) -> &'static str {
        "marker"
    }
    async fn scan(
        &self,
        path: &Path,
    ) -> Result<pdms_storage::scan::ScanVerdict, pdms_storage::scan::ScanError> {
        let bytes = std::fs::read(path).unwrap();
        Ok(if bytes.windows(8).any(|w| w == b"INFECTED") {
            pdms_storage::scan::ScanVerdict::Infected("Test.Marker".into())
        } else {
            pdms_storage::scan::ScanVerdict::Clean
        })
    }
}

async fn import_in(
    core: &Core,
    csv: &str,
    files: Option<&Path>,
    by: Option<&str>,
) -> import::ImportResult {
    let source = files.map_or(FileSource::None, |p| FileSource::Folder(p.to_owned()));
    import::import_csv(
        core,
        &pdms_core::Ctx::system("cli:import"),
        "docs.csv",
        csv.as_bytes(),
        &Defaults::default(),
        &source,
        by,
        |_, _| {},
    )
    .await
    .unwrap()
}

fn done(r: import::ImportResult) -> (Uuid, import::RunOutcome) {
    match r {
        import::ImportResult::Done { batch, outcome } => (batch, outcome),
        import::ImportResult::Refused(c) => panic!("refused: {:?}", c.problems),
    }
}

struct Imported {
    id: Uuid,
    external_id: String,
    status: String,
    visibility: String,
    title: String,
    import_ref: Option<String>,
    earlier_reference: Option<String>,
    created_by: Option<Uuid>,
    versions: i64,
    tags: i64,
}

/// id, external_id, status, visibility, title, import_ref, earlier_reference, created_by
type DocRow = (
    Uuid,
    String,
    String,
    String,
    String,
    Option<String>,
    Option<String>,
    Option<Uuid>,
);

async fn imported(core: &Core) -> Vec<Imported> {
    let rows: Vec<DocRow> =
        sqlx::query_as(
            "SELECT id, external_id, status::text, visibility::text, title, import_ref, earlier_reference, created_by
               FROM documents WHERE deleted_at IS NULL ORDER BY external_id",
        )
        .fetch_all(&core.db)
        .await
        .unwrap();
    let mut out = Vec::new();
    for r in rows {
        let versions: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM document_versions WHERE document_id = $1 AND file_changed",
        )
        .bind(r.0)
        .fetch_one(&core.db)
        .await
        .unwrap();
        let tags: i64 =
            sqlx::query_scalar("SELECT count(*) FROM document_tags WHERE document_id = $1")
                .bind(r.0)
                .fetch_one(&core.db)
                .await
                .unwrap();
        out.push(Imported {
            id: r.0,
            external_id: r.1,
            status: r.2,
            visibility: r.3,
            title: r.4,
            import_ref: r.5,
            earlier_reference: r.6,
            created_by: r.7,
            versions,
            tags,
        });
    }
    out
}

#[tokio::test]
async fn an_import_creates_each_row_as_the_new_document_page_would() {
    let (core, _db) = core().await;
    setup(&core).await;
    tags::create_curated(&core.db, &system(), "Leases", tags::DEFAULT_COLOR, "")
        .await
        .unwrap();
    let dir = folder(&[("sub/lease.pdf", &pdf("lease"))]);
    let csv = "title,type,department,owner,file,reference,status,visibility,tags,effective_date\n\
               \"Lease, Main St\",contract,OPS,owner@x.org,sub/lease.pdf,OLD-1,,county-wide,Leases,7/1/2019\n\
               Old policy,policy,OPS,opsowner,,OLD-2,archived,,,\n\
               Draft notes,policy,OPS,owner@x.org,,,draft,restricted,,\n";
    let (batch, out) = done(import_in(&core, csv, Some(&dir), Some("opsowner")).await);
    assert_eq!(out.created, 3);
    assert_eq!((out.skipped, out.failed.len(), out.next), (0, 0, None));

    let docs = imported(&core).await;
    assert_eq!(docs.len(), 3);
    let lease = docs.iter().find(|d| d.title == "Lease, Main St").unwrap();
    assert!(
        lease.external_id.starts_with("CON-"),
        "{}",
        lease.external_id
    );
    assert_eq!(lease.status, "active");
    assert_eq!(lease.visibility, "county_wide");
    assert_eq!(lease.import_ref.as_deref(), Some("OLD-1"));
    assert_eq!(lease.earlier_reference.as_deref(), Some("OLD-1"));
    assert_eq!(lease.created_by, None, "the system created it");
    assert_eq!((lease.versions, lease.tags), (1, 1));
    let view = pdms_core::documents::view(&core, &system(), lease.id)
        .await
        .unwrap();
    assert_eq!(view.document.effective_date, Some(date("2019-07-01")));
    let old = docs.iter().find(|d| d.title == "Old policy").unwrap();
    assert_eq!(old.status, "archived");
    let draft = docs.iter().find(|d| d.title == "Draft notes").unwrap();
    assert_eq!(
        (draft.status.as_str(), draft.visibility.as_str()),
        ("draft", "restricted")
    );
    assert_eq!(draft.import_ref, None, "no reference and no file: no key");

    // The audit log: started, each document's usual events with the batch
    // and row, the archiving, finished.
    let actions = audit_actions(&core).await;
    let actions: Vec<String> = actions
        .into_iter()
        .filter(|a| a != "document.viewed")
        .collect();
    let tail: Vec<&str> = actions[actions.len() - 7..]
        .iter()
        .map(String::as_str)
        .collect();
    assert_eq!(
        tail,
        vec![
            "import.started",
            "document.created",
            "document.file_uploaded",
            "document.created",
            "document.status_changed",
            "document.created",
            "import.finished",
        ]
    );
    let ctx: Vec<(String, serde_json::Value)> = sqlx::query_as(
        "SELECT action, context FROM audit_log WHERE action IN ('document.created', 'document.file_uploaded', 'import.started', 'import.finished') ORDER BY seq",
    )
    .fetch_all(&core.db)
    .await
    .unwrap();
    for (action, c) in &ctx {
        assert_eq!(c["import_batch"], batch.to_string(), "{action}");
        assert_eq!(c["import_by"], "owner@x.org <owner@x.org>", "{action}");
    }
    let (_, created) = ctx.iter().find(|(a, _)| a == "document.created").unwrap();
    assert_eq!(created["import_row"], 2);
    let (_, finished) = ctx.iter().find(|(a, _)| a == "import.finished").unwrap();
    assert_eq!(finished["created"], 3);
}

#[tokio::test]
async fn one_problem_anywhere_imports_nothing() {
    let (core, _db) = core().await;
    setup(&core).await;
    let before = audit_actions(&core).await.len();
    let csv =
        "title,type,department,owner\nGood,policy,OPS,owner@x.org\nBad,nosuch,OPS,owner@x.org\n";
    match import_in(&core, csv, None, None).await {
        import::ImportResult::Refused(c) => assert_eq!(places(&c), vec![(3, Some("type".into()))]),
        import::ImportResult::Done { .. } => panic!("imported despite a problem"),
    }
    assert!(imported(&core).await.is_empty());
    assert_eq!(
        audit_actions(&core).await.len(),
        before,
        "no import.started either"
    );

    // `--by` must name an active person.
    let csv = "title,type,department,owner\nGood,policy,OPS,owner@x.org\n";
    let err = import::import_csv(
        &core,
        &pdms_core::Ctx::system("cli:import"),
        "docs.csv",
        csv.as_bytes(),
        &Defaults::default(),
        &FileSource::None,
        Some("typo@x.org"),
        |_, _| {},
    )
    .await
    .unwrap_err();
    assert!(
        matches!(err, pdms_core::CoreError::Validation(_)),
        "{err:?}"
    );
    assert!(imported(&core).await.is_empty());
}

#[tokio::test]
async fn running_again_creates_only_what_is_new() {
    let (core, _db) = core().await;
    setup(&core).await;
    let dir = folder(&[("a.pdf", &pdf("a")), ("b.pdf", &pdf("b"))]);
    let first = "title,type,department,owner,file,reference\n\
                 A,other,OPS,owner@x.org,a.pdf,\n\
                 B,other,OPS,owner@x.org,,REF-B\n";
    let (_, out) = done(import_in(&core, first, Some(&dir), None).await);
    assert_eq!(out.created, 2);

    // The check says what would be skipped.
    let r = check_in(&core, first, Some(&dir), &Defaults::default()).await;
    assert_eq!((r.ready(), r.imported_before()), (0, 2));
    assert!(report::summary_text(&r, None).contains("Imported before (will be skipped): 2"));

    // The same CSV, a fixed title on a row that was imported (it stays as it
    // was), and one new row.
    let second = "title,type,department,owner,file,reference\n\
                  A,other,OPS,owner@x.org,a.pdf,\n\
                  B renamed,other,OPS,owner@x.org,,REF-B\n\
                  C,other,OPS,owner@x.org,b.pdf,\n";
    let (_, out) = done(import_in(&core, second, Some(&dir), None).await);
    assert_eq!((out.created, out.skipped), (1, 2));
    let titles: Vec<String> = imported(&core).await.into_iter().map(|d| d.title).collect();
    assert_eq!(titles, vec!["A", "B", "C"]);

    // A deleted document no longer counts: importing it again makes a new one,
    // and the deleted one can't then be restored over it.
    let a = imported(&core)
        .await
        .into_iter()
        .find(|d| d.title == "A")
        .unwrap();
    pdms_core::documents::delete(&core, &system(), a.id, "test")
        .await
        .unwrap();
    let (_, out) = done(import_in(&core, second, Some(&dir), None).await);
    assert_eq!((out.created, out.skipped), (1, 2));
    let err = pdms_core::documents::restore_deleted(&core, &system(), a.id)
        .await
        .unwrap_err();
    assert!(matches!(err, pdms_core::CoreError::Conflict(_)), "{err:?}");
}

#[tokio::test]
async fn a_rejected_file_fails_its_row_and_the_rest_go_on() {
    let (core, _db) = core().await;
    setup(&core).await;
    core.set_scanner(Some(std::sync::Arc::new(MarkerScanner)));
    let dir = folder(&[
        ("ok.pdf", &pdf("fine")),
        ("bad.pdf", &pdf("INFECTED")),
        ("ok2.pdf", &pdf("also fine")),
    ]);
    let csv = "title,type,department,owner,file\n\
               A,policy,OPS,owner@x.org,ok.pdf\n\
               B,policy,OPS,owner@x.org,bad.pdf\n\
               C,policy,OPS,owner@x.org,ok2.pdf\n";
    let (_, out) = done(import_in(&core, csv, Some(&dir), None).await);
    assert_eq!(out.created, 2);
    assert_eq!(out.failed.len(), 1);
    assert_eq!(out.failed[0].0, 3);
    assert!(
        out.failed[0].1.contains("virus scanner"),
        "{}",
        out.failed[0].1
    );
    assert_eq!(out.next, None);
    assert!(
        audit_actions(&core)
            .await
            .contains(&"document.upload_rejected".to_owned())
    );

    // Fixed and run again: only the failed row is created.
    std::fs::write(dir.join("bad.pdf"), pdf("clean now")).unwrap();
    let (_, out) = done(import_in(&core, csv, Some(&dir), None).await);
    assert_eq!((out.created, out.skipped), (1, 2));
}

#[tokio::test]
async fn a_time_budget_splits_the_work_without_creating_twice() {
    let (core, _db) = core().await;
    setup(&core).await;
    let csv = "title,type,department,owner,reference\n\
               A,policy,OPS,owner@x.org,R1\n\
               B,policy,OPS,owner@x.org,R2\n\
               C,policy,OPS,owner@x.org,R3\n";
    let rows = import::read(csv.as_bytes()).unwrap();
    let planned = import::check(&core, &rows, &Defaults::default(), &FileSource::None)
        .await
        .unwrap()
        .planned;
    let opts = import::RunOptions {
        batch: Uuid::now_v7(),
        by: None,
        budget: Some(std::time::Duration::ZERO),
    };
    let ctx = pdms_core::Ctx::system("test");
    let mut at = 0;
    let mut runs = 0;
    loop {
        let out = import::run::run(&core, &ctx, &planned, at, &opts, |_, _| {})
            .await
            .unwrap();
        runs += 1;
        assert_eq!(out.created, 1, "one row per run with no time left");
        match out.next {
            Some(n) => at = n,
            None => break,
        }
    }
    assert_eq!(runs, 3);
    // Starting again from the top skips everything.
    let out = import::run::run(
        &core,
        &ctx,
        &planned,
        0,
        &import::RunOptions {
            budget: None,
            ..opts
        },
        |_, _| {},
    )
    .await
    .unwrap();
    assert_eq!((out.created, out.skipped), (0, 3));
}

#[tokio::test]
async fn an_imported_document_is_found_by_its_earlier_reference() {
    let (core, _db) = core().await;
    setup(&core).await;
    done(
        import_in(
            &core,
            "title,type,department,owner,reference\nLease,contract,OPS,owner@x.org,AG-1987-42\n",
            None,
            None,
        )
        .await,
    );
    let found = pdms_core::documents::search::search(
        &core,
        &system(),
        &pdms_core::documents::search::DocumentFilter {
            q: Some("AG-1987-42".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(found.items.len(), 1);
    assert_eq!(found.items[0].title, "Lease");
}
