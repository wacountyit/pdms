# Installing and upgrading from published images: design

- **Date:** 2026-12-23
- **Status:** draft, waiting for the owner's approval. The questions are in §8.
- **Item:** "Published release images" in ROADMAP §0.3. Commit messages start
  with `PI:`.
- **Decided already:** releases are published as images and the installer
  pins a version (D-119 item 4). The release workflows are built (D-123,
  D-126), and the images are public.
- **Why:** today every server builds PDMS from source. That takes several
  minutes, needs more memory and disk than running PDMS does, and means the
  server runs something slightly different from what CI tested and signed.
  `docker compose pull` can't upgrade a server, because Compose is set to use
  a locally built image named `pdms:latest`.

## 1. What changes for an administrator

1. **A new install** from a release tag downloads the images instead of
   building them:

   ```sh
   git clone --branch v0.1.3 https://github.com/wacountyit/pdms.git
   cd pdms
   ./install.sh
   ```

2. **An upgrade** is one command, run in the install directory:

   ```sh
   deploy/upgrade.sh 0.1.4
   ```

   It backs up, switches to that version, downloads the images, applies the
   database migrations and restarts. With no version, it takes the newest
   release.
3. **By hand**, the same upgrade is:

   ```sh
   deploy/backup/pdms-backup.sh
   git fetch --tags && git checkout v0.1.4
   docker compose pull && docker compose up -d --remove-orphans
   ```

   The `git checkout` is needed: the version is written in
   `docker-compose.yml`, and a release can also change that file, the
   installer and the backup scripts. `docker compose pull` alone stays on the
   version already installed, so a server never changes version by surprise.
   A release that adds an installer question says so in the changelog;
   `deploy/upgrade.sh` always asks it.
4. **Building from source still works.** A checkout that isn't exactly a
   release tag (such as `main`) builds as today. So does a server that sets
   `PDMS_INSTALL_IMAGES=source`.

## 2. Where the version is pinned

`docker-compose.yml` names the release it belongs to:

```yaml
x-pdms: &pdms
  image: ${PDMS_IMAGE:-ghcr.io/wacountyit/pdms:0.1.3}
# ...
  ocr:
    image: ${PDMS_OCR_IMAGE:-ghcr.io/wacountyit/pdms-ocr:0.1.3}
```

- The release step that raises the version in `Cargo.toml` raises these two
  as well. `tools/release/check-version.sh` refuses the tag if they differ.
- **Why not `latest` or `0.1`:** those tags move. A restart or a rebuilt
  server could then change version, and run migrations, without anyone
  deciding to.
- **Why not in `.env`:** the version would then be separate from the setup
  files it needs, and one could change without the other.

## 3. The installer

`install.sh` chooses once per run:

| Checkout | Images | `.env` |
|---|---|---|
| Exactly the release tag for the version in `Cargo.toml`, with no changed files that go into the images | Published: `docker compose pull` | `PDMS_IMAGE` and `PDMS_OCR_IMAGE` are removed, so the pinned ones apply |
| Anything else | Source: `docker compose build` | Set to `pdms:source` and `pdms-ocr:source` |

- `PDMS_INSTALL_IMAGES=published` or `source` overrides this. The choice is
  kept in `.env`, so an upgrade follows it.
- An image name the administrator set by hand (a private registry, for
  example) is kept and pulled, never built over.
- It says which it is doing, and the version, before it starts.
- If the download fails, it stops with the reason and changes nothing that is
  running. It doesn't fall back to building, which would hide the problem.
- The source names differ from the published ones, so a local build can never
  pass for a release.

## 4. `deploy/upgrade.sh`

Steps, stopping at the first failure:

1. **Check:** it is a git checkout with no changed tracked files, the version
   exists as a tag, and it isn't older than the one installed (see §5).
2. **Show** the installed and new versions and the changelog sections in
   between, then ask to continue. `--yes` skips the question.
3. **Back up** with `deploy/backup/pdms-backup.sh`. `--no-backup` skips it,
   for a server whose backup was just taken.
4. **Switch** to the tag.
5. **Run that version's `install.sh`**, which asks about new options only,
   downloads, migrates and restarts.
6. **Check** that the app answers and reports the new version. If it doesn't,
   print the last log lines and the way back (§5).

If downloading fails, PDMS keeps running on the old version; the script
switches the checkout back.

The script reads itself completely before it starts, because step 4 replaces
the file while it runs.

**Existing servers** built from `main` move over by checking out a release tag
and running `./install.sh` once. Their data, secrets and settings stay as they
are. The release must be at least as new as what they run.

## 5. Going back a version

D-119 says rolling back means changing the tag. That is true only when the
newer release had no database migration:

- **No migration in between:** check out the older tag and run the by-hand
  commands in §1.
- **With a migration:** the older version's `migrate` step refuses a database
  that is ahead of it, so the app doesn't start. Check out the older tag and
  restore the backup from before the upgrade
  (`deploy/backup/pdms-restore.sh`). Anything entered since then is lost.

The changelog already says which releases have migrations. The script refuses
to go to an older version and points to this section of the admin guide.

## 6. Security

- Images are downloaded over HTTPS from the GitHub container registry, and
  need no sign-in.
- Each is signed by the release workflow (D-126). If `cosign` is installed,
  the installer checks the signature of the exact image it downloaded and
  stops if the check fails. Without `cosign` it says the signature was not
  checked and goes on (§8, question 2).
- The server needs outbound HTTPS to `ghcr.io` and
  `pkg-containers.githubusercontent.com`. It no longer needs the Rust crate
  registry.
- `docker compose pull` also refreshes PostgreSQL 16, Caddy and ClamAV within
  the versions `docker-compose.yml` names. That brings in their fixes and
  restarts them.

## 7. Files, tests and documents

- **Changed:** `docker-compose.yml`, `install.sh`,
  `tools/release/check-version.sh`. **New:** `deploy/upgrade.sh`.
- **No** migration, Rust code or admin page changes.
- **Tests**, in the installer check CI already runs
  (`tools/ci/install-admin-check.sh`, with its stand-in `docker`):
  1. A release tag pulls and never builds.
  2. An untagged checkout builds and never pulls PDMS images.
  3. Each override wins, and a hand-set image name is kept.
  4. Moving from source to a tag removes the source image names.
  5. A failed download stops before anything is restarted.
  6. The upgrade backs up before it switches, and refuses changed files, an
     unknown version and an older version.
  7. `check-version.sh` refuses a tag when the Compose file names another
     version.
- **By hand, before go-live:** on the test server, install one release,
  upgrade to the next, then go back by restoring the backup.
- **Documents:** ADMIN_GUIDE sections 1 and 12, BACKUP.md (images are
  downloaded, not rebuilt), RELEASING.md, README, CHANGELOG, ROADMAP, and a new
  decision that corrects D-119 on rolling back.

**Not included:** automatic upgrades, an upgrade button in PDMS, images for
ARM servers, and servers with no internet access.

## 8. Questions for the owner

1. **Should `deploy/upgrade.sh` always take a backup, unless told not to?**
   Recommended: yes. After a migration, the backup is the only way back.
2. **Should checking the signature be required?** Recommended: no. Check it
   when `cosign` is installed. Requiring it adds a tool to install on every
   server.
3. **Should plain `git pull && ./install.sh` on `main` keep building from
   source?** Recommended: yes, for development, with the guides telling
   servers to use release tags.
