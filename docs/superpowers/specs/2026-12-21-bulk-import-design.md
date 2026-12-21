# Bulk import of existing documents: design

- **Date:** 2026-12-21
- **Status:** draft, waiting for the owner. The questions are in §9; each
  has a recommendation, and the sections above assume it.
- **Item:** sub-project 4, "Bulk import" in ROADMAP §0.3 (§0.5 item 3).
  Commit messages start with `BI:`.
- **Why:** going live means bringing in the documents a department already
  has: hundreds of contracts, agreements and policies, most of them as files
  in a shared drive. Today they can only be entered one at a time, on the
  New document page or through the API, and the API takes no file. The
  pilot (ROADMAP §2) starts with one department's current documents. A few
  dozen could be typed in by hand; hundreds can't, and typing them would
  bring in mistakes.
- **What the ROADMAP asks for (§5 "Next" item 1):** a CSV of document
  details plus a folder of files, a dry run that reports problems before
  anything is created, and an audit entry for each document. Files go into
  the SharePoint layout when SharePoint storage is on.

## 1. What an administrator does

1. **Get the template.** `pdms import template --type <type key>` prints the
   CSV header row for that document type, including its custom fields, and
   a second line describing each column. Open it in Excel.
2. **Fill in one row per document,** and put the files in one folder.
   Subfolders are fine. The `file` column gives each file's path relative to
   that folder.
3. **Copy the CSV and the folder to the server.**
4. **Dry run:** `pdms import check --csv docs.csv --files /srv/import/docs`.
   - It reads every row and every file and creates nothing.
   - It prints each problem with its row number and column, then a summary:
     the number of rows, how many are ready, how many have problems, and how
     many were imported before (§3.5).
   - It also lists what would happen once the documents are in, so there are
     no surprises: how many would be **Overdue** or **Expired** straight
     away, and how many owners would get reminder emails at the next send
     hour (§3.6).
   - `--report problems.csv` also writes the problems to a CSV, to send back
     to whoever filled in the sheet.
5. **Import:** `pdms import run --csv docs.csv --files /srv/import/docs`.
   - It checks everything again, as the dry run does. If any row has a
     problem, it stops before creating anything.
   - It then creates the documents one at a time and prints progress
     (`120 of 340`).
   - If it stops partway, for example because SharePoint is unreachable, the
     documents already created stay. Running the same command again skips
     them and carries on (§3.5).
6. **In Docker,** the folder has to be visible inside the container:
   `docker compose run --rm -v /srv/import:/import:ro app import check --csv /import/docs.csv --files /import/docs`.
   ADMIN_GUIDE gives the full commands.

There is no admin page for imports (§9 question 1). Imports happen a few
times, around go-live, and are run by county IT, who have the server.

## 2. The CSV

- **Format:**
  - UTF-8, with or without the byte-order mark Excel adds;
  - comma-separated, with a header row;
  - quoted fields may contain commas and line breaks.
  - Column names aren't case-sensitive. An unknown column is a problem, not
    ignored, so a misspelt column can't drop data silently.
- **Dates:** `YYYY-MM-DD`, or `M/D/YYYY` as Excel writes them in the US.
  Anything else is a problem; a date is never guessed.
- **Values are looked up, never created.** A type, department, owner or tag
  that PDMS doesn't have is a problem. Set them up first in Administration.

| Column | Required | Meaning |
|---|---|---|
| `type` | yes¹ | Document type, by key (`ila`) or name |
| `department` | yes¹ | Department, by code (`HR`) or name |
| `owner` | yes¹ | An active user, by email address or username |
| `title` | yes | 1 to 500 characters, as on the New document page |
| `file` | no | Path of the file, relative to `--files`. Empty for a document with no file (a paper record) |
| `reference` | no | The document's number or name in the earlier system (§3.5) |
| `description` | no | |
| `status` | no | `Draft`, `Active` (the default) or `Archived` (§9 question 2) |
| `visibility` | no | `department` (the default), `county-wide` or `restricted` |
| `tags` | no | Tag names separated by `;` |
| `execution_date`, `effective_date`, `last_review_date`, `next_review_date`, `renewal_date`, `expiration_date` | no | Dates |
| `review_interval_months` | no | Overrides the type's review cycle |
| `field:<key>` | as the field says | A custom field. A select field takes the option's value or label; a multi-select separates them with `;`; a user field takes an email address or username; a yes/no field takes `yes`/`no` |

