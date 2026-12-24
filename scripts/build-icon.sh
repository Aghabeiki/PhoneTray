#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/container.sh"
in_container bash -euo pipefail -c '
cargo run --offline --locked --bin gen-tray-icon -- tmp/icon-1.png
cargo run --offline --locked --bin gen-tray-icon -- tmp/icon-2.png
cmp tmp/icon-1.png tmp/icon-2.png
cp tmp/icon-1.png assets/phone-tray.png
cd assets
sha256sum phone-tray.png > phone-tray.png.sha256
sha256sum -c phone-tray.png.sha256
echo "OK $(cut -d " " -f1 phone-tray.png.sha256)"
'
