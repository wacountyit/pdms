#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 PDMS contributors
#
# Checks how install.sh creates the first administrator (FA spec §6 item 10),
# without Docker, a database or the network: install.sh runs unattended in a
# temporary copy of the repository, with a stand-in `docker` command that
# records what it is asked to do.
#
#   1. No PDMS_INSTALL_ADMIN_EMAIL: create-admin gets --username sysadmin and
#      no --email (the administrator has no email address).
#   2. PDMS_INSTALL_ADMIN_EMAIL set: create-admin gets --email with it.
#   3. Running install.sh again on case 1's copy creates no second administrator.
#
# Run from anywhere: bash tools/ci/install-admin-check.sh

set -euo pipefail

repo=$(cd "$(dirname "$0")/../.." && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# The stand-in docker: logs every call; answers the few questions install.sh
# asks (Compose present, no administrator yet, the app is healthy).
mkdir -p "$work/bin"
cat >"$work/bin/docker" <<'STUB'
#!/usr/bin/env bash
echo "docker $*" >>"$DOCKER_LOG"
case "$*" in
  "compose version"*) echo "Docker Compose version v2.30.0" ;;
  *"exec -T postgres psql"*) echo 0 ;;
esac
exit 0
STUB
chmod +x "$work/bin/docker"

# A copy of the repository as it is now (uncommitted changes included),
# without build output or local data.
copy() {
  local dest=$1
  mkdir -p "$dest"
  tar -C "$repo" --exclude=./target --exclude=./.git --exclude=./data \
    --exclude=./.env --exclude=./secrets --exclude=./config/pdms.toml -cf - . |
    tar -C "$dest" -xf -
}

# install.sh, unattended, in copy $1, with any extra variables after it.
install() {
  local dest=$1
  shift
  (
    cd "$dest"
    env PATH="$work/bin:$PATH" DOCKER_LOG="$dest/docker.log" \
      PDMS_INSTALL_SOURCE_URL=https://example.org/pdms.git \
      PDMS_INSTALL_ADMIN_PASSWORD='a long enough test password' \
      "$@" ./install.sh --non-interactive >"$dest/install.out" 2>&1
  ) || {
    echo "install.sh failed in $dest; its output:" >&2
    cat "$dest/install.out" >&2
    exit 1
  }
}

create_admin_calls() { grep -c ' create-admin ' "$1/docker.log" || true; }
fail() { echo "FAIL: $*" >&2; exit 1; }

# 1. No email.
copy "$work/one"
install "$work/one"
line=$(grep ' create-admin ' "$work/one/docker.log") || fail "case 1: create-admin was not run"
[[ "$line" == *"--username sysadmin"* ]] || fail "case 1: no --username sysadmin: $line"
[[ "$line" != *"--email"* ]] || fail "case 1: --email passed without an address: $line"
echo "ok: no email -> create-admin --username sysadmin, no --email"

# 2. An email given.
copy "$work/two"
install "$work/two" PDMS_INSTALL_ADMIN_EMAIL=it-admin@example.org
line=$(grep ' create-admin ' "$work/two/docker.log") || fail "case 2: create-admin was not run"
[[ "$line" == *"--email it-admin@example.org"* ]] || fail "case 2: no --email: $line"
echo "ok: PDMS_INSTALL_ADMIN_EMAIL -> create-admin --email it-admin@example.org"

# 3. A second run creates no second administrator.
before=$(create_admin_calls "$work/one")
install "$work/one"
after=$(create_admin_calls "$work/one")
[[ "$after" == "$before" ]] || fail "case 3: a second run ran create-admin again"
echo "ok: a second run creates no second administrator"
