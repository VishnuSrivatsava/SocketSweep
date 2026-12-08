import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import ts from "typescript";

const transpile = source => ts.transpileModule(source, { compilerOptions: { target: ts.ScriptTarget.ES2020, module: ts.ModuleKind.ESNext } }).outputText;
const url = source => `data:text/javascript;base64,${Buffer.from(source).toString("base64")}`;
const scanView = url(transpile(await readFile(new URL("../src/scanView.ts", import.meta.url), "utf8")));
const tauri = url("export const invoke = () => { throw new Error('No IPC in unit tests'); };");
const source = transpile(await readFile(new URL("../src/daemonIpc.ts", import.meta.url), "utf8"))
  .replace('"./scanView"', JSON.stringify(scanView)).replace('"@tauri-apps/api/core"', JSON.stringify(tauri));
const { parseAdoptedSessions } = await import(url(source));

const summary = (serial, root_path = "/sdcard/DCIM") => JSON.stringify({
  serial, status: "ok", generation: "scan-a", revision: 0, root_path, read_only: false,
  root: { id: 0, parent_id: null, name: "DCIM", size: 0, type: "directory", counted: true, child_count: 0, can_delete: false },
  total_size: 0, total_files: 0, total_dirs: 1, errors: 0, skipped: 0, scan_time_ms: 1,
});
const entry = overrides => ({ serial: "phone-a", read_only: false, scan_root: "/sdcard/DCIM", scan: null, ...overrides });

test("a finished scan is adopted and its root is the one to rescan", () => {
  const [adopted] = parseAdoptedSessions([entry({ scan: summary("phone-a"), scan_root: "/data" })]);
  assert.equal(adopted.serial, "phone-a");
  assert.equal(adopted.scan.generation, "scan-a");
  assert.equal(adopted.scanRoot, "/sdcard/DCIM");
});

test("a phone without a finished scan rescans its last folder, or shared storage", () => {
  assert.deepEqual(parseAdoptedSessions([entry({ read_only: true })]),
    [{ serial: "phone-a", readOnly: true, scan: null, scanRoot: "/sdcard/DCIM" }]);
  assert.equal(parseAdoptedSessions([entry({ scan_root: null })])[0].scanRoot, "/sdcard");
});

test("a malformed or foreign scan costs only a rescan", () => {
  for (const scan of ["{", JSON.stringify({ status: "ok" }), summary("phone-b")]) {
    const [adopted] = parseAdoptedSessions([entry({ scan })]);
    assert.equal(adopted.scan, null);
    assert.equal(adopted.scanRoot, "/sdcard/DCIM");
  }
});

test("a malformed session list is rejected as a whole", () => {
  for (const raw of [null, {}, [entry({ serial: "" })], [entry(), entry()], [entry({ read_only: "no" })],
    [entry({ scan_root: "relative" })], [entry({ scan: {} })], [entry({ serial: 7 })]]) {
    assert.throws(() => parseAdoptedSessions(raw), /Invalid session list/);
  }
  assert.deepEqual(parseAdoptedSessions([]), []);
});
