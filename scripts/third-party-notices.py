#!/usr/bin/env python3
"""Write THIRD-PARTY-LICENSES: the notices of what is inside the Linux binary.

    third-party-notices.py OUTPUT [BINARY]

Covers the locked crates linked into the binary (not build tools, not
procedural macros), the C library libdbus, the embedded fonts and the Rust
standard library. Every licence text is copied from the crate, the toolchain
or scripts/license-texts/; nothing is invented.

A crate without a licence file needs an entry in
scripts/license-texts/upstream/index.json, keyed "name version":
  texts           licence files of its repository at the released commit,
                  copied unmodified into that folder, with their source URLs
  source_headers  a source file of the crate whose leading comment is its
                  licence notice
  none_found      no licence text exists to copy; the crate is listed as such
The script fails for a crate with neither a text nor an entry, so a dependency
change cannot drop a notice silently. With BINARY, fail unless the fonts listed here are exactly the fonts
found in it.

Needs only Python's standard library and `cargo metadata` (offline). Run it
with scripts/build-notices.sh, so the toolchain is the one the release uses.
"""

import json
import pathlib
import re
import struct
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
UPSTREAM = ROOT / "scripts/license-texts/upstream"
TARGET = "x86_64-unknown-linux-gnu"
NOTICE_PREFIXES = ("LICENSE", "LICENCE", "COPYING", "COPYRIGHT", "NOTICE", "UNLICENSE")

# libdbus headers under an MIT-style licence instead of the dual licence.
PERMISSIVE_HEADERS = ("dbus-server-launchd.h", "dbus-test-tap.h")

# The fonts compiled into the binary: (crate, path in it, note).
FONTS = [
    (
        "sctk-adwaita",
        "src/title/Cantarell-Regular.ttf",
        "Licensed under the SIL Open Font License 1.1, whose text appears below.",
    ),
    (
        "iced_graphics",
        "fonts/Iced-Icons.ttf",
        "The font names no licence. The crate that ships it declares MIT and has\n"
        "no licence file. No further claim is made here.",
    ),
]


def run(*command):
    return subprocess.run(
        command, cwd=ROOT, check=True, capture_output=True, text=True
    ).stdout


def linked_crates():
    """The packages whose code ends up in the binary, sorted."""
    metadata = json.loads(
        run(
            "cargo", "metadata", "--format-version", "1", "--offline", "--locked",
            "--filter-platform", TARGET,
        )
    )
    packages = {p["id"]: p for p in metadata["packages"]}
    nodes = {n["id"]: n for n in metadata["resolve"]["nodes"]}
    root = metadata["resolve"]["root"]
    seen, todo = set(), [root]
    while todo:
        package = todo.pop()
        is_macro = any("proc-macro" in t["kind"] for t in packages[package]["targets"])
        if package in seen or is_macro:
            continue
        seen.add(package)
        for dep in nodes[package]["deps"]:
            if any(kind["kind"] is None for kind in dep["dep_kinds"]):
                todo.append(dep["pkg"])
    seen.discard(root)
    return sorted((packages[i] for i in seen), key=lambda p: (p["name"], p["version"]))


def folder(package):
    return pathlib.Path(package["manifest_path"]).parent


def read(path):
    text = path.read_text(encoding="utf-8", errors="replace")
    return "\n".join(line.rstrip() for line in text.splitlines()).strip("\n")


def notice_files(package):
    files = {
        p
        for p in folder(package).iterdir()
        if p.is_file() and p.name.upper().startswith(NOTICE_PREFIXES)
    }
    if package["license_file"]:
        files.add(folder(package) / package["license_file"])
    return sorted(files)


def font_names(data):
    """Entries of a TrueType font's name table, by name id."""
    for i in range(struct.unpack(">H", data[4:6])[0]):
        tag, _, offset, length = struct.unpack(">4sIII", data[12 + 16 * i : 28 + 16 * i])
        if tag != b"name":
            continue
        table = data[offset : offset + length]
        _, count, strings = struct.unpack(">HHH", table[:6])
        names = {}
        for j in range(count):
            platform, _, _, name, size, at = struct.unpack(">6H", table[6 + 12 * j : 18 + 12 * j])
            raw = table[strings + at : strings + at + size]
            text = raw.decode("utf-16-be" if platform in (0, 3) else "latin-1")
            names.setdefault(name, " ".join(text.split()))
        return names
    return {}


