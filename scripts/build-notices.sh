#!/usr/bin/env bash
# Regenerate THIRD-PARTY-LICENSES (after a dependency or toolchain change).
set -euo pipefail
source "$(dirname "$0")/container.sh"
in_container bash -euo pipefail -c '
cargo build --offline --locked --release --bin phone-tray
python3 -I scripts/third-party-notices.py THIRD-PARTY-LICENSES target/release/phone-tray
'