¹ Or given once for the whole file on the command line: `--type`,
`--department`, `--owner`. A value in the row wins. This suits the pilot,
where every row has the same department.

## 3. Rules

### 3.1 One row, one document

Each row becomes one document, created by the same code as the New document
page (`documents::create`). It gets the same checks, the same ID numbering,
the same file handling and the same audit events. The file becomes
version 1, "Original file". Later versions are added by hand afterwards, as
for any document.

### 3.2 What the check covers

The dry run and the start of a real run check every row for:

- the columns: known names, required values present, and values in the
  right form;
- lookups: the type, department, owner, tags, select options, and user and
  department fields, and that each is active;
- the document rules in `documents::create`'s validation: required custom
  fields, title length, and the dates;
- the file:
  - it exists inside `--files` (a path that leads outside the folder, such
    as `../`, is refused);
  - it isn't empty;
  - it's within `storage.max_upload_bytes`;
  - its type is one PDMS accepts (the same type check as uploads);
- duplicates:
  - two rows with the same `reference`;
  - two rows with the same file (a warning, not a problem, because one file
    can belong to two records).

Virus scanning runs during the real import, for each file as it is stored,
exactly as for an upload. A file the scanner rejects stops that row only:
the row is reported, the rest go on, and the summary says which rows to fix.
Scanning every file twice would double the time for nothing.

### 3.3 Who did it

- The import runs as the system, labelled `cli:import`, like the other
  server commands (`cli:create-admin`). Its documents show "Created by: —".
- `--by <username or email>` records the administrator who ran it: their
  name goes into each audit event's context, and the start and end events.
- System actors are allowed everything, so the import doesn't depend on the
  operator's department grants. That's acceptable because only someone with
  shell access to the server can run it, as with `create-admin`.

### 3.4 Audit

Every event goes in the same transaction as its change:

- `import.started`: the CSV's name and SHA-256, the row count, `--by`;
- for each document, the usual `document.created` and
  `document.file_uploaded` events, with `import_batch` (a new ID for the
  run) and the row number added to their context;
- `import.finished`: counts of documents created, skipped as already
  imported, and failed, plus whether it stopped early.

The dry run writes no audit events, because it changes nothing.

### 3.5 Running it again is safe

A run can stop partway (SharePoint unreachable, the server restarted,
Ctrl-C). Running it again must not create the documents twice. So each
document records where it came from:

- **A new column, `documents.import_ref`** (migration `0018`; §9
  question 5):
  - It holds the row's `reference` if there is one, otherwise `file:` plus
    the file's path relative to `--files`. Rows with neither are refused
    when the file is run again (they have no key), so the dry run warns
    about them.
  - It's unique among live documents.
  - Before creating a row, the import looks for it. If it finds a document,
    it skips the row and counts it as "imported before".
- **On the document page**, the details show "Earlier reference: …" when it
  came from the `reference` column.
- **In search,** the reference is added to the searchable text, so staff can
  find a contract by its old number.

Editing the CSV between runs is fine: the rows already imported are skipped
by their key, and only the new or fixed ones are created.

### 3.6 Statuses, dates and reminders

- `Draft` and `Active` are created as they are.
- `Archived` is created as `Active` and then archived straight away, through
  the normal status change, which is audited (§9 question 2).
- Past dates are allowed: they are the history of the document. The next
  scheduler run sets **Overdue**, **Renewal Due** or **Expired** from them,
  exactly as it would for a document entered by hand.
