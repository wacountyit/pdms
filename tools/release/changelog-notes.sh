#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 PDMS contributors
#
# Prints one version's section of CHANGELOG.md (without its heading), for the
# GitHub release notes.
#
#   tools/release/changelog-notes.sh 0.1.1
set -euo pipefail
cd "$(dirname "$0")/../.."

version=${1:?usage: changelog-notes.sh X.Y.Z}
notes=$(awk -v v="$version" '
    index($0, "## [" v "]") == 1 { on = 1; next }
    on && /^## / { exit }
    on { print }
' CHANGELOG.md | sed -e '/./,$!d')
[[ -n $notes ]] || { echo "error: no CHANGELOG.md section for $version" >&2; exit 1; }
printf '%s\n' "$notes"
