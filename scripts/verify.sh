#!/usr/bin/env bash
# Full gate in the offline build container: formatting,
# compile, Clippy, all tests, release build and asset drift checks. The release is
# built afterwards with scripts/build-release.sh. Read-only: tracked files are never
# rewritten; the tray icon, helper JAR and third-party notices are rebuilt into
# scratch and compared byte for byte.
# For quick local runs, `cargo build` / `cargo test` on a host Rust toolchain
# work too.
set -euo pipefail
source "$(dirname "$0")/container.sh"
in_container bash -euo pipefail -c '
scratch=/work/tmp/verify-scratch
rm -rf "$scratch"
mkdir -p "$scratch"
trap "rm -rf $scratch" EXIT

# JVM helper protocol logic tests (same as scripts/test-helper-logic.sh).
ANDROID_JAR="$ANDROID_HOME/platforms/android-34/android.jar"
D8="$ANDROID_HOME/build-tools/34.0.0/d8"
mkdir -p "$scratch/logic"
javac -source 17 -target 17 -nowarn -classpath "$ANDROID_JAR" -d "$scratch/logic" \
  android/CatalogHelper.java android/CatalogHelperLogicTest.java
java -cp "$scratch/logic" CatalogHelperLogicTest

# Rebuild the helper JAR (recipe of scripts/build-helper.sh) and require it to
# match the committed one, so a stale prebuilt DEX can never pass.
mkdir -p "$scratch/helper/classes" "$scratch/helper/dex"
javac -source 17 -target 17 -nowarn -classpath "$ANDROID_JAR" -d "$scratch/helper/classes" android/CatalogHelper.java
"$D8" --release --lib "$ANDROID_JAR" --output "$scratch/helper/dex" "$scratch/helper/classes"/CatalogHelper*.class
touch -d @0 "$scratch/helper/classes/CatalogHelper.class" "$scratch/helper/dex/classes.dex"
(cd "$scratch/helper/dex" && zip -X -q "$scratch/helper/catalog-helper.jar" classes.dex)
cmp -s "$scratch/helper/catalog-helper.jar" assets/catalog-helper.jar \
  || { echo "error: assets/catalog-helper.jar is stale; run scripts/build-helper.sh" >&2; exit 1; }

cargo fmt --all -- --check
cargo check --offline --locked --all-targets
cargo clippy --offline --locked --all-targets -- -D warnings
cargo test --offline --locked --all-targets
cargo build --offline --locked --release --bin phone-tray

python3 -I scripts/third-party-notices.py "$scratch/notices" target/release/phone-tray
cmp -s "$scratch/notices" THIRD-PARTY-LICENSES \
  || { echo "error: THIRD-PARTY-LICENSES is stale; run scripts/build-notices.sh" >&2; exit 1; }

# The tray icon is regenerated into scratch and compared; nothing tracked changes.
cargo run --offline --locked --bin gen-tray-icon -- "$scratch/icon.png"
cmp -s "$scratch/icon.png" assets/phone-tray.png \
  || { echo "error: assets/phone-tray.png is stale; run scripts/build-icon.sh" >&2; exit 1; }
(cd assets && sha256sum -c catalog-helper.jar.sha256 && sha256sum -c phone-tray.png.sha256)
'
echo 'ALL CHECKS PASSED'