- **Reminders:** the planner already skips one-off reminders more than
  `notifications.stale_after_days` late (30 by default). But overdue reviews
  repeat, so an old contract with a review date two years ago gives its
  owner an "overdue" email at the next send hour. That is right for a
  document entered by hand. For three hundred at once it could be a wave.
  The dry run counts these, by owner, before anything is created, so the
  department can fix the dates or know what is coming. Nothing is held back
  (§9 question 3).

### 3.7 Document IDs

Imported documents get ordinary PDMS IDs (`ILA-2026-000123`), numbered in
the order of the CSV, with the year of the import, as for any new document.
The earlier system's number is kept in `reference` (§9 question 4).

### 3.8 SharePoint

Nothing new. `documents::create` stores the file through
`filestore::put_version_file`, which files it in the SharePoint layout when
SharePoint storage is on, and in PDMS's own file storage otherwise. Graph
throttling is already handled by the client (it waits as `Retry-After`
asks). The import runs one document at a time, so it adds no burst.

## 4. Code changes

- **`crates/pdms-core/src/import/`** (new module):
  - `csv.rs`: reads the CSV into rows of raw text with their row numbers. It
    uses the `csv` crate, which is new to the workspace (MIT or Unlicense,
    maintained, no unsafe dependencies of note). It runs `cargo audit`
    in CI like the rest.
  - `check.rs`: turns a raw row into a `PlannedRow`: lookups resolved, a
    `documents::NewDocument` without its file yet, the file's path, and the
    import key. Or it returns the row's problems, with their columns.
    `documents::create`'s own validation runs here too, through a new
    `documents::validate_new` that does everything `create` checks before
    storing anything.
  - `run.rs`: the real import. It checks every row; if all are fine, it
    writes `import.started`, then for each row: skip it if it was imported
    before, spool the file (§4 below), call `documents::create`, and archive
    it if asked. Finally it writes `import.finished`. A row's failure is
    recorded and the run goes on, except failures that will hit every row
    (the database or SharePoint unreachable), which stop it.
  - `template.rs`: the header and description lines for a document type.
  - `report.rs`: the summary and the problems CSV; the reminder forecast uses
    `schedule::latest_trigger` with today's date.
- **Spooling a local file:** `documents::create` takes an `Upload`, which
  holds a `SpooledFile`. The import copies each file into the spool
  directory with `SpoolWriter`, the same path a browser upload takes, so the
  type check, the hash and the size limit behave exactly the same. That
  costs one copy per file, which is acceptable for a one-off import.
- **`documents::create`** gains an optional `import: Option<ImportInfo>`
  (`batch`, `row`, `import_ref`, `by`). It stores `import_ref`, adds the
  audit context, and includes the reference in the search text. Its
  callers outside the import pass `None`.
- **Migration `0018_documents_import_ref.sql`:** `import_ref text` with a
  unique index where it is not null and the document isn't deleted.
- **`crates/pdms/src/main.rs`:** `pdms import template|check|run`, with
  `--csv`, `--files`, `--type`, `--department`, `--owner`, `--by`, and
  `--report` (check only).
- **Document page:** "Earlier reference" in the details list when it is set.
- **No web pages, routes or settings.**

## 5. Permissions and audit

- Only someone with shell access to the server can import (§3.3), the same
  boundary as `create-admin`. Nothing widens access: each document's
  visibility comes from its row, and its access follows the usual rules
  (D-085, D-090) from the moment it exists.
- Every created document carries its usual audit events, in the same
  transaction as the document (§3.4).
- File type checks, size limits and virus scanning are those of an upload.

## 6. Tests

Core tests (`crates/pdms-core/tests/import.rs`), against a test database
and a temporary folder:

- **CSV reading:** the byte-order mark; quoted commas and line breaks;
  column names in any case; an unknown column is a problem; both date
  forms; a bad date is a problem.
- **Lookups:** type by key and by name, department by code and by name,
  owner by email and by username; inactive values are refused; unknown tags
  are refused and never created; select options by value and by label.
- **Command-line defaults:** they fill empty cells, and a row's value wins.
- **Files:** missing, empty, too large, a refused type, and a path outside
  `--files` (`../`, or an absolute path) are all problems; a row with no file
  becomes a document without one.
