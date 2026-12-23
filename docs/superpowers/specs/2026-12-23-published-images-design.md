# Installing and upgrading from published images: design

- **Date:** 2026-12-23, revised the same day with the owner's answers (§8)
- **Status:** approved 2026-12-23.
- **Item:** "Published release images" in ROADMAP §0.3. Commit messages start
  with `PI:`.
- **Decided already:** releases are published as images (D-119 item 4). The
  release workflows are built (D-123, D-126), and the images are public.
- **Why:** today every server builds PDMS from source. That takes several
  minutes, needs more memory and disk than running PDMS does, and means the
  server runs something slightly different from what CI tested and signed.

## 1. What changes for an administrator

1. **Upgrading** is these two commands, in the install directory, when a new
   release is out:

   ```sh
   docker compose pull && docker compose up -d --remove-orphans
   ```

   They download the newest release, back up the database, apply its
   migrations and restart PDMS. There is no `git` step and no installer run.
2. **A new install** downloads the images instead of building them:

   ```sh
   git clone --branch v0.1.3 https://github.com/wacountyit/pdms.git
   cd pdms
   ./install.sh
   ```

3. **Nothing upgrades by itself.** Only `docker compose pull` fetches a new
   version. A restart or a reboot stays on the one already downloaded.
4. **Building from source is for developers only.** The installer does it on a
   checkout that isn't a release tag, such as `main`, or with
   `PDMS_INSTALL_IMAGES=source`. The administrator guides don't offer it.

## 2. Which version a server gets

```yaml
x-pdms: &pdms
  image: ${PDMS_IMAGE:-ghcr.io/wacountyit/pdms:${PDMS_VERSION:-latest}}
# ...
  ocr:
    image: ${PDMS_OCR_IMAGE:-ghcr.io/wacountyit/pdms-ocr:${PDMS_VERSION:-latest}}
```

- By default a server follows `latest`, which the release workflow moves to
  each new release. This changes D-119, which had the installer pin a version:
  with a pin, the two commands in §1 would never find a new release.
- `PDMS_VERSION=0.1.3` in `.env` holds a server on one version, for going back
  (§5) or for waiting. Removing the line follows releases again.
- `latest` must therefore always be safe to install. A bad release is
  corrected by publishing the next one (RELEASING.md).

## 3. The backup before every upgrade

A new one-shot service, `backup`, runs before `migrate`, which already runs
before the app and worker.

- It runs `pg_dump` from the PostgreSQL image already in use, and writes
  `backups/before-upgrade/<UTC time>-schema<N>/` in the layout
  `deploy/backup/pdms-restore.sh` reads.
- **If the backup fails, the upgrade stops** and the database isn't touched.
- It covers the database only. An upgrade doesn't change stored files, and the
  nightly `pdms-backup.sh` covers files, settings and secrets. That nightly
  backup is still needed: these copies are on the same server.
- It keeps the newest copy for each of the last five database versions, and
  removes only copies it made itself. Keeping simply the newest five would let
  a few restarts push out the copy from before the upgrade.
- It does nothing on a new install, where there is no data yet.
- It also runs when `docker compose up -d` is used without a new version.
- `PDMS_UPGRADE_BACKUP=no` in `.env` turns it off.

**Tried with Docker Compose on 2026-12-23**, using stand-in services: the
order holds, and a failed backup or migration leaves the new app not started.
PDMS is then **down until someone acts**, because Compose has already removed
the old app container. The guide says how to see the reason
(`docker compose logs backup migrate`) and how to go back (§5).

## 4. When a release needs new setup files

`docker compose pull` updates the images but not `docker-compose.yml`,
`install.sh` or the backup scripts. Most releases don't need those changed.
For one that does:

- `docker-compose.yml` carries a setup number, passed to `pdms migrate` as
  `SETUP_REVISION`. It goes up only when an older file would no longer
  work.
- `pdms migrate` stops **before changing the database** if the number is lower
  than this version needs. It prints what to run:

  ```sh
  git fetch --tags && git checkout v0.1.7 && ./install.sh
  ```

- The changelog's "Upgrading" section says so too.
- New options must have a default that works without the installer, so this
  stays rare.

## 5. Going back a version

- **No migration in between:** set `PDMS_VERSION` to the older version in
  `.env` and run the two commands in §1.
- **With a migration:** the older version's `migrate` refuses a database that
  is ahead of it. Set `PDMS_VERSION`, then restore the copy made before the
  upgrade with `deploy/backup/pdms-restore.sh`. Anything entered since the
  upgrade is lost.

The changelog says which releases have migrations.

## 6. The installer

| Checkout | What it does |
|---|---|
| A release tag | Downloads the images. Removes source image names a developer build left in `.env` |
| Anything else | Builds, as `pdms:source` and `pdms-ocr:source`, so a local build can't pass for a release |

- It says which it is doing before it starts.
- An image name set by hand (such as a private registry) is kept and pulled.
- If the download fails, it stops and says why. It doesn't build instead.
- **Existing servers** built from `main` check out a release tag at least as
  new as what they run, and run `./install.sh` once. Their data, secrets and
  settings stay. From then on they use the two commands.

## 7. Signatures

- Each image is signed by the release workflow (D-126).
- When `cosign` is installed, the installer checks the images it downloaded
  and stops if the check fails. Without `cosign`, it says they were not
  checked and goes on.
- **`docker compose pull` can't check signatures itself.** For upgrades, a new
  script does it, as an optional step between the two commands:

  ```sh
  docker compose pull
  deploy/verify-images.sh
  docker compose up -d --remove-orphans
  ```

- Images come over HTTPS from `ghcr.io` and
  `pkg-containers.githubusercontent.com`, which the server must be able to
  reach.
- `docker compose pull` also refreshes PostgreSQL 16, Caddy and ClamAV within
  the versions `docker-compose.yml` names, which brings in their fixes.

## 8. The owner's answers (2026-12-23)

1. **Back up before every upgrade:** yes.
2. **Check signatures:** yes, once `cosign` is installed; it isn't required.
3. **Building from source:** for developers only. Everyone else runs only
   `docker compose pull && docker compose up -d --remove-orphans` when a new
   release is available.

Answer 3 replaced the first draft's pinned version, `git checkout` and
`deploy/upgrade.sh`.

## 9. Files, tests and documents

- **Changed:** `docker-compose.yml`, `install.sh`, `pdms migrate` (the setup
  number), `deploy/backup/pdms-restore.sh` if it needs it. **New:** the
  `backup` service's script and `deploy/verify-images.sh`.
- **No** database migration or admin page change.
- **Installer check in CI**, with its stand-in `docker`: a release tag pulls
  and never builds; another checkout builds; a hand-set image is kept; moving
  from source to a release clears the source names; a failed download stops.
- **A new CI check with real containers:** install, add data, upgrade with the
  two commands, and confirm the backup exists and restores. Then a failing
  backup, which must leave the database unchanged.
- **Rust tests:** `migrate` refuses an old setup number without touching the
  database.
- **By hand, before go-live:** on the test server, upgrade from one release to
  the next, then go back.
- **Documents:** ADMIN_GUIDE sections 1 and 12, BACKUP.md, RELEASING.md,
  README, CONTRIBUTING (building from source), CHANGELOG, ROADMAP, and a new
  decision that changes D-119 on pinning and going back.

**Not included:** automatic upgrades, an upgrade button in PDMS, images for
ARM servers, and servers with no internet access.
