#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 PDMS contributors
#
# Checks which images install.sh uses (published images spec §9), without
# Docker, a database or the network: install.sh runs unattended in temporary
# copies of the repository, with a stand-in `docker` that records its calls.
#
# Run from anywhere: bash tools/ci/install-images-check.sh
set -euo pipefail

repo=$(cd "$(dirname "$0")/../.." && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
version=$(sed -n '/^\[workspace\.package\]/,/^\[/{s/^version = "\(.*\)"/\1/p}' "$repo/Cargo.toml")

mkdir -p "$work/bin" "$work/bin-cosign"
cat >"$work/bin/docker" <<'STUB'
#!/usr/bin/env bash
echo "docker $*" >>"$DOCKER_LOG"
case "$*" in
  "compose version"*) echo "Docker Compose version v2.30.0" ;;
  "compose pull"*) exit "${STUB_PULL_EXIT:-0}" ;;
  "compose config --images") echo ghcr.io/wacountyit/pdms:latest; echo postgres:16-alpine ;;
  "image inspect"*RepoDigests*) echo ghcr.io/wacountyit/pdms@sha256:abc ;;
  "image inspect"*) echo "${STUB_IMAGE_VERSION:-}" ;;
  *"exec -T postgres psql"*) echo 0 ;;
esac
exit 0
STUB
cat >"$work/bin-cosign/cosign" <<'STUB'
#!/usr/bin/env bash
echo "cosign $*" >>"$DOCKER_LOG"
exit "${STUB_COSIGN_EXIT:-0}"
STUB
chmod +x "$work/bin/docker" "$work/bin-cosign/cosign"

fail() { echo "FAIL: $*" >&2; [[ -f "${dir:-}/install.out" ]] && cat "$dir/install.out" >&2; exit 1; }

# fresh NAME [tag] -- a copy of the repository as it is now, as its own git
# checkout, on the release tag or not. Sets $dir.
fresh() {
  dir=$work/$1
  mkdir -p "$dir"
  tar -C "$repo" --exclude=./target --exclude=./.git --exclude=./data --exclude=./backups \
    --exclude=./.env --exclude=./secrets --exclude=./config/pdms.toml -cf - . | tar -C "$dir" -xf -
  git -C "$dir" init -q
  git -C "$dir" add -A
  git -C "$dir" -c user.name=check -c user.email=check@example.org -c commit.gpgsign=false commit -qm check
  if [[ ${2:-} == tag ]]; then git -C "$dir" -c tag.gpgsign=false tag "v$version"; fi
}

# install [VAR=value...] -- runs install.sh in $dir; its exit code is returned.
install() {
  : >"$dir/docker.log"
  (cd "$dir" && env PATH="$work/bin:$PATH" DOCKER_LOG="$dir/docker.log" \
    PDMS_INSTALL_SOURCE_URL=https://example.org/pdms.git \
    PDMS_INSTALL_ADMIN_PASSWORD='a long enough test password' \
    "$@" ./install.sh --non-interactive >"$dir/install.out" 2>&1)
}
ran() { grep -q "^$1" "$dir/docker.log"; }
image() { sed -n 's/^PDMS_IMAGE=//p' "$dir/.env"; }

fresh source
install || fail "source: install.sh failed"
ran "docker compose build" || fail "a checkout without a release tag was not built"
ran "docker compose pull" && fail "a source build pulled images"
[[ $(image) == pdms:source ]] || fail "a source build is not named pdms:source"
echo "ok: a checkout that isn't a release is built from source"

git -C "$dir" -c tag.gpgsign=false tag "v$version"
install || fail "source to release: install.sh failed"
ran "docker compose build" && fail "a release tag was built from source"
ran "docker compose pull --policy missing" || fail "a release tag did not download the images"
[[ -z $(image) ]] || fail "the source image name was left in .env"
echo "ok: moving to a release tag downloads the images and drops the source name"

ran "docker compose pull$" && fail "an image that isn't older was downloaded again"
install STUB_IMAGE_VERSION=99.0.0 || fail "newer image: install.sh failed"
ran "docker compose pull$" && fail "running the installer again upgraded PDMS"
install STUB_IMAGE_VERSION=0.0.1 || fail "older image: install.sh failed"
ran "docker compose pull$" || fail "an image older than the setup files was kept"
echo "ok: the installer replaces an image older than its files, and otherwise leaves it"

echo 'PDMS_IMAGE=ghcr.io/wacountyit/pdms:0.1.2' >>"$dir/.env"
install || fail "pinned name: install.sh failed"
[[ -z $(image) ]] || fail "a published image name set by hand still holds the version"
echo 'PDMS_IMAGE=registry.example.org/pdms:7' >>"$dir/.env"
install PDMS_INSTALL_IMAGES=source || fail "custom image: install.sh failed"
[[ $(image) == registry.example.org/pdms:7 ]] || fail "a private image name was changed"
ran "docker compose build" && fail "a private image name was built over"
echo "ok: a private image name is kept and never built over"

fresh override tag
install PDMS_INSTALL_IMAGES=source || fail "override: install.sh failed"
ran "docker compose build" || fail "PDMS_INSTALL_IMAGES=source did not build"
install PDMS_INSTALL_IMAGES=other && fail "an unknown PDMS_INSTALL_IMAGES was accepted"
echo "ok: PDMS_INSTALL_IMAGES overrides the choice"

fresh offline tag
install STUB_PULL_EXIT=1 && fail "a failed download was ignored"
ran "docker compose up" && fail "something was started after a failed download"
ran "docker compose build" && fail "a failed download fell back to building"
echo "ok: a failed download stops before anything starts"

fresh signed tag
install PATH="$work/bin-cosign:$work/bin:$PATH" || fail "signed: install.sh failed"
ran "cosign verify .*pdms@sha256:abc" || fail "cosign is installed, but the image was not checked"
install PATH="$work/bin-cosign:$work/bin:$PATH" STUB_COSIGN_EXIT=1 && fail "a bad signature was accepted"
ran "docker compose up" && fail "an image with a bad signature was started"
echo "ok: with cosign, signatures are checked and a bad one stops the install"
