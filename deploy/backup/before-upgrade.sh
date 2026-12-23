#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 PDMS contributors
# Copies the database before an upgrade. Docker Compose runs it as the `backup`
# service, before `migrate`, each time `docker compose up` runs. If it fails,
# the upgrade stops and the database is not touched.
#
# It writes backups/before-upgrade/<UTC time>-schema<N>/ in the layout that
# deploy/backup/pdms-restore.sh reads. It keeps one copy, the newest, for each
# of the last five database versions, so running `up` again never replaces the
# copy from before an upgrade.
#
# This is not the nightly backup: it has no files, settings or secrets, and it
# is on the same server. See docs/BACKUP.md.
set -eu
umask 077
dir=${BACKUP_DIR:-/backups}
keep=5

case "${PDMS_UPGRADE_BACKUP:-yes}" in
  no) echo "Backup before upgrade is turned off (PDMS_UPGRADE_BACKUP=no)."; exit 0 ;;
esac

PGPASSWORD=$(cat /run/secrets/pg_superuser_password)
export PGPASSWORD
query() { psql -d pdms -v ON_ERROR_STOP=1 -Atc "$1"; }

# Its own line: inside `[ ]`, a failed query would look like a new database.
migrations=$(query "SELECT to_regclass('public._sqlx_migrations')")
if [ -z "$migrations" ]; then
  echo "New database: nothing to back up."
  exit 0
fi
schema=$(query "SELECT coalesce(max(version), 0) FROM _sqlx_migrations WHERE success")
name=$(date -u +%Y%m%dT%H%M%SZ)-schema$schema
part=$dir/.partial
rm -rf "$part"
mkdir -p "$part"

echo "Backing up the database to backups/before-upgrade/$name"
pg_dump -d pdms -Fc > "$part/pdms.dump"
query "SELECT 'schema_version=' || $schema;
       SELECT 'audit_last_seq=' || coalesce(max(seq), 0) FROM audit_log;" > "$part/INFO"
( cd "$part" && sha256sum pdms.dump INFO > SHA256SUMS )
# Owned by whoever owns the folder, so they can restore and delete the copy.
chown -R "$(stat -c %u:%g "$dir")" "$part"
rm -rf "${dir:?}/$name"
mv "$part" "$dir/$name"

# Only directories this script names are ever removed.
copies() { ls -1 "$dir" | grep -E '^[0-9]{8}T[0-9]{6}Z-schema[0-9]+$' | sort -r; }
seen=" "
count=0
for copy in $(copies); do
  version=${copy##*-schema}
  case "$seen" in
    *" $version "*) rm -rf "${dir:?}/$copy"; continue ;;
  esac
  seen="$seen$version "
  count=$((count + 1))
  if [ "$count" -gt "$keep" ]; then rm -rf "${dir:?}/$copy"; fi
done
echo "Done."
