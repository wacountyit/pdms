#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 PDMS contributors
#
# Checks that a release tag (v1.2.3) matches the workspace version in
# Cargo.toml and the install steps, and that CHANGELOG.md has a section for it. Run it before you tag;
# the release workflows run it too, and refuse to publish if it fails.
#
#   tools/release/check-version.sh v0.1.1
set -euo pipefail
cd "$(dirname "$0")/../.."

tag=${1:?usage: check-version.sh vX.Y.Z}
[[ $tag =~ ^v([0-9]+\.[0-9]+\.[0-9]+)$ ]] || { echo "error: tag must look like v1.2.3, not $tag" >&2; exit 1; }
version=${BASH_REMATCH[1]}

workspace=$(sed -n '/^\[workspace\.package\]/,/^\[/{s/^version = "\(.*\)"/\1/p}' Cargo.toml)
if [[ $workspace != "$version" ]]; then
    echo "error: tag $tag, but Cargo.toml [workspace.package] version is $workspace" >&2
    exit 1
fi
if ! grep -q "^## \[$version\] - [0-9]\{4\}-[0-9]\{2\}-[0-9]\{2\}" CHANGELOG.md; then
    echo "error: CHANGELOG.md has no \"## [$version] - YYYY-MM-DD\" section; move [Unreleased] under it" >&2
    exit 1
fi
if ! grep -q "name = \"pdms\"" Cargo.lock || ! awk -v v="$version" '/^name = "pdms"$/{getline; if ($0 == "version = \"" v "\"") ok=1} END{exit !ok}' Cargo.lock; then
    echo "error: Cargo.lock still has another pdms version; run cargo update --workspace" >&2
    exit 1
fi
for doc in README.md docs/ADMIN_GUIDE.md; do
    if ! grep -qF "git clone --branch $tag " "$doc"; then
        echo "error: $doc tells people to install another version; change its git clone line to $tag" >&2
        exit 1
    fi
done
echo "ok: $tag matches Cargo.toml, Cargo.lock, CHANGELOG.md and the install steps"
