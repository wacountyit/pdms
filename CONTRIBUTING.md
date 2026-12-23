# Contributing to PDMS

How to set up, test and find your way around the code. Read
[CLAUDE.md](CLAUDE.md) too: it has the rules every change follows (this is a
public repository), how to claim work, and the checks to run before you push.
What to work on next is in [docs/ROADMAP.md §0](docs/ROADMAP.md#0-where-things-stand).

## Develop

You need Rust 1.90 or later, Docker, and `sqlx-cli` for migrations and the
SQLx offline data (the install command is in [CLAUDE.md](CLAUDE.md),
"Commands").

```sh
# Postgres for development and SQLx compile-time query checks
docker run -d --name pdms-dev-db -p 127.0.0.1:55432:5432 -e POSTGRES_PASSWORD=devsuper postgres:15-alpine
docker exec -i pdms-dev-db psql -U postgres -v owner_password=devowner -v app_password=devapp < deploy/postgres/00_roles.sql

export DATABASE_URL=postgres://pdms_owner:devowner@127.0.0.1:55432/pdms     # SQLx macros
export PDMS_DATABASE__URL=postgres://pdms_app:devapp@127.0.0.1:55432/pdms   # the app
export PDMS_DATABASE__OWNER_URL=$DATABASE_URL                                # migrations
export SQLX_OFFLINE=true   # the database is still empty, so build from the committed .sqlx/ data
export PDMS_SECRET_KEY=$(cargo run -q -p pdms -- gen-secret)
export PDMS_SERVER__SECURE_COOKIES=false PDMS_LOG__FORMAT=pretty
export PDMS_STORAGE__LOCAL_PATH=data/blobs PDMS_STORAGE__SPOOL_PATH=data/spool
export PDMS_EMAIL__TRANSPORT=file PDMS_EMAIL__FILE_DIR=data/mail   # reminder emails as .eml files

cargo run -p pdms -- migrate
unset SQLX_OFFLINE         # from now on the SQLx macros check queries against the database
cargo run -p pdms -- seed-demo                     # optional demo data
PDMS_AUTH__LOCAL__REQUIRE_TOTP=false cargo run -p pdms -- serve --with-worker
```

The demo includes sample documents: an interlocal agreement with its 2013 original
and 2014 amendment (signed by the presiding officer, waiting on the partner), a
contract, policies (one Restricted, one County-wide), a grant agreement, and an equipment inspection
contract in review waiting for legal counsel. Three boards show an overdue
reappointment decision, a holdover, a vacancy, and appointment history.
Demo users (password `demo-password-change-me`): `admin@example.org`,
`alice@example.org` (department head), `bob@example.org` (read-only default),
`carol@example.org` (legal counsel), `dana@example.org` (records officer),
`erin@example.org` (auditor), `jordan@example.org` (presiding officer, approves
everywhere), `gus@example.org` (operations engineer, reviewer), `frank@example.org`
(appointments clerk).

**The whole thing in Docker, from source:** run `./install.sh` on `main`. On
anything but a release tag it builds the images (`pdms:source`) instead of
downloading them; `PDMS_INSTALL_IMAGES=source` does so on a tag too. To
rebuild after a change, run it again. Don't use `docker compose pull` there.

## Tests

```sh
cargo test --workspace          # needs Docker: tests start Postgres and a mock OIDC IdP
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo fmt --all --check
```

By default each test binary starts one throwaway `postgres:15-alpine`
container (labeled `pdms.testkit=postgres`). A small watcher removes it a few
seconds after the test process exits, even if the run is interrupted, so
containers do not pile up.

For local runs you can skip containers entirely and use the dev database
server. Each test still gets its own fresh database, named after the test
process, and those of finished runs are dropped the next time tests start.
Your `pdms` database is never touched:

```sh
export PDMS_TEST_DATABASE_URL=postgres://postgres:devsuper@127.0.0.1:55432/postgres
export PDMS_TEST_OWNER_PASSWORD=devowner PDMS_TEST_APP_PASSWORD=devapp   # the dev roles' passwords
cargo test --workspace
```

To remove anything left by older versions of the test kit:
`docker ps -aq --filter label=org.testcontainers.managed-by=testcontainers --filter ancestor=postgres:15-alpine | xargs -r docker rm -f`.

Tests also start SeaweedFS (S3 API), Mailpit (SMTP), and a mock OIDC provider;
those containers are removed when each test finishes. A real OCR test is opt-in too: `docker build -t pdms-ocr:test deploy/ocr`, then
`cargo test -p pdms-core --test phase5 -- --ignored`. A real ClamAV test is opt-in:
`cargo test -p pdms-storage --test clamav -- --ignored`. SharePoint storage is
tested against an in-process mock of Microsoft Graph; a round trip against a
real SharePoint test site is opt-in (the three `live_` tests in
`crates/pdms-core/tests/sharepoint.rs`; `live_sharepoint_round_trip` lists the
variables they need).

After changing any `sqlx::query!` or a migration, refresh the offline metadata
(CI checks it): `cargo sqlx prepare --workspace -- --all-targets`.

## Layout

```
crates/pdms-authz    authorization engine (pure) + SQL predicate
crates/pdms-audit    audit events, canonical hashing, chain verification
crates/pdms-core     config, auth, directory, grants, documents, notifications, calendar,
                     workflow, signatures, appointments, comments, ocr (text and date
                     suggestions), exports, reports, API tokens, activity (the
                     dashboard feed),
                     integrations (webhooks, providers, audit forwarding), integrity, jobs,
                     graph (Microsoft Graph client), sharepoint (document files in a
                     SharePoint library: layout, uploads, verified reads, the mirror job)
crates/pdms-storage  blob storage (local, S3), upload spooling, type sniffing, ClamAV
crates/pdms-web      HTTP routes (including the REST API and OpenAPI), middleware, templates
crates/pdms          the `pdms` binary (serve, worker, migrate, create-admin,
                     create-local-user, verify-audit, verify-integrity, ...)
crates/pdms-testkit  disposable test databases
migrations/          SQL migrations
deploy/              database bootstrap, reverse-proxy samples, backup and restore scripts,
                     the OCR sidecar (deploy/ocr)
docs/                ARCHITECTURE, DECISIONS, ADMIN_GUIDE, BACKUP, SHAREPOINT_SETUP, ROADMAP;
                     superpowers/specs (designs)
                     and superpowers/plans (implementation plans)
tools/               developer tools (ui-screenshots: page screenshots for UI work)
```
