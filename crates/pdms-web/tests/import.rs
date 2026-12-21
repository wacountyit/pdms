// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 PDMS contributors
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::field_reassign_with_default
)]
//! Administration → Import documents (BI spec §1.2, §6; D-125): who reaches
//! it, a batch from New import to the finished page, and the downloads.

mod support;

use axum::http::StatusCode;
use pdms_authz::{Permission, Scope, Subject};
use pdms_core::import::batch;
use pdms_core::{Core, acl, directory};
use support::*;
use uuid::Uuid;

const CSV: &str = "title,file,reference\nLease,Leases/2019/a.pdf,R1\nPolicy,b.pdf,R2\n";

fn pdf(text: &str) -> Vec<u8> {
    format!("%PDF-1.4\n% {text}\n%%EOF\n").into_bytes()
}

/// The OPS department, whose members may create documents, and its owner.
async fn ops(core: &Core) -> Uuid {
    let dept = directory::create_department(&core.db, &system(), "OPS", "Operations")
        .await
        .unwrap();
    acl::grant(
        &core.db,
        &system(),
        Subject::Department(dept),
        Scope::Department(dept),
        Permission::Create,
        None,
        "test",
    )
    .await
    .unwrap();
    user(core, "owner@x.org", Some(dept), None).await;
    dept
}

/// A global administrator in OPS, signed in.
async fn admin(app: &App, dept: Uuid) -> Browser {
    let (_, secret) = user(&app.core, "admin@x.org", Some(dept), Some("admin")).await;
    let mut b = Browser::new(app);
    b.login("admin@x.org", &secret).await;
    b
}

/// Upload a CSV with OPS defaults; returns the batch id.
async fn new_import(b: &mut Browser, csv: &str) -> Uuid {
    let csrf = b.get("/admin/import").await.csrf();
    let r = b
        .multipart(
            "/admin/import",
            &[
                ("_csrf", &csrf),
                ("type", "other"),
                ("department", "OPS"),
                ("owner", "owner@x.org"),
            ],
            Some(("docs.csv", csv.as_bytes())),
        )
        .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    r.location()
        .strip_prefix("/admin/import/")
        .unwrap()
        .parse()
        .unwrap()
}

async fn state(core: &Core, id: Uuid) -> String {
    sqlx::query_scalar("SELECT state FROM import_batches WHERE id = $1")
        .bind(id)
        .fetch_one(&core.db)
        .await
        .unwrap()
}

#[tokio::test]
async fn only_global_administrators_reach_the_import_pages() {
    let app = app().await;
    let dept = ops(&app.core).await;
    let mut a = admin(&app, dept).await;
    let id = new_import(&mut a, CSV).await;
    let page = a.get("/admin/users").await;
    assert!(
        page.body.contains("href=\"/admin/import\""),
        "the menu link"
    );

    // A department administrator manages the directory, but isn't global.
    let (dept_admin, secret) = user(&app.core, "deptadmin@x.org", Some(dept), None).await;
    let role = directory::role_id_by_key(&app.core.db, "admin")
        .await
        .unwrap();
    directory::assign_role(&app.core.db, &system(), dept_admin, role, Some(dept))
        .await
        .unwrap();
    let mut d = Browser::new(&app);
    d.login("deptadmin@x.org", &secret).await;
    let (_, secret) = user(&app.core, "plain@x.org", Some(dept), None).await;
    let mut p = Browser::new(&app);
    p.login("plain@x.org", &secret).await;

    for b in [&mut d, &mut p] {
        for path in [
            "/admin/import".to_owned(),
            format!("/admin/import/{id}"),
            format!("/admin/import/{id}/progress"),
            format!("/admin/import/{id}/problems.csv"),
            "/admin/import/template?type=other".to_owned(),
        ] {
            let r = b.get(&path).await;
            assert_eq!(r.status, StatusCode::FORBIDDEN, "{path}");
        }
        let csrf = b.get("/").await.csrf();
        let r = b
            .post(&format!("/admin/import/{id}/cancel"), &[("_csrf", &csrf)])
            .await;
        assert_eq!(r.status, StatusCode::FORBIDDEN);
    }
    assert_eq!(state(&app.core, id).await, "preparing");
    let users = d.get("/admin/users").await;
    assert!(!users.body.contains("href=\"/admin/import\""));
}

