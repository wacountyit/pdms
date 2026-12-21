# Bulk import of existing documents: design

- **Date:** 2026-12-21
- **Status:** approved on 2026-12-21, with the owner's answers in §9
  (worked into the sections above it). Recorded as D-125.
- **Item:** sub-project 4, "Bulk import" in ROADMAP §0.3 (§0.5 item 3).
  Commit messages start with `BI:`.
- **Why:** going live means bringing in the documents a department already
  has: hundreds of contracts, agreements and policies, most of them files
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

There are two ways to import. Both use the same CSV (§2), the same checks
and the same import code (§3); they differ only in how the CSV and the
files reach PDMS.

### 1.1 On the server (command line)

This way suits a large import or one done by county IT.

1. **Get the template.** `pdms import template --type <type key>` prints the
   CSV header row for that document type, including its custom fields, and
   a second line describing each column. Open it in Excel. The admin page
   offers the same file as a download.
2. **Fill in one row per document,** and put the files in one folder.
   Subfolders are fine. The `file` column gives each file's path relative to
   that folder.
3. **Copy the CSV and the folder to the server.**
4. **Dry run:** `pdms import check --csv docs.csv --files /srv/import/docs`.
   - It reads every row and every file and creates nothing.
   - It prints each problem with its row number and column, then a summary:
     the number of rows, how many are ready, how many have problems, and how
     many were imported before (§3.5).
   - It also forecasts what happens once the documents are in (§3.6): how
     many would be **Overdue** or **Expired** straight away, and which
     owners would get reminder emails at the next send hour, and how many
     each.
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

### 1.2 In Administration (the Import page)

This way suits a department's import done by a PDMS administrator without
server access. **Administration → Import documents** is for global
administrators only (§9 question 6).

1. **New import.** The administrator uploads the CSV and may choose a
   default type, department and owner (§2). PDMS keeps it as an *import
   batch* in the state **Preparing**, and opens the batch's page.
2. **Add files.** The batch page has **Add files**, a file picker that takes
   many files at once. Large imports are added in several rounds, because
   each round must fit within the upload limit (§9 question 7):
   - the CSV's `file` column is matched to the uploaded file's **name**, and
     any folder part of the path is ignored. Two rows naming different files
     with the same name is a problem: rename one;
   - adding a file with a name the batch already has replaces it;
   - **Remove** takes a file out again.
3. **Check.** The page always shows the latest check, run again after every
   change:
   - a summary as in §1.1 step 4, including the reminder forecast;
   - a table of problems by row and column;
   - the files the CSV needs that haven't been added yet;
   - files added that no row uses;
   - **Download problems** gives them as a CSV.
4. **Import.** **Import N documents** is offered only when nothing is
   missing and there are no problems. It asks for confirmation. Then:
   - the batch becomes **Importing**, and the worker carries it out in the
     background (§3.9);
   - the page shows the progress ("120 of 340") and updates itself every
     few seconds (HTMX polling; without scripts there is a **Refresh** link);
   - closing the page doesn't stop it.
5. **Done.** The batch becomes **Imported**, or **Finished with problems**
   with the failed rows listed (for example a file the virus scanner
   rejected). The staged files are deleted at once; the batch's record stays
   (§3.9). To fix failed rows, the administrator starts a new import with a
   corrected CSV. Rows already imported are skipped (§3.5).
6. **Cancel.** A batch that hasn't started importing can be cancelled, which
   deletes its staged files. One that is importing can be stopped: the
   documents already created stay.

**Administration → Import documents** lists the batches: when, by whom, the
state, and the counts. It is a record, and nothing in the list can be
deleted.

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
- **Size:** at most 5,000 rows and 10 MB per CSV, to keep a check fast. A
  larger set is imported in several CSVs.

