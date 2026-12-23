<div align="center">
  <img src="crates/pdms-web/static/icon.svg" width="96" alt="PDMS icon">

  # PDMS

  [![CI](https://github.com/wacountyit/pdms/actions/workflows/ci.yml/badge.svg)](https://github.com/wacountyit/pdms/actions/workflows/ci.yml)
  [![Release](https://img.shields.io/github/v/release/wacountyit/pdms?include_prereleases)](https://github.com/wacountyit/pdms/releases)
  ![Status: pre-1.0](https://img.shields.io/badge/status-pre--1.0-orange)
  [![License: AGPL-3.0](https://img.shields.io/badge/license-AGPL--3.0-green)](LICENSE)
</div>

**A self-hosted system of record for policies, contracts, interlocal agreements and board appointments.**
PDMS keeps the files, reminds the right people before a date passes, controls who can see what,
and records every change.

One Rust binary, a PostgreSQL database and Docker Compose. No separate frontend to build.

## Highlights

**Documents**
- Every version kept, with your own document types, custom fields and tags.
- Full-text search, including inside PDF and Word files, and scans with the optional OCR container.
- Files stored on the server, in S3-compatible storage, or in a SharePoint library.
- Bulk import of existing documents from a CSV and their files.

**Dates and reminders**
- Review, renewal and expiration dates set each document's status and create tasks.
- Reminders by email and in the app, a shared calendar, and calendar subscriptions.

**Approvals and boards**
- Reviewers, legal counsel and approvers in order. Nobody can approve their own submission.
- Signature tracking.
- Boards, seats and terms, with requirement checklists and reminders before a term ends.

**Records and security**
- Department, County-wide or Restricted visibility, plus sharing with people, groups and roles.
- Retention policies, legal holds, and records request packages with checksums.
- A tamper-evident audit log.
- Microsoft Entra ID single sign-on and user sync, plus a local emergency administrator.
- CSV reports, a REST API and signed webhooks.

PDMS is in testing and not yet in production. See the [roadmap](docs/ROADMAP.md#0-where-things-stand)
and [known gaps](docs/ROADMAP.md#4-known-gaps-honest-list).

## Install

You need Linux with Docker Engine, the Docker Compose plugin, and `openssl`.

```sh
git clone --branch v0.1.2 https://github.com/wacountyit/pdms.git
cd pdms
./install.sh
```

The installer asks about HTTPS, the name, the time zone, and the optional OCR and virus-scanning
containers. It generates the secrets, starts everything, and creates the first administrator. The
password and authenticator secret are shown once, so save them.

**Then:**
1. Sign in and set up Microsoft sign-in, email and [SharePoint](docs/SHAREPOINT_SETUP.md) under
   **Administration**. Each has a page with a test.
2. Add departments, users and roles ([admin guide](docs/ADMIN_GUIDE.md#3-users-departments-and-access)).
3. [Schedule backups](docs/BACKUP.md).
4. Work through the [go-live checklist](docs/ROADMAP.md#3-go-live-checklist).

**Upgrade** when a new release is out (from 0.1.3 on; [details](docs/ADMIN_GUIDE.md#upgrading)):

```sh
docker compose pull && docker compose up -d --remove-orphans
```

This backs up the database first. To change one part later, or to install unattended, see
`./install.sh --help`.

## Documentation

| Read this | For |
| --- | --- |
| [docs/ADMIN_GUIDE.md](docs/ADMIN_GUIDE.md) | Every feature, setup and daily operation |
| [docs/SHAREPOINT_SETUP.md](docs/SHAREPOINT_SETUP.md) | Storing files in SharePoint |
| [docs/BACKUP.md](docs/BACKUP.md) | Backups, restores and integrity checks |
| [SECURITY.md](SECURITY.md) | How PDMS protects itself, and reporting a vulnerability |
| [CHANGELOG.md](CHANGELOG.md) | What changed in each version |
| [docs/ROADMAP.md](docs/ROADMAP.md) | Status, testing plan, pilot, go-live and what's next |
| [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) | How it's built, and the security model |
| [docs/DECISIONS.md](docs/DECISIONS.md) | What was decided, and why |
| [CONTRIBUTING.md](CONTRIBUTING.md) | Running from source, tests, and code layout |
| [docs/RELEASING.md](docs/RELEASING.md) | How a release is made |

The API reference is at `/api/docs` on a running server.

## License

[AGPL-3.0-or-later](LICENSE), Copyright (C) 2026 PDMS contributors. If you run PDMS for others over
a network, you must offer them the source of the version you run, including your changes. Every page
links to it; set `[org] source_url` to the repository you publish (the installer asks).

Third-party components keep their own licenses: the Rust crates in `Cargo.lock` (MIT, Apache-2.0,
BSD, ISC and similar), the assets in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md), and the
container images used alongside PDMS (PostgreSQL, Caddy, ClamAV, OCRmyPDF/Tesseract/Ghostscript).
