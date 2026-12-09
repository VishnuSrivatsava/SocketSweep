import { readFile } from "node:fs/promises";
import { test } from "node:test";
import assert from "node:assert/strict";
import ts from "typescript";

const source = await readFile(new URL("../src/exportTransfer.ts", import.meta.url), "utf8");
const { outputText } = ts.transpileModule(source, { compilerOptions: { target: ts.ScriptTarget.ES2020, module: ts.ModuleKind.ESNext } });
const { parseExportProgress, parseExportResult, parseBulkExportResult, classifyExportError } = await import(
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
  assert.equal(parseExportProgress(progress({ stage: "verifying" }), EXPORT_ID), null);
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
