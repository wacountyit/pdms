# Changelog

Notable changes to PDMS, newest first. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/). Add each change under
**[Unreleased]** in the same commit as the change. A release moves them under
its version and date.

Write for county IT administrators: say what changed, what they would notice,
and anything they must do when upgrading. Security fixes say only that a
security problem was fixed and which version to upgrade to (SECURITY.md).

## [Unreleased]

### Upgrading
- **PDMS is now downloaded instead of built on the server.** Move over once,
  after a backup: `git fetch --tags && git checkout v0.1.3 && ./install.sh`.
  Data, settings and secrets stay. From then on, an upgrade is only
  `docker compose pull && docker compose up -d --remove-orphans`.

### Added
- Every upgrade copies the database to `backups/before-upgrade/` first, and
  stops if it can't. The nightly backup is still needed.
- `PDMS_VERSION` in `.env` keeps a server on one version.
- `deploy/verify-images.sh` checks that the downloaded images were signed by
  the PDMS release workflow. The installer does it too when `cosign` is
  installed.

### Changed
- Updated the libraries PDMS uses for random numbers, certificate keys, text
  encoding and recognizing file types. Which files can be uploaded stays the
  same.

## [0.1.2] - 2026-12-23

### Upgrading
- Run `git pull && ./install.sh` as usual, after a backup. It applies three
  database migrations (`0017` to `0019`). Nothing to set up.
- Migration `0017` lets an account have no email address. Existing accounts
  keep theirs.
- Migration `0018` adds two columns to documents for the bulk import.
- Migration `0019` adds the tables for imports started on the Import page.
  Their files wait in a new folder, `storage.import_path` (default
  `data/import`; `/var/lib/pdms/import` in the Docker image), until the import
  finishes. Like the spool, the backup leaves it out. The new `[import]`
  settings limit an import to 2,000 files and 5 GB by default
  (`config/pdms.example.toml`).

### Added
- The first administrator can have no email address. The installer asks for
  one with no default, and `pdms create-admin` takes `--email` as optional; an
  account without one signs in with its username.
- CI checks how `install.sh` creates the first administrator
  (`tools/ci/install-admin-check.sh`).
- **Allow accounts without an email address** (Administration → Microsoft 365
  → Sign-in → Local accounts), off by default. While on, `pdms
  create-local-user` can make a local account without one, and an
  administrator can clear the email of an account that has local sign-in and
  a username.
- `pdms create-local-user`: like `create-admin`, for a local account with no
  role.
- Administration warns on the Users and Email pages when no active
  administrator has an email address.
- Bulk import from the command line:
  - `pdms import template --type <type>` prints the CSV template for a
    document type;
  - `pdms import check --csv <file> --files <folder>` checks a CSV of
    existing documents and their files without importing anything. It lists
    every problem by row and column, and the reminders the documents would
    cause;
  - `pdms import run` imports them, creating nothing if any row has a
    problem. Running it again skips the rows already imported.

  Imported documents keep their number from the earlier system. The document
  page shows it as **Earlier reference**, and search finds it. The admin
  guide's new section "Importing existing documents" covers both ways in.
- **Administration → Import documents**, for global administrators: upload
  the CSV, add the files it names in rounds with a multi-file picker, and see
  the check (problems by row and column, files still missing, the reminders
  the documents would set off) after every change. **Import** runs in the
  background, with the progress shown on the page; an import can be stopped
  and resumed, or cancelled before it starts. Each document is created as the
  administrator who pressed Import, so they need the Create permission in
  each row's department.
- Releases and their images are signed, and a release lists the Rust crates in
  the binary (`pdms.spdx.json`). [docs/RELEASING.md](docs/RELEASING.md) shows
  how to check a signature.
- Pickers show "Name (username)" for an account without an email address, and
  the user search also matches usernames.

### Changed
- A release is published only if CI passed on its commit.
- Updated the encryption, authenticator code, metrics and ZIP libraries, and
  the OCR container to OCRmyPDF 17.15.1. Saved secrets, authenticator apps and
  webhook signatures keep working; new tests check this.
- `pdms create-admin` resets the account with the given username first, then
  by email. A username and an email of two different accounts stop it with
  nothing changed.
- Email notices to an account without an address are recorded as skipped
  ("no email address") instead of failing.
- The installer no longer suggests `admin@<domain>` as the administrator's
  email.

### Fixed
- Filtering the documents list by a yes/no custom field: typing "yes" used to
  show the documents marked **no**. The filter now offers Yes and No, and lists
  the choices of select, user and department fields. An answer it doesn't
  understand is refused. Saved links keep working.

## [0.1.1] - 2026-12-18

The first tagged release.

### Upgrading
- Run `git pull && ./install.sh` as usual, after a backup. Nothing to set up:
  the new settings have defaults, and older `config/pdms.toml` files keep
  working.
- The `worker` container now has a health check; `docker compose ps` shows it
  as `healthy` once it has started.
- JSON log lines written during a web request now include a `span` object
  with the request's `request_id` and `path`. If something parses the logs,
  it sees one new key; nothing was removed.

### Added
- The worker serves its own health check and job metrics on port 9091, inside
  the Compose network only (`http://worker:9091/metrics`). Until now the job
  metrics were lost when the worker ran in its own container. Turn it off with
  `[worker] status_enabled = false`.
- Administrators are notified, in PDMS and by email, when the nightly audit
  log check finds a problem, once for each problem.
- Error pages show a **Reference** to quote to support; the same ID is in the
  server's log lines and in the audit log.
- `[worker] run_timeout_seconds` (default one hour, `0` for no limit): a job
  that runs longer is stopped and tried again later.
- `SECURITY.md`: how to report a security problem privately, what happens
  next, and what is in scope.
- A dependency audit in CI (`.github/workflows/audit.yml`), on every change to
  the dependencies and every Monday.
- Release workflows: pushing a tag such as `v0.1.1` publishes a GitHub release
  with the Linux binary, and the `pdms` and `pdms-ocr` images in the GitHub
  container registry (docs/RELEASING.md). Servers still build from source
  with `./install.sh` for now.
- This changelog.

### Changed
- Updated dependencies, including the libraries that read uploaded PDF and
  Word files, send email, and make secure connections. This fixes security
  problems; upgrading is recommended.
- A long-running job keeps its reservation while it runs, so another worker
  never starts it a second time.
- A job that can never succeed (for example, one about a record that no
  longer exists) stops at once, instead of retrying for about a day.
- Every API error is the JSON `{error, message}` envelope, including a
  malformed query string, a body that isn't JSON, and a wrong method.
- Error pages use the person's own color scheme instead of always dark.
- Retention measured from creation or archiving counts the calendar day in
  your time zone, not in UTC, so a document created in the evening is no
  longer kept one day longer than its policy.
- `.gitignore` and `.dockerignore` keep more kinds of secrets, keys and
  backups out of the repository and the image build.

### Fixed
- Two people completing the same review or renewal task at the same moment
  recorded it twice (two audit entries and two schedule changes). The second
  is now told the task is already finished. Starting and approving a task are
  protected the same way.
- A legal hold placed while someone was deleting the document didn't stop the
  deletion. The deletion now checks again once it has the document locked.
  The "before" values in a retention change's audit entry now always match
  what was replaced.

## Before this changelog

Version 0.1.0 was never tagged. Work up to 2026-10-30 (the original phases 0–5, SharePoint storage, the Entra
ID sync, settings in Administration, the two UI redesigns and viewing documents
in the browser) is recorded in [docs/ROADMAP.md](docs/ROADMAP.md) §0.1 and
[docs/DECISIONS.md](docs/DECISIONS.md).
