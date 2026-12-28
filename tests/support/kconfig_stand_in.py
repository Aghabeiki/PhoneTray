#!/usr/bin/python3 -I
"""Stands in for kreadconfig6 and kwriteconfig6 (the build image has neither).

Writes a file as KConfig does for what the tests use: groups and keys sorted,
`[$Version]` first, no comments, values trimmed. The tests run again with the
host's real tools where it has them.
"""
import os
import sys


def load(path):
    groups = {}
    group = None
    try:
        with open(path, encoding="utf-8") as file:
            lines = file.read().split("\n")
    except FileNotFoundError:
        return groups
    for line in lines:
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        if line.startswith("["):
            group = line[1:-1]
        else:
            key, _, value = line.partition("=")
            groups.setdefault(group, {})[key.strip()] = value.strip()
    return groups


def main():
    args = sys.argv[1:]
    options = {}
    values = []
    while args:
        arg = args.pop(0)
        if arg in ("--file", "--group", "--key"):
            options[arg[2:]] = args.pop(0)
        elif arg == "--delete":
            options["delete"] = True
        elif arg == "--":
            values.extend(args)
            break
        elif arg.startswith("-"):
            sys.exit(f"Unknown option '{arg.lstrip('-')}'.")
        else:
            values.append(arg)
    path, group, key = options["file"], options["group"], options["key"]
    if not path.startswith("/"):
        path = os.path.join(os.environ["XDG_CONFIG_HOME"], path)
    groups = load(path)
    if os.path.basename(sys.argv[0]) == "kreadconfig6":
        print(groups.get(group, {}).get(key, ""))
        return
    if options.get("delete"):
        groups.get(group, {}).pop(key, None)
    else:
        groups.setdefault(group, {})[key] = values[0]
    blocks = []
    for name in sorted(groups, key=lambda g: (not g.startswith("$"), g)):
        if groups[name]:
            entries = "".join(f"{k}={v}\n" for k, v in sorted(groups[name].items()))
            blocks.append(f"[{name}]\n{entries}")
    with open(path, "w", encoding="utf-8") as file:
        file.write("\n".join(blocks))


main()