#[tokio::test]
async fn an_import_from_the_csv_to_the_finished_page() {
    let app = app().await;
    let dept = ops(&app.core).await;
    let mut a = admin(&app, dept).await;
    let id = new_import(&mut a, CSV).await;
    let path = format!("/admin/import/{id}");

    // Both files are missing, so Import isn't offered, and a forced post is
    // refused.
    let page = a.get(&path).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains("Import created."), "the flash");
    assert!(page.body.contains("Files still to add (2)"));
    assert!(page.body.contains("Leases/2019/a.pdf"));
    assert!(!page.body.contains(&format!("{path}/start")));
    let csrf = page.csrf();
    let r = a.post(&format!("{path}/start"), &[("_csrf", &csrf)]).await;
    assert_eq!(r.location(), path);
    assert!(a.get(&path).await.body.contains("can&#39;t start"));
    assert_eq!(state(&app.core, id).await, "preparing");

    // Add files in one round, one of them refused.
    let r = a
        .multipart_files(
            &format!("{path}/files"),
            &[("_csrf", &csrf)],
            &[
                ("A.PDF", &pdf("a")),
                ("b.pdf", &pdf("b")),
                (
                    "tool.exe",
                    b"MZ\x90\x00\x03\x00\x00\x00\x04\x00\x00\x00\xff\xff\x00\x00",
                ),
            ],
        )
        .await;
    assert_eq!(r.location(), path);
    let page = a.get(&path).await;
    assert!(
        page.body.contains("Added 2 files. Not added (1): tool.exe"),
        "{}",
        page.body
    );
    assert!(page.body.contains("Ready: 2 documents to import"));
    assert!(page.body.contains("Yes, import 2 documents"));
    assert!(page.body.contains("Files (2,"));

    // Remove and add back.
    let r = a
        .post(
            &format!("{path}/files/remove"),
            &[("_csrf", &csrf), ("name", "b.pdf")],
        )
        .await;
    assert_eq!(r.location(), path);
    assert!(a.get(&path).await.body.contains("Files still to add (1)"));
    a.multipart_files(
        &format!("{path}/files"),
        &[("_csrf", &csrf)],
        &[("b.pdf", &pdf("b"))],
    )
    .await;

    // Import: the page polls while it runs.
    let r = a.post(&format!("{path}/start"), &[("_csrf", &csrf)]).await;
    assert_eq!(r.location(), path);
    assert_eq!(state(&app.core, id).await, "importing");
    let page = a.get(&path).await;
    assert!(page.body.contains("Import started."));
    assert!(page.body.contains("hx-trigger=\"every 5s\""));
    assert!(page.body.contains(&format!("{path}/stop")));
    let frag = a.get(&format!("{path}/progress")).await;
    assert!(frag.body.contains("role=\"status\""));
    assert!(frag.body.contains("0 of 2 rows done"));
    assert!(frag.headers.get("hx-refresh").is_none());

    // The worker runs it; the next poll reloads the page.
    batch::run_batch(&app.core, id, false).await.unwrap();
    let req = axum::http::Request::get(format!("{path}/progress"))
        .header("HX-Request", "true")
        .body(axum::body::Body::empty())
        .unwrap();
    let frag = a.send(req).await;
    assert_eq!(frag.headers.get("hx-refresh").unwrap(), "true");
    assert!(!frag.body.contains("hx-trigger"));
    let page = a.get(&path).await;
    assert!(page.body.contains(">Imported<"));
    assert!(!page.body.contains("hx-trigger"));
    assert!(!page.body.contains(&format!("{path}/cancel")));
    let list = a.get("/admin/import").await;
    assert!(list.body.contains("docs.csv") && list.body.contains("Imported"));

    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM documents WHERE import_ref IS NOT NULL")
        .fetch_one(&app.core.db)
        .await
        .unwrap();
    assert_eq!(n, 2);

    // The document page shows the earlier system's reference.
    let lease: Uuid = sqlx::query_scalar("SELECT id FROM documents WHERE title = 'Lease'")
        .fetch_one(&app.core.db)
        .await
        .unwrap();
    let doc = a.get(&format!("/documents/{lease}")).await;
    assert_eq!(doc.status, StatusCode::OK);
    assert!(
        doc.body.contains(
            "<dt>Earlier reference</dt><dd>R1 <span class=\"muted small\">(imported)</span>"
        ),
        "{}",
        doc.body
    );
    let actions = actions(&app.core).await;
    for a in [
        "import.batch_created",
        "import.files_added",
        "document.upload_rejected",
        "import.file_removed",
        "import.started",
        "document.created",
        "import.finished",
    ] {
        assert!(actions.contains(&a.to_owned()), "{a}");
    }
}

