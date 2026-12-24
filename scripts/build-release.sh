#!/usr/bin/env bash
# Build the release in dist/:
#   PhoneTray-<version>-x86_64-linux/         phone-tray, install.sh,
#     kwin-rule.sh, desktop entry, icon, metainfo, LICENSE,
#     THIRD-PARTY-LICENSES and SHA256SUMS
#   PhoneTray-<version>-x86_64-linux.tar.gz   the same folder, and .sha256
#
# The binary is built and checked in the offline build container. adb and
# scrcpy are not bundled.
set -euo pipefail
source "$(dirname "$0")/container.sh"
umask 022

ID=io.gitlab.amin_aghabeiki.PhoneTray
VERSION=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)
NAME="PhoneTray-$VERSION-x86_64-linux"
OUT="dist/$NAME"

in_container bash -euo pipefail -c '
cargo build --offline --locked --release --bin phone-tray
(cd assets && sha256sum -c catalog-helper.jar.sha256 && sha256sum -c phone-tray.png.sha256)
mkdir -p tmp/release
strip -o tmp/release/phone-tray target/release/phone-tray
objdump -p -T tmp/release/phone-tray | scripts/check-linkage.sh
'

# Desktop entry and AppStream data must be valid (tools from the host).
if command -v desktop-file-validate >/dev/null; then desktop-file-validate "packaging/$ID.desktop"; fi
if command -v appstreamcli >/dev/null; then appstreamcli validate --no-net "packaging/$ID.metainfo.xml"; fi

# Nothing of the builder's computer may be in the release.
if grep -aqF -e "$HOME/" -e "$ROOT" -e "/home/$(id -un)/" tmp/release/phone-tray; then
  echo "error: the binary names a path of this computer" >&2
  exit 1
fi

rm -rf "$OUT" "$OUT.tar.gz" "$OUT.tar.gz.sha256"
mkdir -p "$OUT"
install -m755 tmp/release/phone-tray scripts/install.sh scripts/kwin-rule.sh "$OUT/"
install -m644 "packaging/$ID.desktop" "packaging/$ID.metainfo.xml" LICENSE THIRD-PARTY-LICENSES "$OUT/"
install -m644 assets/phone-tray.png "$OUT/$ID.png"
(cd "$OUT" && sha256sum phone-tray install.sh kwin-rule.sh "$ID.desktop" "$ID.png" \
  "$ID.metainfo.xml" LICENSE THIRD-PARTY-LICENSES > SHA256SUMS)

# The same bytes for the same commit, and no user name of the builder.
tar -C dist --sort=name --owner=root:0 --group=root:0 \
  --mtime="@$(git log -1 --format=%ct)" -cf - "$NAME" | gzip -n -9 > "$OUT.tar.gz"
(cd dist && sha256sum "$NAME.tar.gz" > "$NAME.tar.gz.sha256")

echo "Built $OUT and $OUT.tar.gz:"
ls -l "$OUT"