| Column | Required | Meaning |
|---|---|---|
| `type` | yes¹ | Document type, by key (`ila`) or name |
| `department` | yes¹ | Department, by code (`HR`) or name |
| `owner` | yes¹ | An active user, by email address or username |
| `title` | yes | 1 to 500 characters, as on the New document page |
| `file` | no | The file. On the server, its path relative to `--files`; on the page, its name. Empty for a document with no file (a paper record) |
| `reference` | no | The document's number or name in the earlier system (§3.5) |
| `description` | no | |
| `status` | no | `Draft`, `Active` (the default) or `Archived` (§3.6) |
| `visibility` | no | `department` (the default), `county-wide` or `restricted` |
| `tags` | no | Tag names separated by `;` |
| `execution_date`, `effective_date`, `last_review_date`, `next_review_date`, `renewal_date`, `expiration_date` | no | Dates |
| `review_interval_months` | no | Overrides the type's review cycle |
| `field:<key>` | as the field says | A custom field. A select field takes the option's value or label; a multi-select separates them with `;`; a user field takes an email address or username; a yes/no field takes `yes`/`no` |

¹ Or given once for the whole file: `--type`, `--department` and `--owner` on
the command line, or the defaults on the New import form. A value in the row
wins. This suits the pilot, where every row has the same department.

## 3. Rules

### 3.1 One row, one document

Each row becomes one document, created by the same code as the New document
page (`documents::create`). It gets the same checks, the same ID numbering,
the same file handling and the same audit events. The file becomes
version 1, "Original file". Later versions are added by hand afterwards, as
for any document.

### 3.2 What the check covers

The dry run, the batch page and the start of a real run check every row
for:

- the columns: known names, required values present, and values in the
  right form;
- lookups: the type, department, owner, tags, select options, and user and
  department fields, and that each is active;
- the document rules in `documents::create`'s validation: required custom
  fields, title length, and the dates;
- the file:
  - on the server, it exists inside `--files` (a path that leads outside the
    folder, such as `../` or an absolute path, is refused); on the page, it
    has been added;
  - it isn't empty;
  - it's within `storage.max_upload_bytes`;
  - its type is one PDMS accepts (the same type check as uploads);
- duplicates:
  - two rows with the same `reference`;
  - two rows with the same file (a warning, not a problem, because one file
    can belong to two records).

Virus scanning runs during the real import, for each file as it is stored,
exactly as for an upload. A file the scanner rejects fails that row only:
the row is reported, the rest go on, and the summary says which rows to fix.
Scanning every file twice would double the time for nothing. On the page,
files are scanned when they are added as well, like any upload, so an
infected file is refused before it is staged.

### 3.3 Who did it

- **On the page,** the import runs as the administrator who pressed
  **Import**, even though the worker carries it out. Their documents show
  "Created by: <name>", and the audit events name them.
- **On the server,** it runs as the system, labelled `cli:import`, like the
  other server commands (`cli:create-admin`). Those documents show
  "Created by: —". `--by <username or email>` records who ran it, in each
  audit event's context and in the start and end events. Only someone with
  shell access to the server can run it, the same boundary as
  `create-admin`.

### 3.4 Audit

Every event goes in the same transaction as its change.

- `import.started`: the batch ID, the CSV's name and SHA-256, the row count,
  and who started it.
- For each document, the usual `document.created` and
  `document.file_uploaded` events, with `import_batch` and the row number
  added to their context.
- `import.finished`: the counts of documents created, skipped as already
  imported, and failed, and whether it was stopped early.

The page also audits the batch itself:

- `import.batch_created`;
- `import.files_added` and `import.file_removed`, with the names, sizes and
  hashes;
- `import.cancelled`.

A dry run, and the check on the page, write no audit events, because they
change nothing.

### 3.5 Running it again is safe

A run can stop partway (SharePoint unreachable, the server restarted,
Ctrl-C, **Stop**). Running it again must not create the documents twice. So
each document records where it came from (§9 question 5):

- **A new column, `documents.import_ref`:**
  - It holds the row's `reference` if there is one, otherwise `file:` plus
    the file's name (or, on the server, its path relative to `--files`).
    A row with neither has no key; the check warns, because such a row would
    be created again by a second run.
  - It is unique among live documents.
  - Before creating a row, the import looks for it. If it finds a document,
    it skips the row and counts it as "imported before".
