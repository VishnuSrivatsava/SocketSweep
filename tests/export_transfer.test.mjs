import { readFile } from "node:fs/promises";
import { test } from "node:test";
import assert from "node:assert/strict";
import ts from "typescript";

const source = await readFile(new URL("../src/exportTransfer.ts", import.meta.url), "utf8");
const { outputText } = ts.transpileModule(source, { compilerOptions: { target: ts.ScriptTarget.ES2020, module: ts.ModuleKind.ESNext } });
const { parseExportProgress, parseExportResult, parseBulkExportResult, parseUploadResult, classifyExportError, uploadSummary } = await import(
  `data:text/javascript;base64,${Buffer.from(outputText).toString("base64")}`);

const EXPORT_ID = "e-1234";
const progress = (overrides = {}) => ({
  export_id: EXPORT_ID, stage: "transferring", bytes_copied: 4096, total_bytes: 67108864, ...overrides,
});

test("accepts well-formed progress payloads with a matching export id", () => {
  for (const stage of ["transferring", "committing"]) {
    const parsed = parseExportProgress(progress({ stage }), EXPORT_ID);
    assert.deepEqual(parsed, { exportId: EXPORT_ID, stage, bytesCopied: 4096, totalBytes: 67108864 });
  }
});

test("rejects foreign, malformed, or lying progress payloads", () => {
  assert.equal(parseExportProgress(progress(), "other-id"), null);
  assert.equal(parseExportProgress(progress({ export_id: 7 }), EXPORT_ID), null);
  assert.equal(parseExportProgress(progress({ stage: "uploading" }), EXPORT_ID), null);
  assert.equal(parseExportProgress(progress({ stage: null }), EXPORT_ID), null);
  assert.equal(parseExportProgress(progress({ bytes_copied: -1 }), EXPORT_ID), null);
  assert.equal(parseExportProgress(progress({ bytes_copied: 1.5 }), EXPORT_ID), null);
  assert.equal(parseExportProgress(progress({ bytes_copied: "4096" }), EXPORT_ID), null);
  assert.equal(parseExportProgress(progress({ total_bytes: Number.MAX_SAFE_INTEGER + 1 }), EXPORT_ID), null);
  assert.equal(parseExportProgress(null, EXPORT_ID), null);
  assert.equal(parseExportProgress("progress", EXPORT_ID), null);
  assert.equal(parseExportProgress([progress()], EXPORT_ID), null);
});

const result = (overrides = {}) => ({
  status: "saved", name: "report.pdf", path: "/tmp/report.pdf", size: 67108864,
  sha256: "a".repeat(64), caveat: null, ...overrides,
});

test("accepts a well-formed saved result including a caveat", () => {
  const caveat = "Export saved, but the directory sync failed: ENOSPC";
  const parsed = parseExportResult(result({ caveat }));
  assert.equal(parsed.name, "report.pdf");
  assert.equal(parsed.path, "/tmp/report.pdf");
  assert.equal(parsed.size, 67108864);
  assert.equal(parsed.caveat, caveat);
  assert.equal(parseExportResult(result()).caveat, null);
});

test("rejects results that are not verified saves", () => {
  const invalid = [
    result({ status: "failed" }),
    result({ status: undefined }),
    result({ name: "" }),
    result({ name: 5 }),
    result({ path: "" }),
    result({ size: -1 }),
    result({ size: 1.5 }),
    result({ sha256: "zz" }),
    result({ sha256: "a".repeat(63) }),
    result({ caveat: 9 }),
    null, "saved", [], undefined,
  ];
  for (const value of invalid) assert.throws(() => parseExportResult(value), /unexpected result/);
});

test("classifies backend error text into distinct kinds", () => {
  assert.equal(classifyExportError("Export cancelled"), "cancelled");
  assert.equal(classifyExportError("Destination already exists; choose a fresh name. Export never overwrites files."), "collision");
  assert.equal(classifyExportError("Source changed during export; rescan and retry."), "source-changed");
  assert.equal(classifyExportError("Daemon identity changed; reconnect and retry."), "stale-session");
  assert.equal(classifyExportError("The device session changed; reconnect and retry the export."), "stale-session");
  assert.equal(classifyExportError("Device connection lost during transfer. Reconnect and retry."), "stale-session");
  assert.equal(classifyExportError("Export timed out. Reconnect and retry."), "stale-session");
  assert.equal(classifyExportError("Cannot write the export staging file: ENOSPC"), "failed");
});

test("bulk progress carries which file of how many, and nothing else is accepted", () => {
  assert.deepEqual(parseExportProgress(progress({ item: 2, items: 3 }), EXPORT_ID),
    { exportId: EXPORT_ID, stage: "transferring", bytesCopied: 4096, totalBytes: 67108864, item: 2, items: 3 });
  for (const bad of [{ item: 0, items: 3 }, { item: 4, items: 3 }, { item: 1 }, { items: 2 }, { item: "1", items: 2 }, { item: 1.5, items: 2 }]) {
    assert.equal(parseExportProgress(progress(bad), EXPORT_ID), null, JSON.stringify(bad));
  }
});

