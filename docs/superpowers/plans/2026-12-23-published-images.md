# Installing and upgrading from published images: plan

**Spec:** [2026-12-23-published-images-design.md](../specs/2026-12-23-published-images-design.md)
(approved 2026-12-23). Decision: D-127. Commit messages start with `PI:`.

- [x] **1. Backup before an upgrade:** `deploy/backup/before-upgrade.sh`, the
  `backup` service, and `migrate` waiting for it.
- [x] **2. Images:** `docker-compose.yml` follows `latest` or `PDMS_VERSION`.
- [x] **3. Setup number:** `SETUP_REVISION`, checked by `pdms migrate` before
  it connects. Unit tests in `crates/pdms/src/main.rs`.
- [x] **4. Installer:** downloads on a release tag and builds elsewhere;
  `tools/ci/install-images-check.sh`.
- [x] **5. Signatures:** `deploy/verify-images.sh`.
- [x] **6. Upgrade check with real containers:** `tools/ci/upgrade-check.sh`,
  in CI's `docker` job.
- [x] **7. Documents and release checks.**
- [ ] **8. After 0.1.3 is published:** install it on the test server, run
  `deploy/verify-images.sh` with `cosign` installed, then upgrade to 0.1.4 and
  go back (ROADMAP §1.2).
