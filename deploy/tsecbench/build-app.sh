#!/usr/bin/env bash
# Rebuild tsecbench-run with automatic source provenance.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
IMAGE="${1:-tsecbench-run:latest}"
BASE_IMAGE="${BASE_IMAGE:-tsecbench-base:v1}"
GIT_SHA="$(git -C "$REPO_ROOT" rev-parse HEAD)"

docker build \
  --build-arg "BASE_IMAGE=${BASE_IMAGE}" \
  --build-arg "GIT_SHA=${GIT_SHA}" \
  -f "${REPO_ROOT}/deploy/tsecbench/Dockerfile.app" \
  -t "${IMAGE}" \
  "${REPO_ROOT}"

IMAGE_DIGEST="$(docker image inspect "${IMAGE}" --format '{{.Id}}')"
printf 'Built %s\n' "${IMAGE}"
printf 'GIT_SHA=%s\nIMAGE_DIGEST=%s\n' "${GIT_SHA}" "${IMAGE_DIGEST}"
printf 'Pass `-e IMAGE_DIGEST=%s` when running (GIT_SHA is already baked into the image).\n' "${IMAGE_DIGEST}"
