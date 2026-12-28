#!/usr/bin/env bash
# Install, remove or show the KWin window rule that makes the Phone Tray
# window behave like a native tray popup on KDE Plasma (Wayland or X11):
#   - placed under the mouse, so it opens at the tray icon you clicked;
#   - kept above other windows;
#   - no title bar, no taskbar / pager / task-switcher entry.
#
# It only adds or removes its own rule group in ~/.config/kwinrulesrc and its
# name in the list of rules; other rules are left untouched. The first change
# to a file that holds other rules keeps a copy of it as
# kwinrulesrc.before-phone-tray. Undo with `scripts/kwin-rule.sh remove`, or in
# System Settings > Window Rules.
#
# Exit status 3: this KWin version is not supported, nothing was written.
#
# Usage: scripts/kwin-rule.sh install|remove|status
set -euo pipefail

# The KWin versions whose kwinrulesrc format is known. KWin deletes rules it
# does not expect in a file, so nothing is written on any other version. To add
# one, read RuleBookSettings::usrRead in KWin's src/rulebooksettings.cpp of
# that version, then raise NEWEST_MINOR and add a case to tests/kwin_rule.rs.
MAJOR=6
NEWEST_MINOR=8
SUPPORTED="$MAJOR.0 to $MAJOR.$NEWEST_MINOR"
# Up to 6.7 KWin lists the rules in `rules` (with `count`). From 6.8 it uses
# `Order`, and a `rules` that is not empty makes it delete every rule `rules`
# does not name.
ORDER_MINOR=8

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

# `decorationpolicy` is what KWin 6.8 makes of `noborder`; `install` writes
# `noborder`, which every supported version reads.
RULE=(Description "Phone Tray popup"
  wmclass "$APP_ID"
  wmclassmatch 1 # exact match
  wmclasscomplete false
  placement "$PLACEMENT_UNDER_MOUSE" placementrule "$FORCE"
  above true aboverule "$FORCE"
  noborder true noborderrule "$FORCE"
  skiptaskbar true skiptaskbarrule "$FORCE"
  skippager true skippagerrule "$FORCE"
  skipswitcher true skipswitcherrule "$FORCE")
SHOWN=(Description wmclass wmclassmatch wmclasscomplete
  placement placementrule above aboverule noborder noborderrule
  decorationpolicy decorationpolicyrule
  skiptaskbar skiptaskbarrule skippager skippagerrule
  skipswitcher skipswitcherrule)

die() { echo "$*" >&2; exit 1; }
need() { command -v "$1" >/dev/null || die "missing $1 (KDE Plasma tools)"; }

command=${1:-}
case "$command" in
  install | remove | status) ;;
  *) echo "usage: $0 install|remove|status" >&2; exit 2 ;;
esac

