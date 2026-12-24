#!/usr/bin/env bash
# Build the local build image that verify.sh, build-release.sh and the other
# build scripts run in. Needs Docker and network access; all downloads happen
# inside the Dockerfile.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# The same name as in scripts/container.sh.
IMAGE=phone-tray-build:1

command -v docker >/dev/null || { echo "error: docker is not installed" >&2; exit 1; }
docker build --file "$ROOT/Dockerfile" --tag "$IMAGE" --progress plain "$ROOT"
echo "Built $IMAGE"
