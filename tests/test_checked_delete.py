"""End-to-end host-daemon regression tests for SCAN_CHECKED and DELETE_CHECKED (#364, #351, #352)."""
import json
import os
import socket
import struct
import unittest
from pathlib import Path
from test_daemon import DaemonHarness
from test_stream_scan import frame


def send_frame(client, payload: bytes):
    client.sendall(struct.pack("!I", len(payload)) + payload)


def recv_line(client) -> dict:
    data = bytearray()
    while True:
        chunk = client.recv(1)
        if not chunk:
            raise AssertionError(f"Daemon closed connection (got {bytes(data)!r})")
        if chunk == b"\n":
            break
        data.extend(chunk)
    return json.loads(data.decode())


def nsec_of(entry: dict) -> str:
    return "-" if "mtime_nsec" not in entry else str(entry["mtime_nsec"])


def format_child(entry: dict, *, check_mtime: bool = True) -> bytes:
    name_hex = entry["name"].encode("utf-8").hex()
    if entry["kind"] == "directory":
        return (
            f"d {entry['mtime']} {nsec_of(entry)} {int(check_mtime)} "
            f"{entry['dev']} {entry['ino']} {name_hex}\n"
        ).encode()
    return (
        f"f {entry['size']} {entry['mtime']} {nsec_of(entry)} "
        f"{entry['dev']} {entry['ino']} {name_hex}\n"
    ).encode()


