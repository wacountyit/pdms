#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 PDMS contributors
# Checks that the downloaded PDMS images were signed by the PDMS release
# workflow. Needs cosign (https://docs.sigstore.dev/cosign/). Optional, between
# the two upgrade commands:
#
#   docker compose pull
#   deploy/verify-images.sh
#   docker compose up -d --remove-orphans
set -euo pipefail
cd "$(dirname "$0")/.."

command -v cosign >/dev/null || { echo "cosign is not installed, so the images were not checked." >&2; exit 1; }
checked=0
for image in $(docker compose config --images | sort -u); do
  [[ $image == ghcr.io/wacountyit/pdms* ]] || continue
  # The exact image on this server, not whatever the tag points to now.
  digest=$(docker image inspect -f '{{range .RepoDigests}}{{println .}}{{end}}' "$image" |
    grep -m1 '^ghcr.io/wacountyit/pdms') || { echo "$image: not downloaded from ghcr.io" >&2; exit 1; }
  cosign verify \
    --certificate-identity-regexp '^https://github\.com/wacountyit/pdms/\.github/workflows/docker-release\.yml@refs/tags/v[0-9]+\.[0-9]+\.[0-9]+$' \
    --certificate-oidc-issuer https://token.actions.githubusercontent.com \
    "$digest" >/dev/null || { echo "$image: the signature check FAILED. Don't start it." >&2; exit 1; }
  echo "ok: $image is signed by the PDMS release workflow"
  checked=$((checked + 1))
done
[[ $checked -gt 0 ]] || { echo "No published PDMS images are in use, so there was nothing to check." >&2; exit 1; }
