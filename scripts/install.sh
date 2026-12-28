#!/usr/bin/env bash
# Install or remove Phone Tray for the current user. No root.
#
#   ./install.sh               install from this release folder
#   ./install.sh --bin PATH    set up a Phone Tray binary you already have
#                              (for example from `cargo install`), not a copy
#   ./install.sh --uninstall   remove it (your settings stay)
#
# It puts the program in ~/.local/bin and adds a menu entry, the icon and the
# licences under ~/.local/share. It starts Phone Tray at login (an XDG
# autostart entry; skip with --no-autostart; turn off later in System Settings >
# Autostart). On KDE Plasma it also adds the window rule that makes the window
# behave like a tray popup (kwin-rule.sh; skip with --no-kwin-rule).
#
# Phone Tray uses adb and scrcpy installed on this computer. If either is
# missing, this script says so and stops without installing anything.
#
# If the Flatpak of Phone Tray is installed, its settings and recently opened
# apps are moved over and the Flatpak is removed.
set -euo pipefail
# `cd` must neither search other folders nor print.
unset CDPATH
# New files are not writable by others; private folders use 077.
umask 022

ID=io.gitlab.amin_aghabeiki.PhoneTray
HERE="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"

warn() { printf '\033[1;33mWarning:\033[0m %s\n' "$*" >&2; }
die() { warn "$*"; exit 1; }

kwin_rule=1
autostart=1
uninstall=0
external=""
while (( $# )); do
  case "$1" in
    --uninstall) uninstall=1 ;;
    --no-kwin-rule) kwin_rule=0 ;;
    --no-autostart) autostart=0 ;;
    --bin) [[ -n "${2:-}" ]] || die "--bin needs the path of the binary."; external="$2"; shift ;;
    --bin=*) external="${1#--bin=}"; [[ -n "$external" ]] || die "--bin needs the path of the binary." ;;
    -h|--help) sed -n '2,20p' -- "${BASH_SOURCE[0]}"; exit 0 ;;
    *) echo "Unknown option: $1" >&2; exit 2 ;;
  esac
  shift
done