class CheckedDeleteTests(DaemonHarness):
    def scan(self, command: str, root=None):
        with socket.create_connection(("127.0.0.1", self.port), timeout=5) as client:
            client.sendall(f"AUTH {self.token}\n{command} {root or self.root}\n".encode())
            started, _ = frame(client)
            entries = {}
            while True:
                item, _ = frame(client)
                if item["type"] == "entries":
                    for entry in item["entries"]:
                        entries[entry["id"]] = entry
                elif item["type"] == "done":
                    return started, entries, item
                elif item["type"] == "error":
                    raise AssertionError(item)

    def children_map(self, entries):
        children = {eid: [] for eid in entries}
        for eid, entry in entries.items():
            if entry["parent"] is not None:
                children[entry["parent"]].append(eid)
        return children

    def subtree_count(self, children, dir_id):
        total = 0
        for cid in children[dir_id]:
            total += 1 + self.subtree_count(children, cid)
        return total

    def checked_delete_file(self, path: Path, entry: dict):
        with socket.create_connection(("127.0.0.1", self.port), timeout=5) as client:
            client.sendall(f"AUTH {self.token}\nDELETE_CHECKED {path}\n".encode())
            spec = (
                f"F {entry['size']} {entry['mtime']} {nsec_of(entry)} "
                f"{entry['dev']} {entry['ino']}\n"
            ).encode()
            send_frame(client, spec)
            return recv_line(client)

    def checked_delete_dir(self, path: Path, target_id: int, entries: dict, *,
                           check_mtime: bool = True, before_pass2=None):
        children = self.children_map(entries)
        total = self.subtree_count(children, target_id)
        target = entries[target_id]

        def stream_pass(client, final_status: str):
            stack = [target_id]
            while stack:
                cur = stack.pop()
                kids = children[cur]
                if kids:
                    batch = b"".join(format_child(entries[cid]) for cid in kids)
                    send_frame(client, batch)
                send_frame(client, b"E\n")
                for cid in reversed(kids):
                    if entries[cid]["kind"] == "directory":
                        stack.append(cid)
                reply = recv_line(client)
                if not stack:
                    if reply.get("status") != final_status:
                        return reply
                elif reply.get("status") != "ok":
                    return reply
            return reply

        with socket.create_connection(("127.0.0.1", self.port), timeout=5) as client:
            client.sendall(f"AUTH {self.token}\nDELETE_CHECKED {path}\n".encode())
            spec = (
                f"D {target['dev']} {target['ino']} {target['mtime']} "
                f"{nsec_of(target)} {int(check_mtime)} {total}\n"
            ).encode()
            send_frame(client, spec)
            ready = recv_line(client)
            if ready.get("status") != "ok":
                return ready
            pass1 = stream_pass(client, "preflight_ok")
            if pass1.get("status") != "preflight_ok":
                return pass1
            if before_pass2 is not None:
                before_pass2()
            return stream_pass(client, "ok")

    def find_by_rel(self, entries, rel: str):
        parts = [p for p in rel.split("/") if p]
        cur = 0
        children = self.children_map(entries)
        for part in parts:
            matches = [cid for cid in children[cur] if entries[cid]["name"] == part]
            self.assertEqual(len(matches), 1, f"Missing {part} in {rel}")
            cur = matches[0]
        return cur, entries[cur]

    def test_capability_and_legacy_scan_isolation(self):
        ping = self.request("PING")
        self.assertEqual(ping["protocol_version"], 6)
        self.assertEqual(ping["scan_stream_version"], 2)
        self.assertIs(ping["checked_delete_v1"], True)
        target = self.root / "photo.bin"
        target.write_bytes(b"1234")

        for legacy in ("SCAN_STREAM", "SCAN_DETAIL"):
            started, entries, _ = self.scan(legacy)
            self.assertNotIn("identity", started)
            for entry in entries.values():
                self.assertNotIn("dev", entry)
                self.assertNotIn("ino", entry)
                self.assertNotIn("mtime_nsec", entry)

        started, entries, _ = self.scan("SCAN_CHECKED")
        self.assertIs(started.get("identity"), True)
        _, photo = self.find_by_rel(entries, "photo.bin")
        st = target.stat()
        self.assertEqual(photo["dev"], st.st_dev)
        self.assertEqual(photo["ino"], st.st_ino)
        self.assertIn("mtime_nsec", photo)

    def test_file_replacements_and_edits_are_rejected_without_deleting(self):
        # 1. File replaced by folder with a new document (#351).
        replaced = self.root / "photo"
        replaced.write_bytes(b"1234")
        # 2. File edited to a different size.
        edited = self.root / "edited"
        edited.write_bytes(b"abcd")
        # 3. File replaced with same size and same mtime, different inode.
        swapped = self.root / "swapped"
        swapped.write_bytes(b"AAAA")
        orig_stat = swapped.stat()
        # 4. Unchanged control file.
        control = self.root / "control"
        control.write_bytes(b"ok")

        _, entries, _ = self.scan("SCAN_CHECKED")
        _, replaced_entry = self.find_by_rel(entries, "photo")
        _, edited_entry = self.find_by_rel(entries, "edited")
        _, swapped_entry = self.find_by_rel(entries, "swapped")
        _, control_entry = self.find_by_rel(entries, "control")

        replaced.unlink()
        replaced.mkdir()
        (replaced / "keep.txt").write_bytes(b"precious")
        self.assertEqual(self.checked_delete_file(replaced, replaced_entry)["status"], "error")
        self.assertTrue((replaced / "keep.txt").is_file())

        edited.write_bytes(b"longer-content")
        self.assertEqual(self.checked_delete_file(edited, edited_entry)["status"], "error")
        self.assertEqual(edited.read_bytes(), b"longer-content")

        alt = self.root / "swapped-new"
        alt.write_bytes(b"BBBB")
        os.utime(alt, ns=(orig_stat.st_atime_ns, orig_stat.st_mtime_ns))
        os.replace(alt, swapped)
        self.assertEqual(self.checked_delete_file(swapped, swapped_entry)["status"], "error")
        self.assertEqual(swapped.read_bytes(), b"BBBB")

        ok = self.checked_delete_file(control, control_entry)
        self.assertEqual(ok["status"], "ok", ok)
        self.assertFalse(control.exists())

    def test_directory_preflight_restream_and_mutated_parent(self):
        folder = self.root / "album"
        sub = folder / "sub"
        sub.mkdir(parents=True)
        (folder / "a.txt").write_bytes(b"1")
        (sub / "b.txt").write_bytes(b"22")
        empty = self.root / "empty"
        empty.mkdir()
        mutated = self.root / "mutated"
        mutated.mkdir()
        drop_me = mutated / "first.txt"
        drop_me.write_bytes(b"x")
        stay_me = mutated / "second.txt"
        stay_me.write_bytes(b"y")

        _, entries, _ = self.scan("SCAN_CHECKED")
        album_id, _ = self.find_by_rel(entries, "album")
        empty_id, _ = self.find_by_rel(entries, "empty")
        mutated_id, _ = self.find_by_rel(entries, "mutated")
        _, first_entry = self.find_by_rel(entries, "mutated/first.txt")

        # Added file before preflight blocks deletion and preserves everything (#352).
        extra = folder / "uploaded.txt"
        extra.write_bytes(b"new-upload")
        res = self.checked_delete_dir(folder, album_id, entries)
        self.assertEqual(res["status"], "error", res)
        self.assertTrue(extra.is_file() and (sub / "b.txt").is_file())
        extra.unlink()

        # Re-scan after removing extra so album matches again, then mutate between Pass 1 and Pass 2.
        _, entries, _ = self.scan("SCAN_CHECKED")
        album_id, _ = self.find_by_rel(entries, "album")
        race_file = sub / "between-passes.txt"
        res = self.checked_delete_dir(
            folder, album_id, entries,
            before_pass2=lambda: race_file.write_bytes(b"late"),
        )
        self.assertEqual(res["status"], "error", res)
        self.assertTrue(race_file.is_file())
        self.assertTrue((folder / "a.txt").is_file())
        race_file.unlink()

        # Unchanged nested directory removes cleanly in post-order.
        _, entries, _ = self.scan("SCAN_CHECKED")
        album_id, _ = self.find_by_rel(entries, "album")
        res = self.checked_delete_dir(folder, album_id, entries)
        self.assertEqual(res, {"status": "ok", "message": "Deleted 4 items"})
        self.assertFalse(folder.exists())

        # Empty directory removes cleanly.
        res = self.checked_delete_dir(empty, empty_id, entries)
        self.assertEqual(res, {"status": "ok", "message": "Deleted 1 items"})
        self.assertFalse(empty.exists())

        # Deleting a child mutates parent's mtime; check_mtime=False still deletes cleanly
        # while an unrelated new child is still rejected.
        self.assertEqual(self.checked_delete_file(drop_me, first_entry)["status"], "ok")
        _, mutated_entries, _ = self.scan("SCAN_CHECKED")
        # Use stale `entries` metadata for `mutated` with only `first.txt` removed.
        stale_mutated = dict(entries)
        first_id, _ = self.find_by_rel(entries, "mutated/first.txt")
        del stale_mutated[first_id]
        intruder = mutated / "intruder.txt"
        intruder.write_bytes(b"z")
        res = self.checked_delete_dir(mutated, mutated_id, stale_mutated, check_mtime=False)
        self.assertEqual(res["status"], "error", res)
        self.assertTrue(intruder.is_file() and stay_me.is_file())
        intruder.unlink()
        res = self.checked_delete_dir(mutated, mutated_id, stale_mutated, check_mtime=False)
        self.assertEqual(res, {"status": "ok", "message": "Deleted 2 items"})
        self.assertFalse(mutated.exists())

    def test_depth_limited_directory_is_reported_in_unreadable_directories(self):
        cur = self.root
        for level in range(1, 65):
            cur = cur / f"d{level}"
            cur.mkdir()
        (cur / "hidden.txt").write_bytes(b"12345678")

        _, entries, done = self.scan("SCAN_CHECKED")
        self.assertGreaterEqual(done["errors"], 1)
        deep_id, _ = self.find_by_rel(entries, "/".join(f"d{i}" for i in range(1, 65)))
        self.assertIn(deep_id, done["unreadable_directories"]["ids"])
        self.assertEqual(done["unreadable_directories"]["omitted"], 0)
        self.assertEqual(len(done["unreadable_directories"]["ids"]),
                         len(set(done["unreadable_directories"]["ids"])))


class ReadOnlyCheckedDeleteTests(DaemonHarness):
    read_only = True

    def test_read_only_refuses_delete_checked(self):
        self.assertIs(self.request("PING")["read_only"], True)
        target = self.root / "file.txt"
        target.write_bytes(b"hello")
        with socket.create_connection(("127.0.0.1", self.port), timeout=5) as client:
            client.sendall(f"AUTH {self.token}\nSCAN_CHECKED {self.root}\n".encode())
            started, _ = frame(client)
            self.assertEqual(started["type"], "started")
            while True:
                item, _ = frame(client)
                if item["type"] == "done":
                    break
        with socket.create_connection(("127.0.0.1", self.port), timeout=5) as client:
            client.sendall(f"AUTH {self.token}\nDELETE_CHECKED {target}\n".encode())
            reply = recv_line(client)
        self.assertEqual(reply["status"], "error")
        self.assertTrue(target.is_file())


if __name__ == "__main__":
    unittest.main()
