"""Exercise the daemon against disposable files, without an Android device.

Run: python3 -m unittest discover -s tests -v
"""

import errno
import json
import os
from pathlib import Path
import secrets
import shutil
import socket
import subprocess
import sys
import tempfile
import time
import unittest


class DaemonHarness(unittest.TestCase):
    read_only = False
    scan_threads = None
    ready_announcement = False
    @classmethod
    def setUpClass(cls):
        cls.build_dir = tempfile.TemporaryDirectory(prefix="socketsweep-test-build-")
        cls.binary = str(Path(cls.build_dir.name) / "daemon")
        compiler = os.environ.get("CXX") or shutil.which("clang++") or "c++"
        source = Path(__file__).resolve().parents[1] / "engine" / "daemon.cpp"
        subprocess.run([compiler, "-std=c++17", "-O2", "-pthread", "-Wall", "-Wextra",
                        "-Wpedantic", "-fno-exceptions", "-fno-rtti",
                        str(source), "-o", cls.binary], check=True)

    @classmethod
    def tearDownClass(cls):
        cls.build_dir.cleanup()

    def setUp(self):
        self.files = tempfile.TemporaryDirectory(prefix="socketsweep-test-files-")
        self.addCleanup(self.files.cleanup)
        self.root = Path(self.files.name) / "storage"
        self.root.mkdir()
        self.token = secrets.token_hex(32)
        token_file = Path(self.files.name) / "session"
        token_file.write_text(self.token + "\n")
        token_file.chmod(0o600)
        with socket.socket() as reservation:
            reservation.bind(("127.0.0.1", 0))
            self.port = reservation.getsockname()[1]
        args = [self.binary, str(self.port), str(token_file)]
        if self.ready_announcement:
            ready = Path(self.files.name) / "ready"
            args.append("--session-ready")
            args.append(str(ready))
        if self.read_only:
            args.append("--read-only")
        if self.scan_threads is not None:
            args.extend(["--threads", str(self.scan_threads)])
        # stdin is the session-owner lifetime channel: pipe it and hold it
        # open, exactly like the real client, or the daemon exits at once.
        self.process = subprocess.Popen(args,
                                        stdin=subprocess.PIPE,
                                        stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
        self.addCleanup(self.stop)
        # macOS checks a freshly built binary on its first launch, which can
        # take over a second; allow five before calling startup failed.
        for _ in range(500):
            try:
                self.request("PING")
                break
            except OSError:
                if self.process.poll() is not None:
                    self.fail(self.process.stderr.read().decode())
                time.sleep(0.01)
        else:
            self.fail("Daemon did not start")
        self.assertFalse(token_file.exists(), "Startup secret must be consumed")

    def stop(self):
        if self.process.poll() is None:
            try:
                self.request("SHUTDOWN")
                self.process.wait(timeout=2)
            except (OSError, subprocess.TimeoutExpired):
                self.process.kill()
                self.process.wait()
        # Release the owner-lifetime channel for any surviving daemon.
        try:
            self.process.stdin.close()
        except (OSError, AttributeError):
            pass
        self.process.stderr.close()

    def raw_request(self, payload):
        with socket.create_connection(("127.0.0.1", self.port), timeout=2) as client:
            client.sendall(payload)
            try:
                client.shutdown(socket.SHUT_WR)
            except OSError as error:
                # Rejections can close the peer before our half-close on macOS.
                # Still read and validate its response; other errors must fail.
                if error.errno != errno.ENOTCONN:
                    raise
            data = b""
            while not data.endswith(b"\n"):
                chunk = client.recv(65536)
                if not chunk:
                    break
                data += chunk
        return json.loads(data)

    def request(self, command):
        return self.raw_request(f"AUTH {self.token}\n{command}\n".encode())

    def read_request(self, command):
        """Header line plus the promised payload bytes of a READ exchange."""
        with socket.create_connection(("127.0.0.1", self.port), timeout=5) as client:
            client.sendall(f"AUTH {self.token}\n{command}\n".encode())
            buffer = b""
            while b"\n" not in buffer:
                chunk = client.recv(65536)
                if not chunk:
                    self.fail("READ response ended before its header")
                buffer += chunk
            newline = buffer.index(b"\n")
            header = json.loads(buffer[:newline])
            body = bytearray(buffer[newline + 1:])
            if header.get("status") == "ok":
                while len(body) < header["size"]:
                    chunk = client.recv(65536)
                    if not chunk:
                        break
                    body += chunk
            return header, bytes(body)

    def hash_request(self, mode, files, timeout=10):
        """Sends HASH for (path, size, mtime) triples; returns all reply lines."""
        records = " ".join(f"{size} {mtime} {bytes(str(path), 'utf-8').hex()}" for path, size, mtime in files)
        with socket.create_connection(("127.0.0.1", self.port), timeout=timeout) as client:
            client.sendall(f"AUTH {self.token}\nHASH {mode} {records}\n".encode())
            data = b""
            while True:
                chunk = client.recv(65536)
                if not chunk:
                    break
                data += chunk
        return [json.loads(line) for line in data.splitlines()]

    def put_request(self, target, data, size=None, send=None, mtime="-"):
        """PUT exchange. Sends `send` bytes (default all of `data`) after the
        ready line; returns (first reply, final reply or None)."""
        size = len(data) if size is None else size
        body = data if send is None else data[:send]
        with socket.create_connection(("127.0.0.1", self.port), timeout=5) as client:
            client.sendall(f"AUTH {self.token}\nPUT {size} {mtime} {target}\n".encode())
            reader = client.makefile("rb")
            first = json.loads(reader.readline())
            if first.get("status") != "ready":
                return first, None
            client.sendall(body)
            if send is not None:
                return first, None
            line = reader.readline()
            return first, json.loads(line) if line else None

    def staged(self, folder):
        return [entry.name for entry in folder.iterdir() if entry.name.startswith(".socketsweep-upload-")]

    def scanned(self, path):
        info = os.stat(path)
        return path, info.st_size, int(info.st_mtime)

    def scan(self):
        result = self.request(f"SCAN {self.root}")
        self.assertEqual(result["status"], "ok")
        return result


@unittest.skipIf(os.geteuid() == 0, "Writable daemon tests require an unprivileged user")
class DaemonTests(DaemonHarness):
    def test_authenticated_ping_and_scan(self):
        (self.root / "photo").write_bytes(b"1234567")
        self.assertEqual(self.request("PING")["protocol_version"], 6)
        result = self.scan()
        self.assertEqual(result["total_files"], 1)
        self.assertEqual(result["total_size"], 7)

    def test_read_streams_exact_bytes_from_beneath_the_scan_root(self):
        content = bytes(range(256)) * 257
        target = self.root / "nested"
        target.mkdir()
        payload = target / "file.bin"
        payload.write_bytes(content)
        self.scan()
        header, body = self.read_request(f"READ {payload}")
        self.assertEqual(header["status"], "ok")
        self.assertEqual(header["size"], len(content))
        self.assertEqual(header["read_only"], self.read_only)
        self.assertEqual(body, content)

    @unittest.skipIf(os.name == "nt", "POSIX symlink swap")
    def test_read_refuses_symlink_replacement_out_of_root_and_directories(self):
        target = self.root / "keep"
        target.write_bytes(b"inside")
        self.scan()

        # A swapped symlink must never redirect the read, even to a readable target.
        target.unlink()
        target.symlink_to(os.devnull)
        header, body = self.read_request(f"READ {target}")
        self.assertEqual(header["status"], "error")
        self.assertEqual(header["code"], "source_unavailable")
        self.assertEqual(body, b"")

        header, body = self.read_request("READ /etc/hostname")
        self.assertEqual(header["status"], "error")
        self.assertEqual(header["code"], "invalid_path")

        header, _ = self.read_request(f"READ {self.root / 'missing.bin'}")
        self.assertEqual(header["code"], "source_unavailable")

        header, _ = self.read_request(f"READ {self.root}")
        self.assertEqual(header["code"], "source_unavailable")

    def test_put_publishes_exact_bytes_under_a_fresh_name(self):
        folder = self.root / "Download"
        folder.mkdir()
        self.scan()
        content = bytes(range(256)) * 4099
        target = folder / "photo 1 ✓.jpg"
        first, final = self.put_request(target, content)
        self.assertEqual(first, {"status": "ready"})
        self.assertEqual(final, {"status": "ok", "size": len(content)})
        self.assertEqual(target.read_bytes(), content)
        self.assertEqual(self.staged(folder), [])
        # The computer file's date is kept.
        first, final = self.put_request(folder / "dated.jpg", b"old photo", mtime=1500000000)
        self.assertEqual(final["status"], "ok")
        self.assertEqual(int((folder / "dated.jpg").stat().st_mtime), 1500000000)
        # An empty file is still a file.
        first, final = self.put_request(self.root / "empty.txt", b"")
        self.assertEqual(final["status"], "ok")
        self.assertEqual((self.root / "empty.txt").read_bytes(), b"")

    def test_put_never_replaces_an_existing_entry(self):
        existing = self.root / "keep.txt"
        existing.write_bytes(b"original")
        (self.root / "folder").mkdir()
        link = self.root / "link.txt"
        link.symlink_to(existing)
        self.scan()
        for target in [existing, link, self.root / "folder"]:
            first, final = self.put_request(target, b"new bytes")
            self.assertEqual(first["code"], "exists", target)
            self.assertIsNone(final)
        self.assertEqual(existing.read_bytes(), b"original")
        self.assertTrue(link.is_symlink())
        self.assertEqual(self.staged(self.root), [])

    def test_put_refuses_targets_outside_the_scanned_tree(self):
        outside = Path(self.files.name) / "outside"
        outside.mkdir()
        self.scan()
        for target, code in [(outside / "x.txt", "invalid_path"),
                             (f"{self.root}/../outside/x.txt", "invalid_path"),
                             (self.root, "invalid_path"),
                             (self.root / ".socketsweep-upload-0000.part", "invalid_name"),
                             (self.root / ("n" * 256), "invalid_name"),
                             (self.root / "missing" / "x.txt", "folder_unavailable")]:
            first, _ = self.put_request(target, b"x")
            self.assertEqual(first.get("code"), code, target)
        self.assertEqual(list(outside.iterdir()), [])
        # A folder swapped for a symlink to elsewhere is never entered.
        inner = self.root / "inner"
        inner.mkdir()
        self.scan()
        inner.rmdir()
        inner.symlink_to(outside)
        first, _ = self.put_request(inner / "x.txt", b"x")
        self.assertEqual(first["code"], "folder_unavailable")
        self.assertEqual(list(outside.iterdir()), [])

    def test_mkdir_creates_only_new_folders_inside_the_scan(self):
        self.assertTrue(self.request("PING")["upload_folders"])
        outside = Path(self.files.name) / "outside"
        outside.mkdir()
        self.assertEqual(self.request(f"MKDIR {self.root}/early")["code"], "no_scan_root")
        (self.root / "keep").mkdir()
        (self.root / "file.txt").write_bytes(b"x")
        (self.root / "link").symlink_to(outside)
        self.scan()
        self.assertEqual(self.request(f"MKDIR {self.root}/Photos"), {"status": "ok"})
        self.assertTrue((self.root / "Photos").is_dir())
        # Nested folders work once their parent exists, and files go in them.
        self.assertEqual(self.request(f"MKDIR {self.root}/Photos/2024")["status"], "ok")
        first, final = self.put_request(self.root / "Photos" / "2024" / "a.jpg", b"jpeg")
        self.assertEqual((first["status"], final["status"]), ("ready", "ok"))
        for target, code in [(self.root / "Photos", "exists"),
                             (self.root / "keep", "exists"),
                             (self.root / "file.txt", "exists"),
                             (self.root / "link", "exists"),
                             (self.root / "missing" / "x", "folder_unavailable"),
                             (self.root / "link" / "x", "folder_unavailable"),
                             (outside / "x", "invalid_path"),
                             (f"{self.root}/../outside/x", "invalid_path"),
                             (self.root, "invalid_path"),
                             (self.root / ".socketsweep-upload-x", "invalid_name"),
                             (self.root / ("n" * 256), "invalid_name")]:
            self.assertEqual(self.request(f"MKDIR {target}").get("code"), code, target)
        self.assertEqual(list(outside.iterdir()), [])
        self.assertEqual(sorted(p.name for p in self.root.iterdir()), ["Photos", "file.txt", "keep", "link"])

    def test_put_rejects_bad_sizes_and_needs_a_scan(self):
        first, _ = self.put_request(self.root / "x.txt", b"x")
        self.assertEqual(first["code"], "no_scan_root")
        self.scan()
        for size, mtime in [("", "-"), ("-1", "-"), ("1x", "-"), ("99999999999999999999999", "-"),
                            ("1", "x"), ("1", "-5"), ("1", "")]:
            reply = self.request(f"PUT {size} {mtime} {self.root / 'x.txt'}")
            self.assertEqual(reply["code"], "invalid_request", (size, mtime))
        reply = self.request(f"PUT 1 {self.root / 'x.txt'}")
        self.assertEqual(reply["code"], "invalid_request")
        first, _ = self.put_request(self.root / "x.txt", b"", size=(64 << 30) + 1)
        self.assertEqual(first["code"], "too_large")
        self.assertFalse((self.root / "x.txt").exists())

    def test_closing_the_connection_mid_upload_leaves_nothing(self):
        self.scan()
        target = self.root / "partial.bin"
        first, _ = self.put_request(target, b"y" * 100_000, send=40_000)
        self.assertEqual(first["status"], "ready")
        # The daemon serves one connection at a time, so a reply to the next
        # request means it has finished with the cancelled upload.
        self.assertEqual(self.request("PING")["status"], "ok")
        self.assertFalse(target.exists())
        self.assertEqual(self.staged(self.root), [])

    def test_read_requires_the_current_secret(self):
        self.root / "keep"
        self.scan()
        bad = f"AUTH {'0' * 64}\nREAD {self.root / 'keep'}\n".encode()
        self.assertEqual(self.raw_request(bad)["status"], "error")

    def test_commands_require_the_current_secret(self):
        target = self.root / "keep"
        target.write_text("keep")
        self.scan()
        for command in ["PING", "SCAN_ROOT_INFO", f"SCAN {self.root}", f"DELETE {target}", "SHUTDOWN"]:
            self.assertEqual(self.raw_request((command + "\n").encode())["status"], "error")
            wrong = f"AUTH {'0' * 64}\n{command}\n".encode()
            self.assertEqual(self.raw_request(wrong)["status"], "error")
        self.assertTrue(target.exists())
        self.assertEqual(self.request("PING")["status"], "ok")

    def test_connections_that_do_not_authenticate_never_delay_one_that_does(self):
        # One silent connection, one sending its AUTH line a byte at a time,
        # and more silent ones than the daemon keeps waiting at once.
        idle = [socket.create_connection(("127.0.0.1", self.port)) for _ in range(20)]
        slow = socket.create_connection(("127.0.0.1", self.port))
        self.addCleanup(lambda: [connection.close() for connection in idle + [slow]])
        slow.sendall(b"AUTH ")
        time.sleep(0.2)
        started = time.monotonic()
        self.assertEqual(self.request("PING")["status"], "ok")
        self.assertLess(time.monotonic() - started, 1)
        # The slow connection still authenticates once its line is complete.
        slow.sendall(f"{self.token}\nPING\n".encode())
        slow.settimeout(2)
        self.assertIn(b'"pong"', slow.recv(4096))

    def test_a_connection_that_never_authenticates_is_refused_after_its_deadline(self):
        with socket.create_connection(("127.0.0.1", self.port), timeout=10) as idle:
            started = time.monotonic()
            reply = idle.recv(4096)
            waited = time.monotonic() - started
        self.assertIn(b"Authentication failed", reply)
        self.assertGreater(waited, 4)
        self.assertLess(waited, 8)

    def test_hash_reports_sha256_for_full_and_edge_reads(self):
        import hashlib
        sizes = [1, 63, 64, 65, 128 * 1024, 128 * 1024 + 1, 1024 * 1024 + 5, 3 * 1024 * 1024 + 7]
        files = []
        for size in sizes:
            path = self.root / f"f{size}.bin"
            path.write_bytes(bytes((i * 7 + size) % 251 for i in range(size)))
            files.append(path)
        self.scan()
        reply = self.hash_request("full", [self.scanned(path) for path in files])
        self.assertEqual(reply[0]["status"], "ok")
        self.assertEqual(reply[0]["count"], len(files))
        self.assertEqual(reply[-1], {"status": "done"})
        results = [line for line in reply[1:-1] if "progress" not in line]
        for path, result in zip(files, results):
            content = path.read_bytes()
            self.assertEqual(result["hash"], hashlib.sha256(content).hexdigest(), path.name)
            self.assertTrue(result["complete"])
            self.assertEqual(result["ino"], os.stat(path).st_ino)
        edges = [line for line in self.hash_request("edges", [self.scanned(path) for path in files])[1:-1]]
        for path, result in zip(files, edges):
            content = path.read_bytes()
            if len(content) <= 128 * 1024:
                self.assertTrue(result["complete"])
                self.assertEqual(result["hash"], hashlib.sha256(content).hexdigest())
            else:
                self.assertFalse(result["complete"])
                expected = hashlib.sha256(content[:65536] + content[-65536:]).hexdigest()
                self.assertEqual(result["hash"], expected)

    def test_hash_tells_matching_sizes_apart_and_finds_identical_copies(self):
        same = bytes(range(256)) * 1000
        other = bytearray(same)
        other[len(other) // 2] ^= 1  # differs only in the middle, past both edges
        paths = {"a": same, "b": same, "c": bytes(other)}
        for name, content in paths.items():
            (self.root / name).write_bytes(content)
        os.link(self.root / "a", self.root / "a-link")
        self.scan()
        files = [self.scanned(self.root / name) for name in ["a", "b", "c", "a-link"]]
        edges = self.hash_request("edges", files)[1:-1]
        self.assertEqual(len({line["hash"] for line in edges}), 1, "edges cannot see a middle change")
        full = self.hash_request("full", files)[1:-1]
        self.assertEqual(full[0]["hash"], full[1]["hash"])
        self.assertNotEqual(full[0]["hash"], full[2]["hash"])
        self.assertEqual((full[0]["dev"], full[0]["ino"]), (full[3]["dev"], full[3]["ino"]))
        self.assertNotEqual(full[0]["ino"], full[1]["ino"])

    def test_hash_never_hashes_a_file_that_changed_since_the_scan(self):
        target = self.root / "photo.jpg"
        target.write_bytes(b"x" * 5000)
        os.utime(target, (1_600_000_000, 1_600_000_000))
        self.scan()
        scanned = self.scanned(target)
        self.assertIn("hash", self.hash_request("full", [scanned])[1])
        # Same size, new modification time: an edit in place.
        target.write_bytes(b"y" * 5000)
        self.assertEqual(self.hash_request("full", [scanned])[1], {"error": "changed"})
        self.assertEqual(self.hash_request("edges", [scanned])[1], {"error": "changed"})
        os.utime(target, (1_600_000_000, 1_600_000_000))
        self.assertIn("hash", self.hash_request("full", [scanned])[1])
        # A different size is a change too, as is a swapped-in symlink.
        self.assertEqual(self.hash_request("full", [(target, 4999, scanned[2])])[1], {"error": "changed"})
        target.unlink()
        target.symlink_to(self.root / "elsewhere")
        self.assertEqual(self.hash_request("full", [scanned])[1], {"error": "changed"})
        target.unlink()
        self.assertEqual(self.hash_request("full", [scanned])[1], {"error": "unavailable"})

    def test_hash_confines_paths_and_rejects_malformed_requests(self):
        inside = self.root / "keep"
        inside.write_bytes(b"inside")
        self.scan()
        outside = self.hash_request("full", [(Path("/etc/hosts"), 10, 0), self.scanned(inside)])
        self.assertEqual(outside[1], {"error": "unavailable"})
        self.assertIn("hash", outside[2])
        self.assertEqual(self.hash_request("full", [(self.root, 0, 0)])[1], {"error": "changed"})
        good = f"{len(b'inside')} {int(inside.stat().st_mtime)} {str(inside).encode().hex()}"
        for arguments in ["", "full", "sideways " + good, "full 6 0", "full x 0 61", "full 6 0 6",
                          "full 6 0 6G", "full 6 0 00", "full  " + good, "full " + good + " ",
                          "full " + " ".join(["1 0 2f61"] * 257)]:
            with self.subTest(arguments=arguments[:40]):
                reply = self.raw_request(f"AUTH {self.token}\nHASH {arguments}\n".encode())
                self.assertEqual(reply["status"], "error")
                self.assertEqual(reply.get("code"), "invalid_request")

    def test_hash_requires_a_scan(self):
        target = self.root / "keep"
        target.write_bytes(b"inside")
        reply = self.hash_request("full", [self.scanned(target)])
        self.assertEqual(reply[0]["code"], "no_scan_root")

    def test_closing_the_connection_stops_hashing(self):
        target = self.root / "large.bin"
        with target.open("wb") as stream:
            stream.truncate(256 * 1024 * 1024)
        self.scan()
        path, size, mtime = self.scanned(target)
        with socket.create_connection(("127.0.0.1", self.port), timeout=10) as client:
            client.sendall(f"AUTH {self.token}\nHASH full {size} {mtime} {str(path).encode().hex()}\n".encode())
            header = b""
            while b"\n" not in header:
                header += client.recv(4096)
        # The daemon serves one command at a time; it answers promptly only if
        # the abandoned hash stopped instead of reading all 256 MiB.
        started = time.monotonic()
        self.assertEqual(self.request("PING")["status"], "ok")
        self.assertLess(time.monotonic() - started, 5)

    def test_delete_preserves_filename_spaces(self):
        sibling = self.root / "report"
        sibling.write_text("keep")
        for name in ["report ", " report", " report "]:
            target = self.root / name
            target.write_text("delete")
            self.scan()
            self.assertEqual(self.request(f"DELETE {target}")["status"], "ok")
            self.assertFalse(target.exists())
            self.assertTrue(sibling.exists())

    def test_invalid_frames_do_not_delete_a_shorter_path(self):
        target = self.root / "report"
        target.write_text("keep")
        self.scan()
        for suffix in [b"\r\n", b"\0other\n", b"", b"x" * (16 * 1024) + b"\n"]:
            payload = f"AUTH {self.token}\nDELETE {target}".encode() + suffix
            self.assertEqual(self.raw_request(payload)["status"], "error")
            self.assertTrue(target.exists())

    def test_delete_requires_scan_and_rejects_root_and_escapes(self):
        target = self.root / "keep"
        target.write_text("keep")
        self.assertEqual(self.request(f"DELETE {target}")["status"], "error")
        outside = Path(self.files.name) / "storage-other"
        outside.mkdir()
        other = outside / "keep"
        other.write_text("keep")
        (self.root / "escape").symlink_to(outside, target_is_directory=True)
        self.scan()
        for path in [self.root, outside, other, self.root / ".." / "storage-other" / "keep",
                     self.root / "escape" / "keep"]:
            self.assertEqual(self.request(f"DELETE {path}")["status"], "error")
        self.assertTrue(target.exists())
        self.assertTrue(other.exists())

    def test_failed_scan_clears_previous_delete_root(self):
        target = self.root / "keep"
        target.write_text("keep")
        self.scan()
        self.assertEqual(self.request(f"SCAN {self.root / 'missing'}")["status"], "error")
        self.assertEqual(self.request(f"DELETE {target}")["status"], "error")
        self.assertTrue(target.exists())

    def test_scan_verb_must_be_exact(self):
        self.assertEqual(self.request(f"SCANOTHER {self.root}")["status"], "error")

    def test_recursive_delete_never_follows_child_symlinks(self):
        directory = self.root / "selected"
        (directory / "nested").mkdir(parents=True)
        (directory / "nested" / "file").write_text("delete")
        outside = Path(self.files.name) / "outside"
        outside.mkdir()
        (outside / "keep").write_text("keep")
        (directory / "link").symlink_to(outside, target_is_directory=True)
        self.scan()
        result = self.request(f"DELETE {directory}")
        self.assertEqual(result["status"], "ok")
        self.assertEqual(result["message"], "Deleted 4 items")
        self.assertFalse(directory.exists())
        self.assertEqual((outside / "keep").read_text(), "keep")

    def test_changed_scan_root_is_rejected(self):
        (self.root / "keep").write_text("original")
        self.scan()
        self.root.rename(Path(self.files.name) / "original-root")
        self.root.mkdir()
        (self.root / "keep").write_text("replacement")
        self.assertEqual(self.request(f"DELETE {self.root / 'keep'}")["status"], "error")
        self.assertEqual((self.root / "keep").read_text(), "replacement")
        self.assertEqual((Path(self.files.name) / "original-root" / "keep").read_text(), "original")

    def test_scan_root_alias_is_supported_and_retargeting_rejected(self):
        (self.root / "remove").write_text("delete")
        alias = Path(self.files.name) / "alias"
        alias.symlink_to(self.root, target_is_directory=True)
        self.assertEqual(self.request(f"SCAN {alias}")["status"], "ok")
        self.assertEqual(self.request(f"DELETE {alias / 'remove'}")["status"], "ok")
        outside = Path(self.files.name) / "outside"
        outside.mkdir()
        (outside / "keep").write_text("keep")
        alias.unlink()
        alias.symlink_to(outside, target_is_directory=True)
        self.assertEqual(self.request(f"DELETE {alias / 'keep'}")["status"], "error")
        self.assertTrue((outside / "keep").exists())


class ReadyAnnouncementTests(DaemonHarness):
    ready_announcement = True

    def test_session_ready_is_published_and_tmp_removed(self):
        self.assertEqual(self.request("PING")["status"], "ok")
        self.assertTrue((Path(self.files.name) / "ready").exists())
        self.assertFalse((Path(self.files.name) / "ready.tmp").exists())


class ReadOnlyDaemonTests(DaemonHarness):
    read_only = True
    scan_threads = 8

    def test_read_only_handshake_and_delete_block_before_and_after_scan(self):
        status = self.request("PING")
        self.assertEqual(status["protocol_version"], 6)
        self.assertEqual(status["uid"], os.geteuid())
        self.assertTrue(status["read_only"])
        target = self.root / "keep"
        target.write_text("private app data")
        for scanned in [False, True]:
            if scanned:
                result = self.scan()
                self.assertTrue(result["read_only"])
                self.assertEqual(result["scan_threads"], 1)
            result = self.request(f"DELETE {target}")
            self.assertEqual(result["status"], "error")
            self.assertIn("read-only", result["message"])
            self.assertEqual(target.read_text(), "private app data")

    def test_read_refuses_exports_in_read_only_sessions(self):
        target = self.root / "keep"
        target.write_bytes(b"inside")
        self.scan()
        header, body = self.read_request(f"READ {target}")
        self.assertEqual(header["status"], "error")
        self.assertEqual(header["code"], "export_disabled")
        self.assertEqual(body, b"")
        self.assertTrue(target.exists())

    def test_put_refuses_read_only_sessions(self):
        self.scan()
        first, _ = self.put_request(self.root / "x.txt", b"x")
        self.assertEqual(first["code"], "upload_disabled")
        self.assertFalse((self.root / "x.txt").exists())

    def test_mkdir_refuses_read_only_sessions(self):
        self.scan()
        self.assertEqual(self.request(f"MKDIR {self.root}/new")["code"], "upload_disabled")
        self.assertFalse((self.root / "new").exists())

    def test_hash_refuses_read_only_sessions(self):
        target = self.root / "keep"
        target.write_bytes(b"inside")
        self.scan()
        reply = self.hash_request("full", [self.scanned(target)])
        self.assertEqual(reply[0]["status"], "error")
        self.assertEqual(reply[0]["code"], "hash_disabled")

    def test_hard_links_are_counted_once_and_rescan_resets_seen_entries(self):
        (self.root / "original").write_bytes(b"1234567")
        os.link(self.root / "original", self.root / "alias")
        for _ in range(2):
            result = self.scan()
            self.assertEqual(result["total_files"], 1)
            self.assertEqual(result["total_size"], 7)
            self.assertEqual(result["skipped"], 1)
            self.assertEqual(sum(node["size"] for node in result["tree"]["children"]), 7)

    def test_alias_root_is_canonicalized_and_nested_directory_names_are_preserved(self):
        (self.root / "mnt").mkdir()
        (self.root / "mnt" / "private-file").write_bytes(b"1234567")
        alias = Path(self.files.name) / "alias"
        alias.symlink_to(self.root, target_is_directory=True)
        result = self.request(f"SCAN {alias}/.")
        self.assertEqual(result["status"], "ok")
        self.assertEqual(result["tree"]["path"], str(self.root.resolve()))
        self.assertEqual(result["total_size"], 7)
        self.assertEqual(result["tree"]["children"][0]["name"], "mnt")

    @unittest.skipUnless(sys.platform.startswith("linux"), "Linux virtual filesystem types")
    def test_virtual_filesystem_roots_and_aliases_are_rejected(self):
        alias = Path(self.files.name) / "proc-alias"
        alias.symlink_to("/proc", target_is_directory=True)
        for path in ["/proc", "/sys", str(alias)]:
            result = self.request(f"SCAN {path}")
            self.assertEqual(result["status"], "error")
            self.assertIn("Virtual filesystems", result["message"])


class DeletionRaceTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.build_dir = tempfile.TemporaryDirectory(prefix="socketsweep-race-build-")
        cls.binary = str(Path(cls.build_dir.name) / "race-tests")
        compiler = os.environ.get("CXX") or shutil.which("clang++") or "c++"
        source = Path(__file__).resolve().parent / "safe_delete_test.cpp"
        subprocess.run([compiler, "-std=c++17", "-O2", "-pthread", "-Wall", "-Wextra",
                        "-Wpedantic", "-fno-exceptions", "-fno-rtti",
                        str(source), "-o", cls.binary], check=True)

    @classmethod
    def tearDownClass(cls):
        cls.build_dir.cleanup()

    def run_case(self, name):
        # The serial walk and the parallel workers must uphold the same rules.
        for threads in ("1", "4"):
            with self.subTest(threads=threads):
                result = subprocess.run([self.binary, name, threads], capture_output=True, text=True, timeout=10)
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_wide_tree_with_bounded_descriptors(self): self.run_case("wide")
    def test_parent_symlink_replacement_before_open(self): self.run_case("parent_symlink")
    def test_parent_replacement_after_open(self): self.run_case("parent_replaced")
    def test_directory_inode_replacement(self): self.run_case("directory_inode")
    def test_recursive_child_symlink_replacement(self): self.run_case("recursive_child")
    def test_leaf_replacement_before_identity_check(self): self.run_case("leaf_replaced")
    def test_leaf_symlink_replacement_at_unlink(self): self.run_case("leaf_unlink")
    def test_scan_root_alias_swap_at_unlink(self): self.run_case("root_alias")
    def test_canonical_root_rejects_alias_changes_during_resolution(self): self.run_case("canonical_root")
    def test_repeated_calls_release_descriptors(self): self.run_case("descriptors")
    def test_deep_recursion_stops_safely(self): self.run_case("depth")


if __name__ == "__main__":
    unittest.main()