[[ "${HOME:-}" == /* ]] || die "HOME is not set to a full path."
# A relative XDG directory is ignored, as the app ignores it.
base() { if [[ "${1:-}" == /* ]]; then printf '%s' "$1"; else printf '%s' "$2"; fi; }
CONFIG=$(base "${XDG_CONFIG_HOME:-}" "$HOME/.config")
STATE=$(base "${XDG_STATE_HOME:-}" "$HOME/.local/state")
CACHE=$(base "${XDG_CACHE_HOME:-}" "$HOME/.cache")
DATA=$(base "${XDG_DATA_HOME:-}" "$HOME/.local/share")

COPY="$HOME/.local/bin/phone-tray"
MENU="$DATA/applications/$ID.desktop"
ICON="$DATA/icons/hicolor/64x64/apps/$ID.png"
METAINFO="$DATA/metainfo/$ID.metainfo.xml"
LICENSES="$DATA/licenses/$ID"
# Says whether the installed program is our copy, which uninstall removes.
RECORD="$DATA/phone-tray/installed"
AUTOSTART="$CONFIG/autostart/$ID.desktop"
OLD="$HOME/.var/app/$ID"

flatpak_installed() {
  command -v flatpak >/dev/null && flatpak info "$1" "$ID" >/dev/null 2>&1
}

# Phone Tray holds a lock while it runs, in its cache folder. It is never
# killed: it could not give the phone's screen back.
LOCKS=("$CACHE/phone-tray/phone-tray.lock")
for lock in "$HOME/.cache/phone-tray/phone-tray.lock" "$OLD/cache/phone-tray/phone-tray.lock"; do
  [[ "$lock" -ef "${LOCKS[0]}" || "$lock" == "${LOCKS[0]}" ]] || LOCKS+=("$lock")
done
running() {
  die "Phone Tray is running. Choose Quit in its tray menu, then run this again."
}
command -v flock >/dev/null || die "flock (from util-linux) is needed."
for lock in "${LOCKS[@]}"; do
  if [[ -e "$lock" ]] && ! { flock -n 9; } 9<"$lock"; then running; fi
done
if command -v flatpak >/dev/null &&
  [[ $'\n'"$(flatpak ps --columns=application 2>/dev/null)"$'\n' == *$'\n'"$ID"$'\n'* ]]; then
  running
fi

# Hold the locks until this script ends, so Phone Tray cannot start halfway.
hold_locks() {
  local lock other fd held=()
  (umask 077; mkdir -p "$CACHE/phone-tray"; : >> "${LOCKS[0]}")
  for lock in "${LOCKS[@]}"; do
    [[ -e "$lock" ]] || continue
    # The same file spelled differently must be locked only once.
    for other in ${held[@]+"${held[@]}"}; do
      [[ ! "$lock" -ef "$other" ]] || continue 2
    done
    exec {fd}<"$lock"
    flock -n "$fd" || running
    held+=("$lock")
  done
}

starts_flatpak() {
  [[ -f "$AUTOSTART" ]] && grep -q "^Exec=flatpak run .*$ID" "$AUTOSTART"
}

# Any sign of KDE Plasma, also one too old for the rule, so it can say so.
kde() {
  local tool
  for tool in kwin_wayland kwin_x11 kwriteconfig6 kwriteconfig5; do
    ! command -v "$tool" >/dev/null || return 0
  done
  return 1
}
# Exit status 3 means this KWin version is not supported; kwin-rule.sh has
# said so.
kwin_rule_script() { bash "$HERE/kwin-rule.sh" "$1" || (( $? == 3 )); }

if (( uninstall )); then
  flatpak_scope=""
  if flatpak_installed --user; then flatpak_scope=user
  elif flatpak_installed --system; then flatpak_scope=system
  fi
  # Without our record, the shared autostart entry and KDE rule are the
  # Flatpak's.
  if [[ -n "$flatpak_scope" && ! -f "$RECORD" ]]; then
    remove="flatpak uninstall --$flatpak_scope $ID"
    [[ "$flatpak_scope" == user ]] || remove="sudo $remove"
    die "This script has not installed Phone Tray; its Flatpak is installed. Nothing was changed. Remove the Flatpak with: $remove"
  fi
  hold_locks
  found=0
  if [[ -f "$RECORD" && "$(cat "$RECORD")" == copied ]]; then
    if [[ -e "$COPY" || -L "$COPY" ]]; then found=1; rm -f "$COPY"; fi
  elif [[ -e "$COPY" || -L "$COPY" ]]; then
    echo "Left $COPY in place: this installer did not put it there."
  fi
  files=("$MENU" "$ICON" "$METAINFO" "$RECORD"
    "$LICENSES/LICENSE" "$LICENSES/THIRD-PARTY-LICENSES")
  # An autostart entry that starts the Flatpak stays with it.
  if [[ -z "$flatpak_scope" ]] || ! starts_flatpak; then files+=("$AUTOSTART"); fi
  for file in "${files[@]}"; do
    if [[ -e "$file" || -L "$file" ]]; then found=1; rm -f "$file"; fi
  done
  rmdir "$LICENSES" "$DATA/phone-tray" 2>/dev/null || true
  if [[ -z "$flatpak_scope" ]] && (( kwin_rule )) && kde && [[ -f "$HERE/kwin-rule.sh" ]]; then
    kwin_rule_script remove || warn "Could not remove the KWin rule."
  fi
  if (( found )); then
    echo "Phone Tray removed. Its settings and recents are kept in"
    echo "$CONFIG/phone-tray and $STATE/phone-tray; delete them to remove those too."
  else
    echo "Nothing was installed by this script."
  fi
  if [[ -n "$flatpak_scope" ]]; then
    echo "The Flatpak is still installed; its KDE window rule was kept."
  fi
  exit 0
fi

# adb and scrcpy are required on the computer itself (not bundled).
missing=()
command -v adb >/dev/null || missing+=(adb)
if ! command -v scrcpy >/dev/null; then
  missing+=(scrcpy)
# Read the help text first: with pipefail, `grep -q` closing the pipe early
# would make scrcpy fail with SIGPIPE and look like an old version.
elif ! help=$(scrcpy --help 2>/dev/null) || [[ "$help" != *--display-ime-policy* ||
  "$help" != *--keep-active* || "$help" != *--flex-display* ]]; then
  warn "Your scrcpy is too old; Phone Tray needs scrcpy 4.0 or newer."
  echo "See https://github.com/Genymobile/scrcpy/blob/master/doc/linux.md" >&2
  exit 1
fi
if (( ${#missing[@]} )); then
  warn "Phone Tray needs adb and scrcpy. Missing: ${missing[*]}."
  cat >&2 <<'HINT'
Install them, then run this script again:
  Arch:          sudo pacman -S android-tools scrcpy
  Fedora:        sudo dnf install android-tools   (adb only)
  Debian/Ubuntu: sudo apt install adb             (adb only)
Fedora does not ship scrcpy, and Debian and Ubuntu may ship an old one. Install
scrcpy 4.0 or newer as described at
https://github.com/Genymobile/scrcpy/blob/master/doc/linux.md
HINT
  exit 1
fi

# At login the app gets the session's PATH, which may be shorter than this one.
folders=""
for tool in adb scrcpy; do
  folder=$(command -v "$tool")
  folder=${folder%/*}
  case "$folder" in
    /usr/bin|/usr/local/bin|/bin) ;;
    *) [[ " $folders " == *" $folder "* ]] || folders+="${folders:+ }$folder" ;;
  esac
done

# The files to install: from the release folder, checked, or from a checkout.
if [[ ! -e "$HERE/SHA256SUMS" && -f "$HERE/../Cargo.toml" ]]; then
  [[ -n "$external" ]] ||
    die "This is a source checkout. Use --bin PATH with a built binary, or a release folder."
  desktop="$HERE/../packaging/$ID.desktop"
  icon="$HERE/../assets/phone-tray.png"
  metainfo="$HERE/../packaging/$ID.metainfo.xml"
  texts="$HERE/.."
else
  [[ -f "$HERE/SHA256SUMS" ]] || die "SHA256SUMS is missing; download again."
  (cd "$HERE" && sha256sum --quiet -c SHA256SUMS) || die "Checksum mismatch; download again."
  desktop="$HERE/$ID.desktop"
  icon="$HERE/$ID.png"
  metainfo="$HERE/$ID.metainfo.xml"
  texts="$HERE"
fi
for file in "$desktop" "$icon" "$metainfo" "$texts/LICENSE" "$texts/THIRD-PARTY-LICENSES" \
  "$HERE/kwin-rule.sh"; do
  [[ -f "$file" ]] || die "$file is missing; download again."
done

if [[ -n "$external" ]]; then
  [[ -f "$external" && -x "$external" ]] || die "$external is not a program."
  program="$(cd -- "$(dirname -- "$external")" && pwd)/$(basename -- "$external")"
else
  [[ -f "$HERE/phone-tray" ]] || die "No phone-tray binary next to this script."
  program="$COPY"
fi
# A desktop entry cannot name these.
[[ "$program" != *[[:cntrl:]=]* ]] ||
  die "The path of the program must not contain = or control characters: $program"

TARGETS=("$COPY" "$MENU" "$ICON" "$METAINFO" "$LICENSES/LICENSE"
  "$LICENSES/THIRD-PARTY-LICENSES" "$AUTOSTART" "$RECORD"
  "$CONFIG/phone-tray/config.toml" "$STATE/phone-tray/history.json")
for file in "${TARGETS[@]}"; do
  [[ ! -d "$file" ]] || die "$file is a folder; move it away first."
done

hold_locks

# A failed write leaves no half file of this run behind.
cleanup() {
  local file
  for file in "${TARGETS[@]}"; do rm -f "$file.new.$$"; done
}
trap cleanup EXIT

# Replace `$3` with a copy of `$2` with mode `$1`, never leaving half a file.
put() {
  mkdir -p "$(dirname "$3")"
  cp "$2" "$3.new.$$"
  chmod "$1" "$3.new.$$"
  mv -fT "$3.new.$$" "$3"
}
# Quote a program path for the `Exec` key: the quoting rule, then the escape
# rule for all string values, then `%`.
exec_value() {
  local s=$1
  s=${s//\\/\\\\}
  s=${s//\"/\\\"}
  s=${s//\`/\\\`}
  s=${s//\$/\\\$}
  s=${s//\\/\\\\}
  s=${s//%/%%}
  printf '"%s"' "$s"
}
# Write a desktop entry with the lines given on standard input.
entry() {
  mkdir -p "$(dirname "$1")"
  cat > "$1.new.$$"
  mv -fT "$1.new.$$" "$1"
}

previous=""
if [[ -f "$RECORD" ]]; then previous=$(cat "$RECORD"); fi
# A free name beside `$1`: `$1.before-<what>-<date>-<n>`.
backup_name() {
  local name n=1
  name="$1.before-$2-$(date +%Y%m%d-%H%M%S)"
  while [[ -e "$name-$n" || -L "$name-$n" ]]; do n=$((n + 1)); done
  printf '%s' "$name-$n"
}
if [[ -z "$external" ]]; then
  # A program we did not put there is kept, without the right to run.
  if [[ "$previous" != copied && ( -e "$COPY" || -L "$COPY" ) ]] &&
    ! cmp -s -- "$HERE/phone-tray" "$COPY"; then
    backup=$(backup_name "$COPY" install)
    cp -Pp "$COPY" "$backup"
    [[ -L "$backup" ]] || chmod a-x "$backup"
    echo "Kept the earlier $COPY as $backup."
  fi
  put 755 "$HERE/phone-tray" "$COPY"
  kind=copied
else
  if [[ "$previous" == copied && ! "$program" -ef "$COPY" ]]; then rm -f "$COPY"; fi
  kind=external
fi
echo "$kind" | entry "$RECORD"
put 644 "$icon" "$ICON"
put 644 "$metainfo" "$METAINFO"
put 644 "$texts/LICENSE" "$LICENSES/LICENSE"
put 644 "$texts/THIRD-PARTY-LICENSES" "$LICENSES/THIRD-PARTY-LICENSES"
while IFS= read -r line; do
  if [[ "$line" == Exec=* ]]; then line="Exec=$(exec_value "$program")"; fi
  printf '%s\n' "$line"
done < "$desktop" | entry "$MENU"
# Icon themes notice new files by the folder's time.
touch "$DATA/icons/hicolor"

# Move the Flatpak's settings and recents over. They are newer than native
# files, which are kept as a backup. The marker lists what was moved, so a
# later run does not put old files over newer ones.
MARKER="$OLD/.moved-to-native"
from_flatpak=0
if flatpak_installed --user; then from_flatpak=1; fi
move_over() {
  local from="$OLD/$1" to="$2" sum backup
  [[ -f "$from" ]] || return 0
  sum="$(sha256sum < "$from") $1"
  if [[ -f "$MARKER" ]] && grep -Fxq -- "$sum" "$MARKER"; then return 0; fi
  if [[ -f "$to" ]] && cmp -s "$from" "$to"; then
    :
  elif [[ -e "$to" ]] && (( ! from_flatpak )) && [[ "$to" -nt "$from" ]]; then
    echo "Kept $to: it is newer than the file left by the Flatpak ($from)."
  else
    (umask 077; mkdir -p "$(dirname "$to")")
    if [[ -e "$to" || -L "$to" ]]; then
      backup=$(backup_name "$to" flatpak)
      # A link is kept as a link.
      cp -Pp "$to" "$backup"
      echo "Saved your earlier $to as $backup."
    fi
    cp -p "$from" "$to.new.$$"
    mv -fT "$to.new.$$" "$to"
    echo "Copied $from to $to."
  fi
  printf '%s\n' "$sum" >> "$MARKER"
}
move_over config/phone-tray/config.toml "$CONFIG/phone-tray/config.toml"
move_over .local/state/phone-tray/history.json "$STATE/phone-tray/history.json"

if (( autostart )); then
  entry "$AUTOSTART" <<DESKTOP
[Desktop Entry]
Type=Application
Name=Phone Tray
Comment=Start Phone Tray at login
Exec=$(exec_value "$program")
Icon=$ID
Terminal=false
X-GNOME-Autostart-enabled=true
DESKTOP
  echo "Phone Tray will start at login (turn off in System Settings > Autostart)."
elif starts_flatpak; then
  rm -f "$AUTOSTART"
fi

if (( kwin_rule )) && kde; then
  kwin_rule_script install || warn "Could not add the KWin rule."
fi

# Everything native is in place, so this is the last change: the Flatpak can
# go. Its data stays.
if (( from_flatpak )); then
  if flatpak uninstall --user -y "$ID"; then
    echo "Removed the Flatpak of Phone Tray."
  else
    warn "Could not remove the Flatpak. Remove it with: flatpak uninstall --user $ID"
  fi
fi
if flatpak_installed --system; then
  warn "A system-wide Flatpak is also installed: sudo flatpak uninstall --system $ID"
fi

echo
echo "Phone Tray is installed. Start it from your app menu, or run:"
printf '  %q\n' "$program"
if [[ -z "$external" && ":${PATH:-}:" != *":$HOME/.local/bin:"* ]]; then
  echo "$HOME/.local/bin is not in your PATH; the menu entry does not need it."
fi
if [[ -n "$folders" ]]; then
  echo "Note: adb or scrcpy is in $folders; your login session's PATH needs that folder too, or Phone Tray will say the tool is missing."
fi
if [[ -d "$OLD" ]]; then
  echo "The Flatpak's old data is in $OLD; you can delete that folder."
fi