def check_fonts(crates, binary):
    data = binary.read_bytes()
    listed = {(crate, path) for crate, path, _ in FONTS}
    found = set()
    for package in crates:
        for pattern in ("*.ttf", "*.otf"):
            for font in folder(package).rglob(pattern):
                if font.read_bytes() in data:
                    found.add((package["name"], font.relative_to(folder(package)).as_posix()))
    if found != listed:
        sys.exit(f"error: fonts in the binary {sorted(found)} differ from those listed {sorted(listed)}")


def heading(title):
    return ["", "=" * 78, title, "=" * 78, ""]


def libdbus(crate):
    vendor = folder(crate) / "vendor/dbus"
    build = (folder(crate) / "build_vendored.rs").read_text()
    sources = sorted(set(re.findall(r'"\./(vendor/dbus/dbus/[\w.-]+\.c)"', build)))
    if not sources:
        sys.exit("error: no libdbus sources found in build_vendored.rs")
    holders, permissive = set(), []
    for path in [folder(crate) / s for s in sources] + sorted((vendor / "dbus").glob("*.h")):
        text = path.read_text(errors="replace")
        found = re.findall(r"^[ /]?\*\s*(Copyright[^\n]*?)\s*$", text, re.M)
        holders.update(found)
        if "either version 2 of the License, or" in text:
            continue
        if path.suffix == ".c":
            sys.exit(f"error: {path.name} does not offer GPL-2.0-or-later")
        # A header under another licence: its notice is copied below.
        notice = re.search(r"/\*(?:(?!\*/).)*?Permission is hereby granted.*?\*/", text, re.S)
        if path.name not in PERMISSIVE_HEADERS or not notice:
            sys.exit(f"error: {path.name} has a licence that is not covered yet")
        permissive += ["", f"--- notice in vendor/dbus/dbus/{path.name} ---", "", notice.group(0)]
    tcl = re.search(
        r"/\*\n \* The following copyright applies to code from the Tcl.*?\*/",
        (vendor / "dbus/dbus-hash.c").read_text(errors="replace"),
        re.S,
    )
    if not tcl:
        sys.exit("error: the Tcl notice in dbus-hash.c was not found")
    return (
        heading("libdbus (C library, built in by the crate libdbus-sys)")
        + [
            "libdbus is offered under the Academic Free License 2.1 or the GNU General",
            "Public License version 2 or later. Phone Tray uses it under the GNU General",
            "Public License, version 2 or later (here: version 3, see LICENSE).",
            "",
            "Copyright lines of the compiled source files:",
            "",
        ]
        + sorted(holders)
        + ["", "--- vendor/dbus/COPYING ---", "", read(vendor / "COPYING")]
        + ["", "--- notice in vendor/dbus/dbus/dbus-hash.c ---", "", tcl.group(0)]
        + permissive
    )


def fonts(crates):
    out = heading("Embedded fonts")
    for name, path, note in FONTS:
        package = next(p for p in crates if p["name"] == name)
        names = font_names((folder(package) / path).read_bytes())
        out += [
            f"{names.get(1, path)} (from {name} {package['version']}, {path})",
            f"Copyright notice in the font: {names.get(0, '(none)')}",
            f"Licence named in the font: {names.get(13, '(none)')}",
            note,
            "",
        ]
    out += ["--- SIL Open Font License 1.1 (for Cantarell) ---", ""]
    return out + [read(ROOT / "scripts/license-texts/OFL-1.1.txt")]


def standard_library():
    docs = pathlib.Path(run("rustc", "--print", "sysroot").strip()) / "share/doc/rust"
    out = heading(f"Rust standard library ({run('rustc', '--version').split()[1]})")
    out += [
        "Licensed under MIT or Apache-2.0. The files below come with the toolchain.",
        "The toolchain ships no separate notices for the libraries that the standard",
        "library itself builds on.",
    ]
    for name in ("COPYRIGHT", "LICENSE-MIT", "LICENSE-APACHE"):
        out += ["", f"--- {name} ---", "", read(docs / name)]
    return out