#[tokio::test]
async fn problems_are_listed_and_downloaded_and_the_template_too() {
    let app = app().await;
    let dept = ops(&app.core).await;
    let mut a = admin(&app, dept).await;
    let csv = "title,owner,reference\nA,nobody@x.org,R1\n,owner@x.org,R2\n";
    let id = new_import(&mut a, csv).await;
    let page = a.get(&format!("/admin/import/{id}")).await;
    assert!(page.body.contains("Row 2, owner"), "{}", page.body);
    assert!(page.body.contains("Row 3, title"));
    assert!(page.body.contains("Not ready yet: 2 problems"));
    assert!(!page.body.contains("/start"));

    let r = a.get(&format!("/admin/import/{id}/problems.csv")).await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(
        r.headers["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/csv")
    );
    assert!(r.body.contains("nobody@x.org"), "{}", r.body);

    let r = a.get("/admin/import/template?type=other").await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(
        r.headers["content-disposition"]
            .to_str()
            .unwrap()
            .contains("import-template-other.csv")
    );
    assert!(
        r.body.starts_with("type,department,owner,title,"),
        "{}",
        r.body
    );

    // A CSV that can't be read makes no batch.
    let csrf = a.get("/admin/import").await.csrf();
    let r = a
        .multipart(
            "/admin/import",
            &[("_csrf", &csrf)],
            Some(("bad.csv", b"titel\nA\n".as_slice())),
        )
        .await;
    assert_eq!(r.location(), "/admin/import");
    assert!(a.get("/admin/import").await.body.contains("titel"));

    // Cancel deletes the files and keeps the record.
    let r = a
        .post(&format!("/admin/import/{id}/cancel"), &[("_csrf", &csrf)])
        .await;
    assert_eq!(r.location(), format!("/admin/import/{id}"));
    assert_eq!(state(&app.core, id).await, "cancelled");
    let page = a.get(&format!("/admin/import/{id}")).await;
    assert!(page.body.contains("Import cancelled"));
    assert!(page.body.contains(">Cancelled<"));
}

#[tokio::test]
async fn a_document_not_imported_shows_no_earlier_reference() {
    let app = app().await;
    let dept = ops(&app.core).await;
    let mut a = admin(&app, dept).await;
    let id = new_import(&mut a, "title,reference\nOld lease,R9\nNew lease,\n").await;
    let csrf = a.get(&format!("/admin/import/{id}")).await.csrf();
    a.post(&format!("/admin/import/{id}/start"), &[("_csrf", &csrf)])
        .await;
    batch::run_batch(&app.core, id, false).await.unwrap();
    // The row without a reference gets no earlier reference either.
    let new: Uuid = sqlx::query_scalar("SELECT id FROM documents WHERE title = 'New lease'")
        .fetch_one(&app.core.db)
        .await
        .unwrap();
    let doc = a.get(&format!("/documents/{new}")).await;
    assert_eq!(doc.status, StatusCode::OK);
    assert!(!doc.body.contains("Earlier reference"));
}
