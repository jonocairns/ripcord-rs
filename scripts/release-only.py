"""Recognise a Release Please bump from committed blobs, regardless of branch name."""

import re
import subprocess
import sys
import tomllib


def read(ref, path):
    return subprocess.check_output(["git", "show", f"{ref}:{path}"]).decode()


def release_only(base, paths):
    members = tomllib.loads(read(base, "Cargo.toml"))["workspace"]["members"]
    manifests = {f"{member}/Cargo.toml" for member in members}
    metadata = {"version.txt", ".release-please-manifest.json", "CHANGELOG.md",
                "Cargo.lock", "ios/preview.yml"}
    if paths != manifests | metadata:
        return False
    # Reject additions, deletions and mode changes before comparing contents.
    if subprocess.check_output(["git", "diff", "--no-renames", "--summary", base, "HEAD"]):
        return False

    old, new = (read(ref, "version.txt").removesuffix("\n") for ref in (base, "HEAD"))
    if not all(re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", v) for v in (old, new)):
        return False
    if tuple(map(int, new.split("."))) <= tuple(map(int, old.split("."))):
        return False
    if read("HEAD", ".release-please-manifest.json") != f'{{".":"{new}"}}\n':
        return False

    # Reconstruct only the package headers. Dependencies can share the old version.
    lock = read(base, "Cargo.lock")
    for path in manifests:
        cargo = read(base, path)
        name = tomllib.loads(cargo)["package"]["name"]
        header = f'name = "{name}"\nversion = "{old}"\n'
        bumped = f'name = "{name}"\nversion = "{new}"\n'
        if read("HEAD", path) != cargo.replace("[package]\n" + header, "[package]\n" + bumped, 1):
            return False
        block = "[[package]]\n" + header
        if lock.count(block) != 1 or block + "source =" in lock:
            return False
        lock = lock.replace(block, "[[package]]\n" + bumped)
    if read("HEAD", "Cargo.lock") != lock:
        return False

    ios = read(base, "ios/preview.yml")
    marker = f"        MARKETING_VERSION: {old} # x-release-please-version\n"
    expected = ios.replace(marker, marker.replace(old, new))
    if ios.count(marker) != 2 or read("HEAD", "ios/preview.yml") != expected:
        return False

    title = "# Changelog\n\n"
    history = read(base, "CHANGELOG.md").removeprefix(title)
    log = read("HEAD", "CHANGELOG.md")
    if not log.startswith(f"{title}## [{new}](") or not log.endswith(history):
        return False
    entry = log.removeprefix(title).removesuffix(history)
    return bool(entry.partition("\n")[2].strip()) and "\n## " not in entry


sys.exit(0 if release_only(sys.argv[1], {line.rstrip("\n") for line in sys.stdin}) else 1)