- **On the document page**, the details show "Earlier reference: …" when it
  came from the `reference` column.
- **In search,** the reference is part of the searchable text, so staff can
  find a contract by its old number.

Editing the CSV between runs is fine: the rows already imported are skipped
by their key, and only the new or fixed ones are created.

### 3.6 Statuses, dates and reminders

- **Statuses** (§9 question 2): `Draft` and `Active` are created as they
  are. `Archived` is created as `Active` and then archived straight away,
  through the normal status change, which is audited. Superseded needs the
  document that replaced it, so it isn't offered. Expired, Overdue and
  Renewal Due follow from the dates.
- **Past dates** are allowed: they are the history of the document. The
  next scheduler run sets **Overdue**, **Renewal Due** or **Expired** from
  them, exactly as it would for a document entered by hand.
- **Reminders** (§9 question 3): nothing is held back for imported
  documents.
  - The planner already skips one-off reminders that are more than
    `notifications.stale_after_days` late (30 by default).
  - But overdue reviews repeat, so an old contract with a review date two
    years ago gives its owner an "overdue" email at the next send hour.
  - The check counts these by owner before anything is created, so the
    department can correct the dates first or know what is coming.

### 3.7 Document IDs

Imported documents get ordinary PDMS IDs (`ILA-2026-000123`): numbered in
the order of the CSV, with the year of the import, as for any new document
(§9 question 4). The earlier system's number is kept in `reference`.

### 3.8 SharePoint

Nothing new. `documents::create` stores the file through
`filestore::put_version_file`, which files it in the SharePoint layout when
SharePoint storage is on, and in PDMS's own file storage otherwise. Graph
throttling is already handled by the client (it waits as `Retry-After`
asks). An import creates one document at a time, so it adds no burst.

### 3.9 Batches, staged files and the worker (the page only)

- **Staged files** are kept in a new directory, `storage.import_path`
  (default `data/import`; `/var/lib/pdms/import` in Docker, on the volume
  the app and worker already share). They are stored under their SHA-256,
  never under the name the browser sent, so a name can't reach outside the
  directory.
- **Limits for each batch:** 2,000 files and 5 GB staged (configurable). A
  larger set goes in several batches.
- **One import runs at a time.** A second batch can be prepared and checked
  while one is importing, but its **Import** waits until the first has
  finished.
- **The worker** runs the batch as a job (`import_batch`) in short runs: one
  run creates documents for up to five minutes, saves its progress, and
  queues the next run. This keeps it within the job time limit, survives a
  worker restart, and lets **Stop** take effect between documents.
  Progress is the batch's counters, which the page reads.
  - Failures that will hit every row (the database or SharePoint
    unreachable) pause the batch and retry with the usual backoff. After
    the last retry it becomes **Stopped**, and the page says why.
  - **Resume** on a stopped batch carries on from where it stopped.
- **Clean-up:** staged files are deleted when the batch finishes or is
  cancelled, and by the nightly maintenance job when a batch has been
  **Preparing** for more than 14 days without a change. The page says so.
  The batch row, its CSV and its results are kept as the record of what was
  imported.

## 4. Code changes

- **`crates/pdms-core/src/import/`** (new module):
  - `csv.rs`: reads the CSV into rows of raw text with their row numbers. It
    uses the `csv` crate, which is new to the workspace (MIT or Unlicense,
    widely used). `cargo audit` covers it in CI like the rest.
  - `check.rs`: turns a raw row into a `PlannedRow` (lookups resolved, a
    `documents::NewDocument` without its file yet, the file's source and the
    import key) or the row's problems, with their columns. It takes a
    `FileSource`: a folder (the command line) or a batch's staged files (the
    page). `documents::create`'s own validation runs here too, through a new
    `documents::validate_new` that does everything `create` checks before
    storing anything.
  - `run.rs`: creates the documents for a list of planned rows, skipping the
    ones imported before. It spools each file (below), calls
    `documents::create`, archives the document if asked, and updates the
    counters. It stops after a time budget so the worker can split the work
    into runs; the command line gives it no budget.
  - `batch.rs`: import batches: create, add and remove files, check,
    start, stop, resume and cancel, with their audit events; the job handler;
    and the clean-up.
  - `template.rs`: the header and description lines for a document type.
  - `report.rs`: the summary and the problems CSV. The reminder forecast
    uses `schedule::latest_trigger` with today's date.
