"""Check the release checksum file covers exactly the tagged installers."""
import hashlib
from pathlib import Path
import subprocess
import tempfile
import unittest

import release_checksums


def build_artifacts(root, version, skip=(), extra=()):
    # Mirrors the artifact layout: one folder per build, installers nested.
    layout = {
        "SocketSweep-Linux/deb": ["amd64.deb"],
        "SocketSweep-Linux/appimage": ["amd64.AppImage", "amd64.AppImage.zsync"],
        "SocketSweep-macOS": ["universal.dmg"],
        "SocketSweep-Windows/msi": ["x64_en-US.msi"],
        "SocketSweep-Windows/nsis": ["x64-setup.exe"],
        "SocketSweep-Windows-arm64/msi": ["arm64_en-US.msi"],
        "SocketSweep-Windows-arm64/nsis": ["arm64-setup.exe"],
    }
    for folder, suffixes in layout.items():
        for suffix in suffixes:
            name = f"SocketSweep_{version}_{suffix}"
            if name in skip:
                continue
            path = root / folder / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(name.encode())
    for relative in extra:
        path = root / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(b"extra")


class ReleaseChecksumTests(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.root = Path(self.directory.name)
        self.artifacts = self.root / "artifacts"
        self.output = self.root / "release"

    def tearDown(self):
        self.directory.cleanup()

    def test_lists_every_installer_once_and_verifies_with_shasum(self):
        build_artifacts(self.artifacts, "1.7.0")
        release_checksums.collect(self.artifacts, "1.7.0", self.output)
        lines = (self.output / "SHA256SUMS").read_text().splitlines()
        names = [line.split("  ", 1)[1] for line in lines]
        self.assertEqual(names, release_checksums.expected_names("1.7.0"))
        for line in lines:
            digest, name = line.split("  ", 1)
            self.assertEqual(digest, hashlib.sha256(name.encode()).hexdigest())
        self.assertEqual(sorted(p.name for p in self.output.iterdir()), sorted(names + ["SHA256SUMS"]))
        tool = ["shasum", "-a", "256"] if subprocess.run(["which", "sha256sum"], capture_output=True).returncode else ["sha256sum"]
        subprocess.run([*tool, "-c", "SHA256SUMS"], cwd=self.output, check=True, capture_output=True)

    def test_strips_the_tag_prefix_on_the_command_line(self):
        build_artifacts(self.artifacts, "1.7.0")
        script = Path(release_checksums.__file__)
        result = subprocess.run(["python3", str(script), str(self.artifacts), "v1.7.0", str(self.output)],
                                capture_output=True, text=True, check=True)
        self.assertEqual(result.stdout, (self.output / "SHA256SUMS").read_text())

    def test_refuses_an_incomplete_or_unexpected_set(self):
        cases = {
            "Missing release files: SocketSweep_1.7.0_universal.dmg":
                {"skip": ("SocketSweep_1.7.0_universal.dmg",)},
            "Unexpected release file":
                {"extra": ("SocketSweep-macOS/SocketSweep_1.6.0_universal.dmg",)},
            "Duplicate release file":
                {"extra": ("SocketSweep-Linux/copy/SocketSweep_1.7.0_amd64.deb",)},
        }
        for message, options in cases.items():
            with self.subTest(message), tempfile.TemporaryDirectory() as directory:
                artifacts = Path(directory) / "artifacts"
                build_artifacts(artifacts, "1.7.0", **options)
                with self.assertRaises(SystemExit) as raised:
                    release_checksums.collect(artifacts, "1.7.0", Path(directory) / "release")
                self.assertIn(message, str(raised.exception))
                self.assertFalse((Path(directory) / "release").exists())

    def test_refuses_an_empty_installer(self):
        build_artifacts(self.artifacts, "1.7.0")
        (self.artifacts / "SocketSweep-macOS/SocketSweep_1.7.0_universal.dmg").write_bytes(b"")
        with self.assertRaises(SystemExit) as raised:
            release_checksums.collect(self.artifacts, "1.7.0", self.output)
        self.assertIn("Empty release file", str(raised.exception))


if __name__ == "__main__":
    unittest.main()
