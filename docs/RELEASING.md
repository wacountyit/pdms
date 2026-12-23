# Releasing PDMS

A release is a git tag such as `v0.1.1` on a commit of `main` whose CI run
passed. Pushing the tag starts two workflows:

| Workflow | What it publishes |
|---|---|
| [`release.yml`](../.github/workflows/release.yml) | A GitHub release named "PDMS 0.1.1": the Linux binary (`pdms-0.1.1-x86_64-linux.tar.gz`, with the licenses, README, CHANGELOG, SECURITY.md and `config/pdms.example.toml`), a list of the Rust crates in it (`pdms.spdx.json`, an SBOM), `SHA256SUMS` with its signature (`SHA256SUMS.sigstore.json`), and the version's CHANGELOG section as the notes. Until 1.0 it is marked as a pre-release. |
| [`docker-release.yml`](../.github/workflows/docker-release.yml) | `ghcr.io/wacountyit/pdms` and `ghcr.io/wacountyit/pdms-ocr`, tagged `0.1.1`, `0.1` and `latest`, each with a software bill of materials (SBOM), build provenance and a signature. |

Both refuse to publish unless:

- the tag matches the version in `Cargo.toml` and `Cargo.lock`, and
  `CHANGELOG.md` has a section for it (`tools/release/check-version.sh`);
- CI passed on `main` for the tagged commit (`tools/release/check-ci.sh`).

## Version numbers

- Each release goes up by `0.0.1`. After `x.y.9` comes `x.(y+1).0`
  (`0.4.9` → `0.5.0`). `1.0.0` is go-live (ROADMAP §6).
- One version for the whole workspace: `[workspace.package] version` in
  `Cargo.toml`.

## Steps

1. **Check `main`.** Pull, then run the checks under "Commands" in
   [CLAUDE.md](../CLAUDE.md) (format, lint with warnings as errors, all tests,
   and the SQLx check if queries changed). Fix any failure first.
2. **Bump the version.** Change `[workspace.package] version` in `Cargo.toml`,
   then run `cargo update --workspace` so `Cargo.lock` follows.
   Change the version in the `git clone --branch` line of the README and of
   ADMIN_GUIDE section 1 too.
3. **Move the changelog.** In `CHANGELOG.md`, rename `## [Unreleased]` to
   `## [0.1.1] - YYYY-MM-DD` (today) and add a new empty `## [Unreleased]`
   above it.
4. **Check:** `tools/release/check-version.sh v0.1.1` says `ok`.
5. **Commit and push:**

   ```sh
   git add Cargo.toml Cargo.lock CHANGELOG.md README.md docs/ADMIN_GUIDE.md
   git commit -m "Release 0.1.1"
   git push origin main
   ```

6. **Wait for CI to pass** on that commit (`tools/release/check-ci.sh` says
   `ok`), and try anything the changelog says needs checking by hand.
7. **Tag and push the tag:**

   ```sh
   git tag -a v0.1.1 -m "PDMS 0.1.1"
   git push origin v0.1.1
   ```

8. **Check the results** on the repository's **Actions** tab, then
   **Releases** and **Packages**.

## The first time

- **Make the images public.** A package published to the GitHub container
  registry starts out private. Under the organization's **Packages**, open
  `pdms` and `pdms-ocr`, then **Package settings → Change visibility →
  Public**, so servers can pull them without signing in.
- **Allow the workflows to publish packages.** If the organization limits
  them, allow write access for this repository (organization **Settings →
  Actions → General → Workflow permissions**), or the image push fails with
  "permission denied".

## Dependency updates

The workflows pin each GitHub action to a commit, with its version in a
comment (`uses: docker/login-action@<commit> # v3.7.0`), so a moved version
tag can't change what a release runs.

Each week Dependabot opens pull requests for newer actions, Rust crates and
Docker base images (`.github/dependabot.yml`). Use them as a list of what is
out, and don't merge them, so that every commit on `main` is by a person who
checked it:

1. Read the release notes, and look at what the pull request changes.
2. Make the same change on `main` in your own commit, with any code it needs.
   For Rust crates, change `Cargo.toml` and run `cargo update -p <crate>`.
3. Run the checks, push, and close the pull request:
   `gh pr close <number> --delete-branch`.

Two things CI can't tell you:

- **Actions:** CI doesn't run the release workflows, so watch the next release
  after changing them.
- **Metrics:** `metrics` and `metrics-exporter-prometheus` must use the same
  `metrics` version, or `/metrics` is empty with no error. `cargo tree -i
  metrics` must show one version.

Update the images in `docker-compose.yml` and the
Rust version (in `Dockerfile` and `release.yml` together) by hand.

## Checking a signature

Releases after 0.1.1 are signed by the workflow that built them, with no key
to keep. With [cosign](https://docs.sigstore.dev/cosign/system_config/installation/)
installed, check the downloaded files of a release (here 0.1.2):

```sh
cosign verify-blob --bundle SHA256SUMS.sigstore.json \
  --certificate-identity https://github.com/wacountyit/pdms/.github/workflows/release.yml@refs/tags/v0.1.2 \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com \
  SHA256SUMS
sha256sum -c SHA256SUMS
```

and an image:

```sh
cosign verify \
  --certificate-identity https://github.com/wacountyit/pdms/.github/workflows/docker-release.yml@refs/tags/v0.1.2 \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com \
  ghcr.io/wacountyit/pdms:0.1.2
```

## If something goes wrong

- **CI had not finished when you tagged:** once it passes, choose **Re-run
  failed jobs** on both release workflows. The tag can stay.
- **A workflow failed before publishing** (for example, the version check):
  fix it on `main`, delete the tag (`git tag -d v0.1.1` and
  `git push origin :refs/tags/v0.1.1`), and tag again.
- **A bad release was published:** don't reuse its number. Fix it and release
  the next version. Mark the bad GitHub release as such in its notes.
- **Servers follow `latest`,** which moves to each new release, so the next
  `docker compose pull` gets the fixed version. Until then, administrators can
  hold a version with `PDMS_VERSION` (ADMIN_GUIDE, "Upgrading").

## Setup files

`docker compose pull` updates the images on a server but not
`docker-compose.yml`, `install.sh` or the scripts in `deploy/`. So:

- Give every new option a default that works without running the installer.
- If an older `docker-compose.yml` would no longer work with the new image,
  raise `SETUP_REVISION` in both `docker-compose.yml` and
  `crates/pdms/src/main.rs`, and say so under "Upgrading" in the changelog.
  `pdms migrate` then stops an older server before it changes the database,
  and prints the command to run.