# As KDE does, ignore a relative XDG_CONFIG_HOME.
config=${XDG_CONFIG_HOME:-}
[[ "$config" == /* ]] || config="${HOME:?}/.config"
FILE="$config/kwinrulesrc"

# Sets OLD=1 if a KWin that reads `rules` is involved. Exits with status 3
# unless every KWin found, installed or running, is a supported one. The two
# differ between an update of Plasma and the next login.
check_version() {
  local tool out reply found=0
  local versions=()
  OLD=0
  for tool in kwin_wayland kwin_x11; do
    command -v "$tool" >/dev/null || continue
    out=$(QT_QPA_PLATFORM=offscreen "$tool" --version 2>/dev/null) || out=""
    [[ "$out" =~ ^kwin\ ([0-9]+(\.[0-9]+)+) ]] ||
      unsupported "the version of $tool could not be read"
    versions+=("${BASH_REMATCH[1]}")
  done
  # No bus, or no KWin on it, means none is running.
  if command -v dbus-send >/dev/null &&
    reply=$(dbus-send --session --print-reply --reply-timeout=5000 \
      --dest=org.kde.KWin /KWin org.kde.KWin.supportInformation 2>/dev/null); then
    [[ "$reply" =~ KWin\ version:\ ([0-9]+(\.[0-9]+)+) ]] ||
      unsupported "the version of the running KWin could not be read"
    versions+=("${BASH_REMATCH[1]}")
  elif command -v dbus-send >/dev/null &&
    [[ $(dbus-send --session --print-reply --reply-timeout=5000 \
      --dest=org.freedesktop.DBus /org/freedesktop/DBus \
      org.freedesktop.DBus.NameHasOwner string:org.kde.KWin 2>/dev/null) == *"boolean true"* ]]; then
    unsupported "the version of the running KWin could not be read"
  fi
  for out in ${versions[@]+"${versions[@]}"}; do
    found=1
    local major minor patch
    IFS=. read -r major minor patch _ <<<"$out"
    # A patch of 80 or more is a test release of the next version.
    [[ "$major" == "$MAJOR" ]] && ((10#$minor <= NEWEST_MINOR && 10#${patch:-0} < 80)) ||
      unsupported "found KWin $out"
    ((10#$minor >= ORDER_MINOR)) || OLD=1
  done
  ((found)) || unsupported "no KWin version was found"
}

unsupported() {
  echo "KDE window rule skipped: $1; supported are KWin $SUPPORTED." >&2
  if [ "$command" = install ]; then
    echo "The Phone Tray window then opens as a normal window. Your window rules were not touched." >&2
  else
    echo "Your window rules were not touched. To delete the rule \"Phone Tray popup\"," \
      "use System Settings > Window Rules." >&2
  fi
  exit 3
}

# The file read and written: changes go to a copy of the real one.
work=$FILE
get() { kreadconfig6 --file "$work" --group "$1" --key "$2"; }
put() { kwriteconfig6 --file "$work" --group "$1" --key "$2" -- "$3"; }
drop() { kwriteconfig6 --file "$work" --group "$1" --key "$2" --delete; }

# One `group<TAB>key=value` line for each entry of a file.
entries() {
  [ -e "$1" ] || return 0
  awk '
    { sub(/^[ \t]+/, ""); sub(/[ \t\r]+$/, "") }
    /^$/ || /^#/ { next }
    /^\[/ { group = substr($0, 2); sub(/\].*/, "", group); next }
    {
      eq = index($0, "=")
      key = eq ? substr($0, 1, eq - 1) : $0
      sub(/[ \t]+$/, "", key)
      value = eq ? substr($0, eq + 1) : ""
      sub(/^[ \t]+/, "", value)
      print group "\t" key "=" value
    }' "$1"
}

# What must not change: everything but our group and the list of rules.
foreign() {
  entries "$1" | awk -F'\t' -v ours="$GROUP" '
    $1 == ours || $1 ~ /^\$/ { next }
    $1 == "General" && $2 ~ /^(rules|count|Order)=/ { next }
    { print }' | LC_ALL=C sort
}

# The names of the rule groups in the file, except ours.
rule_groups() {
  entries "$work" | awk -F'\t' -v ours="$GROUP" '
    $1 != ours && $1 != "General" && $1 !~ /^\$/ && !seen[$1]++ { print $1 }'
}

# The names in the given comma-separated lists, each once, one per line.
names() {
  local IFS=,
  printf '%s\n' "$*" | tr ',' '\n' | awk 'length && !seen[$0]++'
}
join() { paste -sd, -; }
without_ours() { grep -Fxv -- "$GROUP" || true; }
# Not `grep -q`: it stops reading early, which `pipefail` reports as a failure.
listed() { names "$2" | grep -Fx -- "$1" >/dev/null; }

# Groups that neither list names, in the order KWin 6.8 puts them: in front.
unlisted() {
  local known
  known=$(names "$@")
  rule_groups | LC_ALL=C sort -r |
    awk -v known="$known" 'BEGIN { n = split(known, a, "\n"); for (i = 1; i <= n; i++) k[a[i]] = 1 }
      !($0 in k)' | join
}

read_lists() {
  rules=$(get General rules)
  order=$(get General Order)
  count=$(get General count)
  [[ "$rules$order" != *\\* ]] ||
    die "A window rule has a name this script cannot rewrite; nothing was changed."
}

# A name with a comma or backslash would not survive being written into a list.
check_names() {
  if rule_groups | grep '[,\\]' >/dev/null; then
    die "A window rule has a name this script cannot rewrite; nothing was changed."
  fi
}

