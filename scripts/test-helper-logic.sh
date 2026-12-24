#!/usr/bin/env bash
# Run Android-independent CatalogHelper protocol logic tests in the build container.
set -euo pipefail
source "$(dirname "$0")/container.sh"
in_container bash -euo pipefail -c '
set -eu
ANDROID_JAR="$ANDROID_HOME/platforms/android-34/android.jar"
out=/work/tmp/helper-logic-test
rm -rf "$out"
mkdir -p "$out"
javac -source 17 -target 17 -nowarn -classpath "$ANDROID_JAR" -d "$out" \
  android/CatalogHelper.java android/CatalogHelperLogicTest.java
java -cp "$out" CatalogHelperLogicTest
rm -rf "$out"
'