def source_header(path):
    """The comment block at the top of a source file, unmodified."""
    lines = []
    for line in path.read_text(encoding="utf-8").splitlines():
        if line != "//" and not line.startswith("// "):
            break
        lines.append(line)
    return "\n".join(lines)


def licence_texts(package, label, index):
    """(where it is from, text) for each licence text of one package."""
    texts = [(path.name, read(path)) for path in notice_files(package)]
    if texts:
        if any(label in index[kind] for kind in index):
            sys.exit(
                f"error: {label} ships its own notice files and also has an entry "
                "in index.json. Remove the entry and its files."
            )
        return texts
    if label in index["texts"]:
        return [
            (entry["url"], read(UPSTREAM / entry["file"]))
            for entry in index["texts"][label]["files"]
        ]
    if label in index["source_headers"]:
        path = index["source_headers"][label]
        header = source_header(folder(package) / path)
        if "Copyright" not in header:
            sys.exit(f"error: no notice at the top of {path} of {label}")
        return [(f"header of {path}", header)]
    if label in index["none_found"]:
        return []
    sys.exit(
        f"error: {label} ships no licence file and has no entry in "
        "scripts/license-texts/upstream/index.json. Add its repository's licence "
        "files at the released commit, or list it under none_found."
    )


def crate_notices(crates):
    """The crate list, then each distinct licence text once."""
    index = json.loads((UPSTREAM / "index.json").read_text())
    texts = {}  # text -> (number, [who])
    listing, missing = [], []
    for package in crates:
        label = f"{package['name']} {package['version']}"
        declared = package["license"] or f"see {package['license_file']}"
        numbers = []
        for source, text in licence_texts(package, label, index):
            number, users = texts.setdefault(text, (len(texts) + 1, []))
            users.append(f"{label} ({source})")
            numbers.append(f"[{number}]")
        if not numbers:
            missing.append(f"{label}: {declared}; {package['repository']}")
        listing.append(f"{label}: {declared}; texts {' '.join(numbers) or 'none'}")
    labels = {f"{p['name']} {p['version']}" for p in crates}
    for kind in ("texts", "source_headers", "none_found"):
        stale = set(index[kind]) - labels
        if stale:
            sys.exit(f"error: index.json {kind} names crates not in the binary: {sorted(stale)}")
    used = {entry["file"] for crate in index["texts"].values() for entry in crate["files"]}
    orphans = {p.name for p in UPSTREAM.iterdir()} - used - {"index.json"}
    if orphans:
        sys.exit(f"error: files in {UPSTREAM.name}/ that index.json does not name: {sorted(orphans)}")
    out = heading(f"Rust crates ({len(listing)})") + listing
    out += heading(f"Crates for which no licence text was found ({len(missing)})") + missing
    for text, (number, users) in texts.items():
        out += heading(f"Text [{number}], of:") + users + ["", text]
    return out, missing


def main():
    if len(sys.argv) not in (2, 3):
        sys.exit(__doc__)
    crates = linked_crates()
    if len(sys.argv) == 3:
        check_fonts(crates, pathlib.Path(sys.argv[2]))
    listed, missing = crate_notices(crates)
    out = [
        "Third-party notices for the Phone Tray binary (x86_64 Linux).",
        "Generated by scripts/third-party-notices.py; do not edit.",
        "",
        "Phone Tray itself is licensed under GPL-3.0-or-later (see LICENSE).",
        "adb and scrcpy are separate programs installed on the computer. They are",
        "not part of Phone Tray and are not bundled with it.",
    ]
    out += libdbus(next(p for p in crates if p["name"] == "libdbus-sys"))
    out += fonts(crates) + listed + standard_library()
    pathlib.Path(sys.argv[1]).write_text("\n".join(out) + "\n", encoding="utf-8")
    print(f"{len(crates)} crates, {len(missing)} without a licence text:", *missing, sep="\n  ")


if __name__ == "__main__":
    main()