set_rules() {
  put General rules "$1"
  put General count "$(names "$1" | grep -c .)"
}

install_rule() {
  local i list strays
  read_lists
  # Before the lists, KWin numbered the rules: 1 to `count`.
  if ((OLD)) && [ -z "$rules$order" ] && [[ "$count" =~ ^[0-9]+$ ]]; then
    for ((i = 1; i <= 10#$count; i++)); do rules+="${rules:+,}$i"; done
  fi
  strays=$(unlisted "$rules" "$order" "$GROUP")
  # Writing `rules` with only some rules would make KWin 6.8 delete the rest.
  if ((OLD)) && [ -z "$(get General rules)$order" ] && [ -n "$(unlisted "$GROUP")" ] &&
    { [ -z "$rules" ] || [ -n "$strays" ]; }; then
    die "kwinrulesrc holds rules that it does not list; nothing was changed." \
      "Add or edit any rule in System Settings > Window Rules, press Apply, then try again."
  fi

  for ((i = 0; i < ${#RULE[@]}; i += 2)); do
    [ "$(get "$GROUP" "${RULE[i]}")" = "${RULE[i + 1]}" ] ||
      put "$GROUP" "${RULE[i]}" "${RULE[i + 1]}"
  done

  if ((OLD)) || [ -n "$rules" ]; then
    # With an `Order`, every group is a rule; without, `rules` alone says so.
    if [ -n "$order" ]; then
      check_names
      list=$(names "$strays" "$rules" "$order" "$GROUP" | join)
    else
      list=$(names "$rules" "$GROUP" | join)
    fi
    [ "$list" = "$(get General rules)" ] || set_rules "$list"
  elif ! listed "$GROUP" "$order"; then
    put General Order "$(names "$order" "$GROUP" | join)"
  fi
}

remove_rule() {
  local key list strays
  read_lists
  # Nothing of ours: leave the file alone.
  listed "$GROUP" "$rules,$order" ||
    entries "$work" | awk -F'\t' '{ print $1 }' | grep -Fx -- "$GROUP" >/dev/null || return 0
  # Every other rule must be in `rules` if it is used already, and, with an
  # `Order`, if a KWin that only reads `rules` is involved.
  list=""
  if [ -n "$order" ] && { ((OLD)) || [ -n "$(names "$rules" | without_ours)" ]; }; then
    check_names
    strays=$(unlisted "$rules" "$order" "$GROUP")
    list=$(names "$strays" "$rules" "$order" | without_ours | join)
  elif [ -n "$rules" ]; then
    list=$(names "$rules" | without_ours | join)
  fi
  if [ -n "$list" ]; then
    [ "$list" = "$rules" ] || set_rules "$list"
  elif [ -n "$rules" ]; then
    drop General rules
    drop General count
  fi
  if listed "$GROUP" "$order"; then
    list=$(names "$order" | without_ours | join)
    if [ -n "$list" ]; then put General Order "$list"; else drop General Order; fi
  fi
  while IFS= read -r key; do
    drop "$GROUP" "$key"
  done < <(entries "$work" | awk -F'\t' -v ours="$GROUP" \
    '$1 == ours { sub(/=.*/, "", $2); print $2 }')
}

# The rest models what KWin loads from `$work`, as far as other rules go.
# Keeps the names on standard input that are groups of the file.
existing() {
  awk 'FILENAME == ARGV[1] { have[$0] = 1; next } $0 in have' <(rule_groups) -
}

# KWin 6.0 to 6.7: `rules`, else the groups 1 to `count`.
load_old() {
  local rules count i
  rules=$(get General rules)
  count=$(get General count)
  if [ -n "$rules" ]; then
    names "$rules"
  elif [[ "$count" =~ ^[0-9]+$ ]]; then
    for ((i = 1; i <= 10#$count; i++)); do echo "$i"; done
  fi | existing
}

# KWin 6.8: `rules`, deleting every other group, else the groups `Order` does
# not name and then `Order`.
load_new() {
  local rules order
  rules=$(get General rules)
  order=$(get General Order)
  if [ -n "$rules" ]; then
    names "$rules"
  else
    names "$(unlisted "$order" "$GROUP")" "$order"
  fi | existing
}

# The other rules the file holds, in order.
wanted() {
  local rules order count
  rules=$(get General rules)
  order=$(get General Order)
  count=$(get General count)
  if [ -n "$rules" ]; then
    names "$rules" "$order" | existing
  elif ((OLD)) && [ -z "$order" ] && [[ "$count" =~ ^[0-9]+$ ]]; then
    load_old
  else
    load_new
  fi
}

# Would KWin still load every other rule, in order, from `$2` as from `$1`?
keeps_rules() {
  local want
  want=$(work=$1; wanted)
  in_order "$want" "$(work=$2; load_new)" || return 1
  # Without a list or a count, KWin before 6.8 had loaded no rule to keep.
  ((OLD)) && [ -n "$(work=$1; get General rules)$(work=$1; get General Order)$(work=$1; get General count)" ] ||
    return 0
  in_order "$want" "$(work=$2; load_old)"
}

# Is every line of `$1` in `$2`, in the same order?
in_order() {
  # FILENAME, not NR == FNR, which is wrong when the first one is empty.
  awk 'FILENAME == ARGV[1] { want[++n] = $0; next }
    i < n && $0 == want[i + 1] { i++ }
    END { exit i < n }' <(printf '%s' "$1") <(printf '%s' "$2")
}

reconfigure() {
  # Ask KWin to reload its rules; harmless if KWin is not running.
  # PHONE_TRAY_NO_RECONFIGURE=1 skips it (used when testing against a scratch
  # XDG_CONFIG_HOME).
  [ "${PHONE_TRAY_NO_RECONFIGURE:-}" = 1 ] && return 0
  dbus-send --session --type=method_call --dest=org.kde.KWin /KWin \
    org.kde.KWin.reconfigure >/dev/null 2>&1 || true
}

sum() { if [ -e "$1" ]; then sha256sum <"$1"; fi; }

# Make the change on a copy, check it, and only then put it in place, so a
# failed or interrupted write leaves the file as it was.
change() {
  local target before
  # A linked file stays a link.
  target=$(readlink -m -- "$FILE")
  [ "$command" = install ] || [ -e "$target" ] || return 0
  mkdir -p -- "${target%/*}"
  stage=$(mktemp "$target.phone-tray.XXXXXX")
  trap 'rm -f -- "$stage"' EXIT
  before=$(sum "$target")
  if [ -e "$target" ]; then cp -p -- "$target" "$stage"; fi

  work=$stage
  "${command}_rule"

  if cmp -s -- "$stage" "$target" || { [ ! -e "$target" ] && [ ! -s "$stage" ]; }; then
    return 0
  fi
  [ "$(foreign "$target")" = "$(foreign "$stage")" ] &&
    keeps_rules "$target" "$stage" ||
    die "The change would have lost or altered another window rule; kwinrulesrc was left as it was."
  [ "$(sum "$target")" = "$before" ] ||
    die "kwinrulesrc changed while it was being edited; nothing was changed. Try again."
  if [ ! -e "$FILE.before-phone-tray" ] && [ ! -L "$FILE.before-phone-tray" ] &&
    [ -n "$(work=$target rule_groups)" ]; then
    (umask 077; cp -- "$target" "$FILE.before-phone-tray")
  fi
  mv -fT -- "$stage" "$target"
  reconfigure
}

# Read without the KDE tools, which an unsupported Plasma may not have.
value() {
  entries "$FILE" | awk -F'\t' -v group="$1" -v key="$2=" \
    '$1 == group && index($2, key) == 1 { print substr($2, length(key) + 1) }'
}

if [ "$command" = status ]; then
  if [ -n "$(value General rules)" ]; then
    echo "rules: $(value General rules)"
  else
    echo "Order: $(value General Order)"
  fi
  for key in "${SHOWN[@]}"; do
    printf '%s=%s\n' "$key" "$(value "$GROUP" "$key")"
  done
  exit 0
fi

check_version
need kwriteconfig6
need kreadconfig6
# Not inside `if` or `||`, which would switch `set -e` off within.
change
if [ "$command" = install ]; then
  echo "Installed KWin rule '$GROUP' for app id '$APP_ID'. Reopen the Phone Tray window."
else
  echo "Removed KWin rule '$GROUP'."
fi
