#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 PDMS contributors
#
# Installs a published release with Docker, upgrades it to the image given, and
# checks the backup made before the upgrade (published images spec §9).
#
#   docker build -t pdms:ci . && bash tools/ci/upgrade-check.sh pdms:ci
#
# Everything runs in a temporary copy, as a Compose project of its own
# (pdms-upgrade-check), and is removed at the end.
set -euo pipefail

new=${1:?usage: upgrade-check.sh IMAGE}
from=0.1.2 # any published release will do
repo=$(cd "$(dirname "$0")/../.." && pwd)
work=$(mktemp -d)
export COMPOSE_PROJECT_NAME=pdms-upgrade-check
cleanup() {
  code=$?
  if [[ $code -ne 0 ]]; then docker compose logs --tail 40 2>&1 || true; fi
  docker compose down -v --remove-orphans >/dev/null 2>&1 || true
  cd /
  rm -rf "$work"
  exit "$code"
}
tar -C "$repo" --exclude=./target --exclude=./.git --exclude=./data --exclude=./backups \
  --exclude=./.env --exclude=./secrets --exclude=./config/pdms.toml \
  --exclude=./docker-compose.override.yml -cf - . | tar -C "$work" -xf -
cd "$work"
trap cleanup EXIT

fail() { echo "FAIL: $*" >&2; exit 1; }
sql() { docker compose exec -T postgres psql -U postgres -d pdms -v ON_ERROR_STOP=1 -Atc "$1"; }
copies() { find backups/before-upgrade -mindepth 1 -maxdepth 1 -type d -name '*-schema*' | sort; }
healthy() {
  for _ in $(seq 1 30); do
    docker compose exec -T app pdms healthcheck >/dev/null 2>&1 && return 0
    sleep 1
  done
  return 1
}

echo "== install $from"
echo "PDMS_VERSION=$from" >.env
PDMS_INSTALL_IMAGES=published PDMS_INSTALL_ADMIN_PASSWORD='a long enough test password' \
  PDMS_INSTALL_SOURCE_URL=https://example.org/pdms.git ./install.sh --non-interactive >install.out 2>&1 ||
  { cat install.out; fail "the install failed"; }
healthy || fail "$from does not answer"
[[ $(docker compose exec -T app pdms --version) == "pdms $from" ]] || fail "not running $from"

echo "== a failed backup stops the upgrade"
echo "PDMS_IMAGE=$new" >>.env
sql "CREATE TABLE upgrade_check (note text); INSERT INTO upgrade_check VALUES ('before')" >/dev/null
rm -rf backups/before-upgrade/*
cp secrets/pg_superuser_password password.keep
echo wrong >secrets/pg_superuser_password
docker compose up -d --remove-orphans >up.out 2>&1 && fail "the upgrade went on without a backup"
[[ -z $(copies) ]] || fail "a failed backup left a copy behind"
[[ $(docker compose ps -a --format '{{.State}}' migrate) == created ]] || fail "migrate ran after a failed backup"
cat password.keep >secrets/pg_superuser_password

echo "== upgrade"
docker compose up -d --remove-orphans >up.out 2>&1 || { cat up.out; fail "the upgrade failed"; }
healthy || fail "the new version does not answer"
[[ $(copies | wc -l) == 1 ]] || fail "expected one copy, got: $(copies)"
copy=$(copies)
[[ -O $copy/pdms.dump ]] || fail "the copy does not belong to the owner of the folder"

echo "== running it again keeps the copies of other database versions"
older=backups/before-upgrade/20200101T000000Z-schema1
mkdir "$older" backups/before-upgrade/mine
sleep 1
docker compose up -d --remove-orphans >up.out 2>&1 || { cat up.out; fail "a second up failed"; }
[[ -d $older && -d backups/before-upgrade/mine ]] || fail "a copy from before an earlier upgrade was removed"
[[ $(copies | wc -l) == 2 ]] || fail "copies of the same database version piled up: $(copies)"
rm -r "$older"
copy=$(copies)

echo "== go back by restoring the copy"
sql "UPDATE upgrade_check SET note = 'after'" >/dev/null
deploy/backup/pdms-restore.sh "$copy" --yes >restore.out 2>&1 || { cat restore.out; fail "the restore failed"; }
[[ $(sql "SELECT note FROM upgrade_check") == before ]] || fail "the restore did not bring back the old data"
grep -q "no problems found" restore.out || { cat restore.out; fail "verify-integrity found problems"; }

echo "== setup files that are too old stop before the database"
sed -i 's/SETUP_REVISION: "1"/SETUP_REVISION: "0"/' docker-compose.yml
docker compose up -d --remove-orphans >up.out 2>&1 && fail "old setup files were accepted"
docker compose logs --no-log-prefix migrate 2>&1 | grep -q "needs newer setup files" || fail "no message about the setup files"
echo "ok: install, upgrade, backup and going back all work"
