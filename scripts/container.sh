#!/usr/bin/env bash
# Source from host wrappers: runs a command in the offline build image.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
# The same name as in scripts/build-image.sh, which creates it.
IMAGE=phone-tray-build:1
docker image inspect "$IMAGE" >/dev/null 2>&1 || {
  echo "error: build image $IMAGE is not available; run scripts/build-image.sh" >&2
  exit 1
}
mkdir -p tmp
in_container() {
  docker run --rm --network=none --user "$(id -u):$(id -g)" \
    -e TMPDIR=/work/tmp -v "$ROOT":/work:Z -w /work "$IMAGE" "$@"
}
