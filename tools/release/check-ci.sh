#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 PDMS contributors
#
# Checks that the CI workflow passed on main for a commit (default: the one
# checked out). The release workflows run it before they publish anything.
# Run it before you tag, too. It needs the GitHub CLI (gh), signed in.
#
#   tools/release/check-ci.sh [commit]
set -euo pipefail
cd "$(dirname "$0")/../.."

commit=$(git rev-parse --verify "${1:-HEAD}^{commit}")

# Only runs for main count, not a pull request's.
runs=$(gh run list --workflow ci.yml --branch main --commit "$commit" --limit 50 \
    --json event,status,conclusion,url \
    --jq '.[] | select(.event == "push" or .event == "workflow_dispatch")
          | "\(if .status == "completed" then .conclusion else .status end) \(.url)"')

if [[ -z $runs ]]; then
    echo "error: CI has not run on main for $commit; push it to main and wait for CI" >&2
    exit 1
fi
if ! grep -q '^success ' <<<"$runs"; then
    echo "error: CI has not passed for $commit:" >&2
    printf '%s\n' "$runs" >&2
    echo "Once CI passes, re-run this workflow's failed jobs." >&2
    exit 1
fi
echo "ok: CI passed for $commit"