- **Spooling a staged or local file:** `documents::create` takes an
  `Upload`, which holds a `SpooledFile`. The import copies each file into
  the spool directory with `SpoolWriter`, the same path a browser upload
  takes, so the type check, the hash and the size limit behave exactly the
  same. That costs one copy per file, which is acceptable for an import.
- **`documents::create`** gains an optional `import: Option<ImportInfo>`
  (`batch`, `row`, `import_ref`, `by`). It stores `import_ref`, adds the
  audit context, and includes the reference in the search text. Its
  callers outside the import pass `None`.
- **Migrations:**
  - `0018_documents_import_ref.sql`: `documents.import_ref text`, with a
    unique index where it is not null and the document isn't deleted.
  - `0019_import_batches.sql`:
    - `import_batches`: the ID, who created it, when, the state, the CSV's
      name, text and SHA-256, the defaults, the counters, the started and
      finished times, the last error, and the per-row results (JSON);
    - `import_batch_files`: the batch, the name, the SHA-256, the size, and
      when it was added.
- **`crates/pdms/src/main.rs`:** `pdms import template|check|run`, with
  `--csv`, `--files`, `--type`, `--department`, `--owner`, `--by`, and
  `--report` (check only).
- **Web (`crates/pdms-web`):**
  - routes under `/admin/import`, behind the existing admin layer (which
    checks `ManageDirectory`), and each handler also requires the global
    administrator role, so a role that has `ManageDirectory` some other way
    isn't enough:
    - the list and New import;
    - a batch's page, Add files (multipart, using the upload body limit),
      Remove a file;
    - Import, Stop, Resume and Cancel;
    - the progress fragment;
    - the template and the problems CSV;
  - templates following the R2 admin page pattern (R2 spec §5.2);
  - **Import documents** in the admin menu;
  - "Earlier reference" in the document page's details list.
- **Config:** `storage.import_path`, `import.max_batch_files` and
  `import.max_batch_bytes`, in the file only (not on an admin page);
  `config/pdms.example.toml` lists them.
- **Maintenance:** the nightly job also deletes stale staged files (§3.9).

## 5. Permissions and audit

- **The page:**
  - only global administrators (§9 question 6): the admin layer's check,
    plus an explicit check of the global administrator role in every
    handler;
  - their documents are created with their own principal, so
    `documents::create`'s access check applies as for any document they
    create by hand.
- **The command line:** needs shell access to the server (§3.3).
- **Nothing widens access.** Each document's visibility comes from its row,
  and from the moment it exists its access follows the usual rules (D-085,
  D-090). A batch's staged files are reachable only through the batch's
  admin pages; there is no download link for them.
- **Audit:** every created document carries its usual audit events, in the
  same transaction as the document. The batch events are in §3.4.
- **Uploads:** file type checks, size limits and virus scanning are those of
  an upload, applied both when files are added and when they are imported.
- **The pages** follow the Content Security Policy and accessibility rules:
  - no inline scripts or styles; the polling is HTMX attributes;
  - the progress is announced with `role="status"`;
  - one `<h1>` per page;
  - tables have headers.

## 6. Tests

**Core tests** (`crates/pdms-core/tests/import.rs`), against a test database
and a temporary folder:

- **CSV reading:** the byte-order mark; quoted commas and line breaks;
  column names in any case; an unknown column is a problem; both date
  forms; a bad date is a problem; the row and size limits.
- **Lookups:** type by key and by name, department by code and by name,
  owner by email and by username; inactive values are refused; unknown tags
  are refused and never created; select options by value and by label.
