import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import ts from "typescript";

const transpile = source => ts.transpileModule(source, { compilerOptions: { target: ts.ScriptTarget.ES2020, module: ts.ModuleKind.ESNext } }).outputText;
const url = source => `data:text/javascript;base64,${Buffer.from(source).toString("base64")}`;
const scanView = url(transpile(await readFile(new URL("../src/scanView.ts", import.meta.url), "utf8")));
const source = transpile(await readFile(new URL("../src/cleanupSummary.ts", import.meta.url), "utf8")).replace('"./scanView"', JSON.stringify(scanView));
const { parseCleanup, CLEANUP_RULES, MAX_CLEANUP_ITEMS } = await import(url(source));

const expected = { serial: "phone", generation: "scan-a", revision: 3, root_path: "/sdcard", read_only: false, total_size: 1000 };
const item = (id, parent, path, type, size) => ({ path: `/sdcard/${path}`, node: {
  id, parent_id: parent, name: path.slice(path.lastIndexOf("/") + 1), type, size, counted: true, child_count: type === "directory" ? 1 : 0, can_delete: true,
} });
const group = (rule, items, count = items.length, size = items.reduce((sum, entry) => sum + entry.node.size, 0)) =>
  ({ rule, title: `Title ${rule}`, reason: `Reason ${rule}`, count, size, items });
const report = () => ({ generation: "scan-a", revision: 3, total_size: 1000, groups: [
  group("whatsapp_sent", [item(5, 4, "WhatsApp/Media/WhatsApp Images/Sent", "directory", 300)]),
  group("telegram_media", []),
  group("thumbnails", [item(8, 7, "DCIM/.thumbnails", "directory", 40)]),
  group("trashed", [item(10, 9, "Pictures/.trashed-1-b.jpg", "file", 20), item(11, 9, "Pictures/.trashed-1-a.jpg", "file", 10)]),
  group("old_apk", [item(13, 12, "Download/old.apk", "file", 50)]),
] });
const parse = (data, scope = expected) => parseCleanup(JSON.stringify(data), scope);

test("valid responses keep every rule in order with its totals", () => {
  const result = parse(report());
  assert.deepEqual(result.groups.map(entry => entry.rule), [...CLEANUP_RULES]);
  assert.equal(result.matched_size, 420);
  assert.deepEqual(result.groups[3].items, report().groups[3].items);
  assert.equal(result.groups[0].reason, "Reason whatsapp_sent");
});

test("a bounded listing may cover only part of a rule's matches", () => {
  const items = Array.from({ length: MAX_CLEANUP_ITEMS }, (_, index) => item(100 + index, 9, `Pictures/.trashed-1-${index}`, "file", 5));
  const data = report();
  data.groups[3] = group("trashed", items, 80, 400);
  data.groups[0] = group("whatsapp_sent", []);
  data.groups[2] = group("thumbnails", []);
  assert.equal(parse(data).groups[3].count, 80);
  data.groups[3] = group("trashed", items.slice(1), 80, 400);
  assert.throws(() => parse(data), /does not match/);
});

test("mismatched scope, order, kinds and totals are rejected", () => {
  const cases = [
    data => { data.revision = 2; },
    data => { data.generation = "other"; },
    data => { data.total_size = 999; },
    data => { data.groups.reverse(); },
    data => { data.groups.pop(); },
    data => { data.groups[0].reason = ""; },
    data => { data.groups[3].items.reverse(); },
    data => { data.groups[3].size = 29; },
    data => { data.groups[3].count = 3; },
    data => { data.groups[2].items[0].node.type = "file"; },
    data => { data.groups[4].items[0].node.type = "directory"; },
    data => { data.groups[4].items[0].node.size = 0; data.groups[4].size = 0; },
    data => { data.groups[4].items[0].node.id = 5; },
    data => { data.groups[1] = group("telegram_media", [], 0, 5); },
    data => { data.groups[3].items[0] = item(10, 5, "WhatsApp/Media/WhatsApp Images/Sent/.trashed-1-b.jpg", "file", 20); },
    data => { data.groups[0] = group("whatsapp_sent", [item(5, 4, "WhatsApp/Media/WhatsApp Images/Sent", "directory", 900)]); },
  ];
  for (const change of cases) {
    const data = report();
    change(data);
    assert.throws(() => parse(data), /does not match/, String(change));
  }
});

test("read-only scans may list matches but never offer deletion", () => {
  const scope = { ...expected, read_only: true };
  assert.throws(() => parse(report(), scope));
  const data = report();
  for (const entry of data.groups) for (const row of entry.items) row.node.can_delete = false;
  assert.equal(parse(data, scope).groups[4].items[0].node.can_delete, false);
});
