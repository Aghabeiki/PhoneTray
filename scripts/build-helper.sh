#!/usr/bin/env bash
# Deterministic, container-only build of assets/catalog-helper.jar.
#
# The host invokes only docker. All compilation
# (javac), dexing (d8), packaging (zip) and checksumming (sha256sum)
# happen inside the build container. The JAR is built
# twice in separate scratch dirs (container TMPDIR=/work/tmp) and the
# two sha256 hashes must match, or the script fails.
#
# Host scratch, if any, lives under the project tmp/ only (never /tmp).
set -euo pipefail
source "$(dirname "$0")/container.sh"

mkdir -p "$ROOT/tmp"
HOST_SCRATCH="$(mktemp -d "$ROOT/tmp/build-helper.XXXXXX")"
trap 'rm -rf "$HOST_SCRATCH"' EXIT

in_container bash -euo pipefail -c '
set -eu
ANDROID_JAR="$ANDROID_HOME/platforms/android-34/android.jar"
D8="$ANDROID_HOME/build-tools/34.0.0/d8"
SRC=/work/android/CatalogHelper.java
A=/work/tmp/helper-build-1
B=/work/tmp/helper-build-2
rm -rf "$A" "$B"
mkdir -p /work/tmp

build() {
  out="$1"
  mkdir -p "$out/classes" "$out/dex"
  javac -source 17 -target 17 -nowarn -classpath "$ANDROID_JAR" -d "$out/classes" "$SRC"
  "$D8" --release --lib "$ANDROID_JAR" --output "$out/dex" "$out/classes"/CatalogHelper*.class
  # Normalize mtimes so the zip entry timestamps are byte-stable.
  touch -d @0 "$out/classes/CatalogHelper.class" "$out/dex/classes.dex"
  ( cd "$out/dex" && zip -X -q "$out/catalog-helper.jar" classes.dex )
}

build "$A"
build "$B"

H1=$(sha256sum "$A/catalog-helper.jar" | cut -d " " -f 1)
H2=$(sha256sum "$B/catalog-helper.jar" | cut -d " " -f 1)
echo "build1 sha256: $H1"
echo "build2 sha256: $H2"
if [ "$H1" != "$H2" ]; then
  echo "error: non-deterministic build (hashes differ)" >&2
  exit 1
fi
mkdir -p /work/assets
cp "$A/catalog-helper.jar" /work/assets/catalog-helper.jar
# Relative to assets/ so `cd assets && sha256sum -c catalog-helper.jar.sha256`
# verifies it (verify.sh runs it from inside assets/).
printf "%s  catalog-helper.jar\n" "$H1" > /work/assets/catalog-helper.jar.sha256
rm -rf "$A" "$B"
echo "OK $H1"
' 2>&1 | tee "$HOST_SCRATCH/build.log"

grep -q '^OK ' "$HOST_SCRATCH/build.log"
