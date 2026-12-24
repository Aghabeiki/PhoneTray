#!/usr/bin/env bash
# Install, remove or show the KWin window rule that makes the Phone Tray
# window behave like a native tray popup on KDE Plasma (Wayland or X11):
#   - placed under the mouse, so it opens at the tray icon you clicked;
#   - kept above other windows;
#   - no title bar, no taskbar / pager / task-switcher entry.
#
# It only adds or removes its own rule group in ~/.config/kwinrulesrc and the
# matching id in [General] rules; other rules are left untouched. Undo with
# `scripts/kwin-rule.sh remove`, or in System Settings > Window Rules.
#
# Usage: scripts/kwin-rule.sh install|remove|status
set -euo pipefail

FILE=kwinrulesrc
GROUP=phone-tray-popup
# The app id, also the iced application_id, so the window class matches.
# Older versions matched `phone-tray`: `install` overwrites wmclass in the same
# group, so no second rule group is left behind.
APP_ID=io.gitlab.amin_aghabeiki.PhoneTray
# KWin::PlacementPolicy, 0-based: NoPlacement, Default, Unknown, Random, Smart,
# Centered, ZeroCornered, UnderMouse (7), OnMainWindow, Maximizing.
PLACEMENT_UNDER_MOUSE=7
# Rule mode "Force".
FORCE=2

# `decorationpolicy` is what Plasma 6 writes when the rule is edited in System
# Settings; it is only cleaned up here, `install` writes `noborder` as before.
KEYS=(Description wmclass wmclassmatch wmclasscomplete
  placement placementrule above aboverule noborder noborderrule
  decorationpolicy decorationpolicyrule
  skiptaskbar skiptaskbarrule skippager skippagerrule
  skipswitcher skipswitcherrule)

need() { command -v "$1" >/dev/null || { echo "missing $1 (KDE Plasma tools)" >&2; exit 1; }; }
need kwriteconfig6
need kreadconfig6

write() { kwriteconfig6 --file "$FILE" --group "$GROUP" --key "$1" "$2"; }

rules_list() { kreadconfig6 --file "$FILE" --group General --key rules; }

set_rules_list() {
  local list=$1 count=0
  if [ -n "$list" ]; then
    count=$(tr ',' '\n' <<<"$list" | grep -c .)
  fi
  kwriteconfig6 --file "$FILE" --group General --key rules "$list"
  kwriteconfig6 --file "$FILE" --group General --key count "$count"
}

reconfigure() {
  # Ask KWin to reload its rules; harmless if KWin is not running.
  # PHONE_TRAY_NO_RECONFIGURE=1 skips it (used when testing against a scratch
  # XDG_CONFIG_HOME).
  [ "${PHONE_TRAY_NO_RECONFIGURE:-}" = 1 ] && return 0
  dbus-send --session --type=method_call --dest=org.kde.KWin /KWin \
    org.kde.KWin.reconfigure >/dev/null 2>&1 || true
}

case "${1:-}" in
  install)
    write Description "Phone Tray popup"
    write wmclass "$APP_ID"
    write wmclassmatch 1          # exact match
    write wmclasscomplete false
    write placement "$PLACEMENT_UNDER_MOUSE"
    write placementrule "$FORCE"
    write above true
    write aboverule "$FORCE"
    write noborder true
    write noborderrule "$FORCE"
    write skiptaskbar true
    write skiptaskbarrule "$FORCE"
    write skippager true
    write skippagerrule "$FORCE"
    write skipswitcher true
    write skipswitcherrule "$FORCE"
    list=$(rules_list)
    if ! tr ',' '\n' <<<"$list" | grep -Fxq "$GROUP"; then
      set_rules_list "${list:+$list,}$GROUP"
    fi
    reconfigure
    echo "Installed KWin rule '$GROUP' for app id '$APP_ID'. Reopen the Phone Tray window."
    ;;
  remove)
    for key in "${KEYS[@]}"; do
      kwriteconfig6 --file "$FILE" --group "$GROUP" --key "$key" --delete
    done
    list=$(rules_list | tr ',' '\n' | grep -Fxv "$GROUP" | paste -sd, - || true)
    set_rules_list "$list"
    reconfigure
    echo "Removed KWin rule '$GROUP'."
    ;;
  status)
    echo "rules: $(rules_list)"
    for key in "${KEYS[@]}"; do
      printf '%s=%s\n' "$key" "$(kreadconfig6 --file "$FILE" --group "$GROUP" --key "$key")"
    done
    ;;
  *)
    echo "usage: $0 install|remove|status" >&2
    exit 2
    ;;
esac
