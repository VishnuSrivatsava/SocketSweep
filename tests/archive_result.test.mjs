import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import ts from "typescript";

const transpile = source => ts.transpileModule(source, { compilerOptions: { target: ts.ScriptTarget.ES2020, module: ts.ModuleKind.ESNext } }).outputText;
const url = source => `data:text/javascript;base64,${Buffer.from(source).toString("base64")}`;
const load = async name => transpile(await readFile(new URL(`../src/${name}`, import.meta.url), "utf8"));
const scanView = url(await load("scanView.ts"));
const exportTransfer = url(await load("exportTransfer.ts"));
const source = (await load("archiveResult.ts")).replace('"./scanView"', JSON.stringify(scanView)).replace('"./exportTransfer"', JSON.stringify(exportTransfer));
const { parseArchiveResult } = await import(url(source));
const { parseExportProgress } = await import(exportTransfer);

const scope = { serial: "phone", generation: "scan-a", revision: 4 };
const summary = revision => ({
  ...scope, revision, status: "ok", root_path: "/sdcard", read_only: false,
  total_size: 5, total_files: 1, total_dirs: 1, errors: 0, skipped: 0, scan_time_ms: 0,
  root: { id: 0, parent_id: null, name: "sdcard", type: "directory", size: 5, counted: true, child_count: 1, can_delete: false },
});
const saved = (name, size, source) => ({ name, path: `/Users/me/Archive/${name}`, size, sha256: "a".repeat(64), source });
const report = () => ({
  status: "archived", folder: "/Users/me/Archive", count: 3,
  archived: [saved("a.mp4", 10, "/sdcard/DCIM/a.mp4"), saved("b.mp4", 20, "/sdcard/DCIM/b.mp4")],
  kept: [{ source: "/sdcard/DCIM/c.mp4", size: 5, reason: "Changed on the phone since the scan", copy: "/Users/me/Archive/c.mp4" }],
  unknown: [],
  removed: { files: 2, dirs: 0, size: 30 }, summary: summary(6), stopped: null, cancelled: false, scan_lost: false, caveat: null,
});
const parse = (data, count = 3) => parseArchiveResult(JSON.stringify(data), scope, count);

test("a report accounts for every file and returns the advanced scan", () => {
  const result = parse(report());
  assert.deepEqual(result.archived.map(file => file.source), ["/sdcard/DCIM/a.mp4", "/sdcard/DCIM/b.mp4"]);
  assert.equal(result.kept[0].copy, "/Users/me/Archive/c.mp4");
  assert.equal(result.summary.revision, 6);
  assert.equal(result.scanLost, false);
});

test("nothing archived returns no scan; a lost scan returns none either", () => {
  const none = { ...report(), archived: [], removed: { files: 0, dirs: 0, size: 0 }, summary: null, cancelled: true, stopped: "Archive cancelled",
    kept: ["a", "b", "c"].map(name => ({ source: `/sdcard/DCIM/${name}.mp4`, size: 1, reason: "Copied, but the archive was cancelled before deleting it", copy: null })) };
  assert.equal(parse(none).summary, null);
  assert.throws(() => parse({ ...none, summary: summary(4) }), "a scan with nothing deleted");
  const lost = { ...report(), summary: null, scan_lost: true, stopped: "Permission denied" };
  assert.equal(parse(lost).scanLost, true);
  assert.throws(() => parse({ ...report(), scan_lost: true }), "a lost scan cannot come back");
  assert.throws(() => parse({ ...report(), summary: null }), "deletions must return the scan");
});

test("unconfirmed deletions reconcile separately and require scan_lost", () => {
  const uncertain = {
    ...report(),
    archived: [saved("a.mp4", 10, "/sdcard/DCIM/a.mp4")],
    unknown: [{ source: "/sdcard/DCIM/b.mp4", size: 20, reason: "Deletion could not be confirmed: Invalid deletion response", copy: "/Users/me/Archive/b.mp4" }],
    kept: [{ source: "/sdcard/DCIM/c.mp4", size: 5, reason: "Copied and checked, but not deleted: Invalid deletion response", copy: "/Users/me/Archive/c.mp4" }],
    removed: { files: 1, dirs: 0, size: 10 },
    summary: null,
    stopped: "Invalid deletion response",
    scan_lost: true,
  };
  const parsed = parse(uncertain);
  assert.equal(parsed.archived.length, 1);
  assert.equal(parsed.unknown.length, 1);
  assert.equal(parsed.kept.length, 1);
  assert.throws(() => parse({ ...uncertain, scan_lost: false }), "unknown must mark the scan lost");
  assert.throws(() => parse({ ...uncertain, unknown: [{ ...uncertain.unknown[0], copy: null }] }), "unknown must retain a copy path");
  assert.throws(() => parse({ ...uncertain, kept: [{ ...uncertain.kept[0], source: "/sdcard/DCIM/b.mp4" }] }), "duplicate source across unknown and kept");
  assert.throws(() => parse({ ...report(), unknown: "nope" }));
});

test("files missing, repeated or miscounted are rejected", () => {
  const broken = [
    data => { data.kept = []; },
    data => { data.kept[0].source = "/sdcard/DCIM/a.mp4"; },
    data => { data.removed.size = 29; },
    data => { data.removed.files = 3; },
    data => { data.summary = summary(5); },
    data => { data.summary = { ...summary(6), generation: "scan-b" }; },
    data => { data.archived[0].sha256 = "nope"; },
    data => { data.kept[0].reason = ""; },
    data => { data.status = "saved"; },
    data => { data.count = 2; },
  ];
  for (const [index, change] of broken.entries()) {
    const data = report();
    change(data);
    assert.throws(() => parse(data), `case ${index}`);
  }
  assert.throws(() => parse(report(), 4));
});

test("archive progress stages are accepted alongside the export ones", () => {
  for (const stage of ["transferring", "committing", "verifying", "deleting"]) {
    assert.equal(parseExportProgress({ export_id: "x", stage, bytes_copied: 1, total_bytes: 2, item: 1, items: 2 }, "x").stage, stage);
  }
  assert.equal(parseExportProgress({ export_id: "x", stage: "uploading", bytes_copied: 1, total_bytes: 2 }, "x"), null);
});
