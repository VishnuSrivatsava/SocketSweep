#!/usr/bin/env python3
"""Collect a tagged build's installers and write SHA256SUMS over exactly them.

The release job runs this after downloading the build artifacts. It fails if
an installer is missing, duplicated, empty or unexpected, so the checksum file
always lists the full set that is attached to the release.
"""
import argparse
import hashlib
from pathlib import Path
import shutil


def expected_names(version):
    stem = f"SocketSweep_{version}"
    return sorted([
        f"{stem}_amd64.AppImage",
        f"{stem}_amd64.AppImage.zsync",
        f"{stem}_amd64.deb",
        f"{stem}_arm64-setup.exe",
        f"{stem}_arm64_en-US.msi",
        f"{stem}_universal.dmg",
        f"{stem}_x64-setup.exe",
        f"{stem}_x64_en-US.msi",
    ])


def collect(artifacts, version, output):
    """Copies the installers into `output` and writes `output/SHA256SUMS`."""
    expected = expected_names(version)
    found = {}
    for path in sorted(Path(artifacts).rglob("*")):
        if not path.is_file():
            continue
        if path.name not in expected:
            raise SystemExit(f"Unexpected release file: {path}")
        if path.name in found:
            raise SystemExit(f"Duplicate release file: {path} and {found[path.name]}")
        if path.stat().st_size == 0:
            raise SystemExit(f"Empty release file: {path}")
        found[path.name] = path
    missing = [name for name in expected if name not in found]
    if missing:
        raise SystemExit("Missing release files: " + ", ".join(missing))

    output = Path(output)
    output.mkdir(parents=True, exist_ok=False)
    lines = []
    for name in expected:
        target = output / name
        shutil.copyfile(found[name], target)
        digest = hashlib.sha256()
        with target.open("rb") as file:
            for chunk in iter(lambda: file.read(1 << 20), b""):
                digest.update(chunk)
        lines.append(f"{digest.hexdigest()}  {name}\n")
    (output / "SHA256SUMS").write_text("".join(lines), encoding="ascii", newline="\n")
    return "".join(lines)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("artifacts", help="directory holding the downloaded build artifacts")
    parser.add_argument("tag", help="release tag, such as v1.6.0")
    parser.add_argument("output", help="new directory for the release files")
    args = parser.parse_args()
    version = args.tag[1:] if args.tag.startswith("v") else args.tag
    print(collect(args.artifacts, version, args.output), end="")


if __name__ == "__main__":
    main()