- **Dry run:** creates nothing, writes no audit events, and reports every
  problem with its row and column.
- **Real run:**
  - one problem anywhere stops it before anything is created;
  - otherwise every row becomes a document with the right fields, file,
    status and visibility, and `Archived` rows end up archived;
  - the audit events carry the batch and row; `import.started` and
    `import.finished` are written.
- **Running again:** nothing is duplicated; an edited CSV creates only the
  new rows; duplicate references within one CSV are a problem.
- **Failure partway:** a virus-scanner rejection (with a test scanner) fails
  that row only; the others are created and the summary names the row.
- **Reminder forecast:** a document with a review date two years ago counts
  as overdue, and its owner is listed.
- **Template:** includes the type's custom fields and not other types'.
- **Search:** finds a document by its earlier reference.

One web test checks that the document page shows "Earlier reference".
SharePoint uploads are already covered by the P3 tests; the import calls
the same code.

## 7. Documentation

- **ADMIN_GUIDE:** a new "Importing existing documents" section, in §4 or
  §12. It covers preparing the CSV (with the column table from §2), the
  template, the dry run, the import, Docker, running it again, and what to
  expect from reminders afterwards. The pilot row in ROADMAP §2 links to it.
- **ARCHITECTURE:** the `pdms import` commands in the command table, and
  the `import` module.
- **CHANGELOG** [Unreleased]: Added.
- **DECISIONS:** D-125 records the choices in §9 once answered.
- **ROADMAP:** status in §0.3, §0.5, §0.6 and §0.1a as the work moves;
  remove the gap in §4 ("No bulk import tool") when done.

## 8. Phases (the plan will detail them)

1. **Read and check:** the `csv` crate, CSV reading, lookups, the column
   rules, `documents::validate_new`, `pdms import template` and
   `pdms import check`. Nothing is written to the database yet, so this can
   be pushed and tried on real spreadsheets early.
2. **Import:** migration `0018`, the `import` argument to
   `documents::create`, spooling, `pdms import run`, the audit events,
   running again, and the reminder forecast in the dry run.
3. **Show and document:** "Earlier reference" on the document page and in
   search, the ADMIN_GUIDE section, the other docs, D-125, and ROADMAP.

## 9. Questions for the owner

1. **Where it runs.** Command line only (`pdms import check|run` on the
   server), or also a page in Administration where an administrator uploads
   the CSV and a zip of the files?
   - **Recommendation: command line only.** Imports happen a few times, run
     by county IT. A page needs a large upload, a background job with
     progress, and a way to resume, which is several times the work. It
     can be added later on top of the same core code.
2. **Statuses on import.** Which statuses may the CSV set?
   - **Recommendation: Draft, Active, and Archived.** Archived lets old
     records come in for the record without showing as current.
     Superseded needs the document that replaced it, and Expired, Overdue
     and Renewal Due follow from the dates, so those three are not offered.
3. **Reminders for imported documents.** Old documents with past review
   dates give their owners "overdue" emails at the next send hour.
   - **Recommendation: no special rule.** The dry run shows how many, and
     for whom, before anything is created, so the department can correct
     the dates first. A quiet period after import could hide documents that
     really are overdue.
   - **Alternative:** an `--no-reminders-until <date>` option that holds
     back reminders for the imported documents until that date.
4. **Document IDs.** The year in an imported document's ID.
   - **Recommendation: the year of the import, like any new document.** The
     ID is PDMS's number, not a date, and the earlier number is kept as
     "Earlier reference".
   - **Alternative:** the year of the effective date (or execution date),
     so a 2019 contract reads `CON-2019-000412`.
5. **Earlier reference.** Keep each document's number from the earlier
   system (a new column, shown on the document page and searchable), which
   also lets a stopped import be run again safely?
   - **Recommendation: yes.** Without a stored key, running an import twice
     would create everything twice, and the old numbers are what staff will
     search for at first.
