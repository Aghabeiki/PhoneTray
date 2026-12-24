#!/usr/bin/env bash
# Read `objdump -p -T` of the release binary on standard input. Fail if it needs
# a shared library beyond glibc and libgcc_s, or a glibc newer than 2.35
# (Ubuntu 22.04). Graphics libraries are loaded at run time and do not show here.
set -euo pipefail
MAX=2.35
listing=$(cat)

needed=$(sed -n 's/^ *NEEDED *//p' <<<"$listing")
[[ -n "$needed" ]] || { echo "error: no NEEDED entries: not an objdump listing" >&2; exit 1; }
while read -r lib; do
  case "$lib" in
    libc.so.6|libm.so.6|libdl.so.2|libpthread.so.0|librt.so.1|ld-linux-x86-64.so.2|libgcc_s.so.1) ;;
    *) echo "error: the binary needs $lib" >&2; exit 1 ;;
  esac
done <<<"$needed"

# GLIBC_ABI_* marks need a newer loader without naming a version.
if grep -q 'GLIBC_ABI_' <<<"$listing"; then
  echo "error: the binary needs a GLIBC_ABI_ feature newer than glibc $MAX" >&2
  exit 1
fi
newest=$(grep -o 'GLIBC_[0-9][0-9.]*' <<<"$listing" | sed 's/GLIBC_//' | sort -V | tail -1)
if [[ $(printf '%s\n%s\n' "$newest" "$MAX" | sort -V | tail -1) != "$MAX" ]]; then
  echo "error: the binary needs glibc $newest; at most $MAX is allowed" >&2
  exit 1
fi
echo "Linkage: glibc $newest or newer; libraries: $(tr '\n' ' ' <<<"$needed")"