- **Defaults:** they fill empty cells, and a row's value wins.
- **Files:** missing, empty, too large, a refused type, and (on the server)
  a path outside `--files` (`../`, or an absolute path) are all problems. A
  row with no file becomes a document without one.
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
- **Time budget:** a run stops after its budget, and the next run carries on
  without creating anything twice.
- **Batches:**
  - the state rules (Import only when the check is clean; one importing at
    a time; Cancel and Stop);
  - files matched by name, a name used twice is a problem, and adding the
    same name replaces the file;
  - staged files are deleted on finish, on cancel, and after 14 days;
  - the job handler runs a batch to the end across several runs.
- **Reminder forecast:** a document with a review date two years ago counts
  as overdue, and its owner is listed.
- **Template:** includes the type's custom fields and not other types'.
- **Search:** finds a document by its earlier reference.

**Web tests** (`crates/pdms-web/tests/import.rs`):

- only global administrators reach the pages: a department administrator
  and a plain user are refused;
- a batch from New import through Add files, the check table, Import (the
  job run in the test) and the finished page;
- Import isn't offered while there are problems or missing files, and a
  forced post is refused;
- the progress fragment;
- the problems CSV and the template download;
- the audit events;
- "Earlier reference" on the document page;
- `csp_guard` covers the new templates.

SharePoint uploads are already covered by the P3 tests; the import calls the
same code.

## 7. Documentation

- **ADMIN_GUIDE:** a new "Importing existing documents" section in §4. It
  covers:
  - preparing the CSV, with the column table from §2, and the template;
  - the Import page: rounds of files, the check, importing, stopping, and
    clean-up;
  - the command line: the dry run, the import, and Docker;
  - running it again;
  - what to expect from reminders afterwards.

  The pilot row in ROADMAP §2 links to it. §13 (the configuration
  reference) gets the new settings.
- **ARCHITECTURE:** the `pdms import` commands in the command table, the
  `import` module, the `import_batch` job, and the new tables.
- **CHANGELOG** [Unreleased]: Added.
- **DECISIONS:** D-125 records the answers in §9.
- **ROADMAP:** status in §0.3, §0.5, §0.6 and §0.1a as the work moves;
  remove the gap in §4 ("No bulk import tool") when done.

## 8. Phases (the plan will detail them)

1. **Read and check:** the `csv` crate, CSV reading, lookups, the column
   rules, `documents::validate_new`, the reminder forecast,
   `pdms import template` and `pdms import check`. Nothing is written to
   the database yet, so this can be pushed and tried on real spreadsheets
   early.
2. **Import from the command line:** migration `0018`, the `import`
   argument to `documents::create`, spooling, `pdms import run`, the audit
   events, and running it again.
3. **Batches and the worker:** migration `0019`, staged files, the batch
   rules and their audit events, the `import_batch` job with its time
   budget, and the clean-up. Core only, tested without pages.
4. **The Import page:** the routes, templates and admin menu entry, and
   the web tests.
5. **Show and document:** "Earlier reference" on the document page and in
   search, the ADMIN_GUIDE section, the other docs, D-125, and ROADMAP.

## 9. Questions for the owner

### Answered (2026-12-21)

1. **Where it runs:** on the command line **and** on a page in
   Administration (§1.2, §3.9).
2. **Statuses on import:** Draft, Active and Archived (§3.6).
3. **Reminders for imported documents:** no special rule; the check
   forecasts them (§3.6).
4. **Document IDs:** the year of the import, like any new document (§3.7).
5. **Earlier reference:** kept, shown on the document page and searchable,
   and used to make running again safe (§3.5). Taken as yes with the
   others; the question wasn't asked on its own, so say if not.

6. **Who may use the Import page:** global administrators only. The admin
   layer's check, plus an explicit check of the global administrator role
   (§5).
7. **How files reach the page:** a multi-file picker, in rounds that each
   fit the upload limit, matched to rows by file name (§1.2). No zip files.
8. **Limits:** as proposed. Up to 2,000 files and 5 GB staged for each
   batch, and up to 5,000 rows and 10 MB for each CSV. One import runs at a
   time. Staged files are deleted 14 days after a batch was last changed, if
   it never started (§2, §3.9).
