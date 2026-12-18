# Releasing PDMS

A release is a git tag such as `v0.1.1` on a commit of `main` whose CI run
passed. Pushing the tag starts two workflows:

| Workflow | What it publishes |
|---|---|
| [`release.yml`](../.github/workflows/release.yml) | A GitHub release named "PDMS 0.1.1": the Linux binary (`pdms-0.1.1-x86_64-linux.tar.gz`, with the licenses, README, CHANGELOG, SECURITY.md and `config/pdms.example.toml`), `SHA256SUMS`, and the version's CHANGELOG section as the notes. Until 1.0 it is marked as a pre-release. |
| [`docker-release.yml`](../.github/workflows/docker-release.yml) | `ghcr.io/wacountyit/pdms` and `ghcr.io/wacountyit/pdms-ocr`, tagged `0.1.1`, `0.1` and `latest`, each with a software bill of materials (SBOM) and build provenance. |

Both refuse to publish unless the tag matches the version in `Cargo.toml` and
`Cargo.lock` and `CHANGELOG.md` has a section for it
(`tools/release/check-version.sh`).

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
3. **Move the changelog.** In `CHANGELOG.md`, rename `## [Unreleased]` to
   `## [0.1.1] - YYYY-MM-DD` (today) and add a new empty `## [Unreleased]`
   above it.
4. **Check:** `tools/release/check-version.sh v0.1.1` says `ok`.
5. **Commit and push:**

   ```sh
   git add Cargo.toml Cargo.lock CHANGELOG.md
   git commit -m "Release 0.1.1"
   git push origin main
   ```

6. **Wait for CI to pass** on that commit, and try anything the changelog
   says needs checking by hand.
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

## Updating the workflows' actions

The release and audit workflows pin each GitHub action to a commit, with its
version in a comment (`uses: docker/login-action@<commit> # v3.7.0`), so a
moved version tag can't change what a release runs. To update one, take the
commit of the new version from the action's Releases page and replace both
the commit and the comment.

## If something goes wrong

- **A workflow failed before publishing** (for example, the version check):
  fix it on `main`, delete the tag (`git tag -d v0.1.1` and
  `git push origin :refs/tags/v0.1.1`), and tag again.
- **A bad release was published:** don't reuse its number. Fix it and release
  the next version. Mark the bad GitHub release as such in its notes.
- Servers keep building from source with `git pull && ./install.sh` until the
  installer is changed to use the published images (ROADMAP §0.3, "Published
  release images").