test("bulk results must list exactly the saved files and their total", () => {
  const file = (name, size) => ({ name, path: `/Users/u/Saved/${name}`, size, sha256: "b".repeat(64) });
  const good = { status: "saved", folder: "/Users/u/Saved", count: 2, size: 7, caveat: null, files: [file("a.txt", 3), file("b (2).txt", 4)] };
  const parsed = parseBulkExportResult(good, 2);
  assert.equal(parsed.count, 2);
  assert.equal(parsed.files[1].name, "b (2).txt");
  assert.equal(parseBulkExportResult({ ...good, caveat: "sync failed" }, 2).caveat, "sync failed");
  for (const bad of [
    { ...good, status: "error" }, { ...good, folder: "" }, { ...good, count: 3 }, { ...good, size: 8 },
    { ...good, files: [file("a.txt", 7)] }, { ...good, files: [file("a.txt", 3), { ...file("b", 4), sha256: "x" }] },
    { ...good, caveat: "" }, { ...good, files: "nope" },
  ]) {
    assert.throws(() => parseBulkExportResult(bad, 2), /unexpected result/, JSON.stringify(bad));
  }
  assert.throws(() => parseBulkExportResult(good, 3), /unexpected result/);
});

test("a bulk save cancelled part-way still reads as a cancellation", () => {
  assert.equal(classifyExportError("Saved 2 of 5 files, then stopped: Export cancelled"), "cancelled");
  assert.equal(classifyExportError("Saved 2 of 5 files, then stopped: Device connection lost. Reconnect and retry."), "stale-session");
});

test("upload results must list each phone file inside the folder, with the total", () => {
  const files = [{ name: "a.jpg", path: "/sdcard/Download/a.jpg", size: 3 }, { name: "a (2).jpg", path: "/sdcard/Download/a (2).jpg", size: 7 }];
  const result = { status: "uploaded", folder: "/sdcard/Download", count: 2, size: 10, files };
  assert.deepEqual(parseUploadResult(result), { folder: "/sdcard/Download", count: 2, size: 10, files, folders: [], createdFolders: 0, skipped: 0 });
  for (const broken of [
    { ...result, status: "saved" },
    { ...result, count: 3 },
    { ...result, size: 11 },
    { ...result, folder: "" },
    { ...result, files: [files[0], { ...files[1], path: "/sdcard/DCIM/a (2).jpg" }] },
    { ...result, files: [files[0], { ...files[1], size: -1 }] },
    { ...result, count: 0, size: 0, files: [] },
  ]) assert.throws(() => parseUploadResult(broken), /unexpected result/);
});

test("a folder upload reports the folders it created and files inside them", () => {
  const result = {
    status: "uploaded", folder: "/sdcard/Download", count: 2, size: 7, created_folders: 2, skipped: 1,
    folders: [{ name: "Trip (2)", path: "/sdcard/Download/Trip (2)" }],
    files: [
      { name: "a.jpg", path: "/sdcard/Download/Trip (2)/a.jpg", size: 3 },
      { name: "b.jpg", path: "/sdcard/Download/Trip (2)/day 1/b.jpg", size: 4 },
    ],
  };
  assert.deepEqual(parseUploadResult(result), {
    folder: "/sdcard/Download", count: 2, size: 7, createdFolders: 2, skipped: 1,
    folders: result.folders, files: result.files,
  });
  // An empty folder is a result too.
  assert.equal(parseUploadResult({ ...result, count: 0, size: 0, files: [] }).createdFolders, 2);
  for (const broken of [
    { ...result, created_folders: 0 },
    { ...result, skipped: -1 },
    { ...result, folders: [{ name: "Trip", path: "/sdcard/DCIM/Trip" }] },
    { ...result, folders: [{ name: "x/y", path: "/sdcard/Download/x/y" }] },
    { ...result, folders: "Trip" },
    { ...result, files: [result.files[0], { ...result.files[1], path: "/sdcard/DCIM/b.jpg" }] },
    { ...result, files: [result.files[0], { ...result.files[1], path: "/sdcard/Download/../b.jpg" }] },
  ]) assert.throws(() => parseUploadResult(broken), /unexpected result/);
});

test("an upload summary names folders and files the way the toast reads", () => {
  const at = (path, size = 1) => ({ name: path.split("/").at(-1), path: `/sdcard/Download/${path}`, size });
  const result = (files, folders, createdFolders = folders.length) => ({
    folder: "/sdcard/Download", count: files.length, size: files.length, files, createdFolders, skipped: 0,
    folders: folders.map(name => ({ name, path: `/sdcard/Download/${name}` })),
  });
  assert.equal(uploadSummary(result([at("a.jpg")], [])), "a.jpg");
  assert.equal(uploadSummary(result([at("a.jpg"), at("b.jpg")], [])), "2 files");
  assert.equal(uploadSummary(result([at("Trip (2)/a.jpg"), at("Trip (2)/day/b.jpg")], ["Trip (2)"], 2)), "Trip (2) with 2 files");
  assert.equal(uploadSummary(result([], ["Empty"])), "Empty, with no files");
  assert.equal(uploadSummary(result([at("A/x"), at("notes.txt")], ["A", "B"])), "2 folders and notes.txt");
});

test("a cancelled upload reads as a cancellation, whole or part-way", () => {
  assert.equal(classifyExportError("Upload cancelled"), "cancelled");
  assert.equal(classifyExportError("Uploaded 1 of 3 files, then stopped: Upload cancelled"), "cancelled");
  assert.equal(classifyExportError("Not enough free space on the phone for a.jpg."), "failed");
});
