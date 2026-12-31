import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import ts from "typescript";

const transpile = source => ts.transpileModule(source, { compilerOptions: { target: ts.ScriptTarget.ES2020, module: ts.ModuleKind.ESNext } }).outputText;
const url = source => `data:text/javascript;base64,${Buffer.from(source).toString("base64")}`;
const scanView = url(transpile(await readFile(new URL("../src/scanView.ts", import.meta.url), "utf8")));
const source = transpile(await readFile(new URL("../src/duplicateResults.ts", import.meta.url), "utf8")).replace('"./scanView"', JSON.stringify(scanView));
const { parseDuplicatePage, parseDuplicateProgress, extraCopies, groupKey, keptCopy, MAX_DUPLICATE_GROUPS, MAX_DUPLICATE_COPIES_LISTED } = await import(url(source));

const expected = { serial: "phone", generation: "scan-a", revision: 3, root_path: "/sdcard", read_only: false, total_size: 1_000_000 };
const copy = (id, name, size, modified = 1_700_000_000) => ({ path: `/sdcard/${name}`, node: {
  id, parent_id: 0, name, type: "file", size, counted: true, child_count: 0, can_delete: true, modified,
} });
const group = (size, files, copies = files.length, all_cleanup = false) => ({ size, copies, reclaimable: size * (copies - 1), all_cleanup, files });
const report = () => ({
  generation: "scan-a", revision: 3, checked: true, skip: 0, has_more: false,
  group_count: 2, copy_count: 5, reclaimable: 2_000 + 2 * 300, changed: 1, unavailable: 0,
  groups: [
    group(2_000, [copy(4, "video.mp4", 2_000, 10), copy(9, "video (1).mp4", 2_000, 20)]),
    group(300, [copy(2, "a.jpg", 300), copy(3, "b.jpg", 300), copy(7, "c.jpg", 300)]),
  ],
});
const parse = (data, skip = 0, scope = expected) => parseDuplicatePage(JSON.stringify(data), scope, skip);

test("a checked page keeps its groups, copies, dates and totals", () => {
  const page = parse(report());
  assert.equal(page.checked, true);
  assert.deepEqual(page.groups.map(g => g.files.map(f => f.node.id)), [[4, 9], [2, 3, 7]]);
  assert.equal(page.groups[0].files[1].node.modified, 20);
  assert.deepEqual([page.group_count, page.copy_count, page.reclaimable, page.changed], [2, 5, 2_600, 1]);
});

test("an unchecked scan is an empty page, never a list", () => {
  const empty = { ...report(), checked: false, group_count: 0, copy_count: 0, reclaimable: 0, changed: 0, groups: [] };
  assert.equal(parse(empty).checked, false);
  assert.throws(() => parse({ ...report(), checked: false }));
  assert.throws(() => parse({ ...empty, group_count: 1 }));
});

test("partly listed groups and continued pages are accepted within their bounds", () => {
  const files = Array.from({ length: MAX_DUPLICATE_COPIES_LISTED }, (_, i) => copy(10 + i, `f${i}`, 10));
  const big = { ...report(), group_count: 1, groups: [group(10, files, 500)] };
  assert.equal(parse(big).groups[0].copies, 500);
  assert.throws(() => parse({ ...big, groups: [group(10, files.slice(1), 500)] }), "fewer listed must mean the listing limit");
  const next = { ...report(), skip: 25, group_count: 27 };
  assert.equal(parse(next, 25).skip, 25);
  assert.throws(() => parse(next, 0), "the skip must match the request");
  assert.throws(() => parse({ ...report(), group_count: 1 }), "more groups than exist");
  assert.throws(() => parse({ ...report(), groups: Array(MAX_DUPLICATE_GROUPS + 1).fill(report().groups[0]) }));
  assert.throws(() => parse({ ...report(), groups: [], has_more: true }));
});

test("malformed groups, foreign scans and impossible copies are rejected", () => {
  for (const raw of ["{", "null", "[]"]) assert.throws(() => parseDuplicatePage(raw, expected, 0));
  const broken = [
    g => { g.groups[0].files[1].node.size = 1_999; },
    g => { g.groups[0].reclaimable = 1; },
    g => { delete g.groups[0].all_cleanup; },
    g => { g.groups[0].all_cleanup = "yes"; },
    g => { g.groups[0].copies = 1; g.groups[0].files.pop(); g.groups[0].reclaimable = 0; },
    g => { g.groups[1].files[0] = copy(4, "video.mp4", 300); },
    g => { g.groups[0].files[0].node.type = "directory"; },
    g => { g.groups[0].files[0].node.counted = false; },
    g => { g.groups[0].size = 0; },
    g => { g.groups[0].files[0].node.id = 0; },
    g => { g.groups[0].files[0].path = "/elsewhere/video.mp4"; },
    g => { g.revision = 2; },
    g => { g.generation = "scan-b"; },
    g => { g.changed = -1; },
  ];
  for (const [index, change] of broken.entries()) {
    const data = report();
    change(data);
    assert.throws(() => parse(data), `case ${index}`);
  }
  assert.throws(() => parse(report(), 0, { ...expected, revision: 4 }));
});

test("progress must belong to this check and stay within its totals", () => {
  const value = { job_id: "job-1", stage: "comparing", files_done: 2, files_total: 3, bytes_done: 10, bytes_total: 30 };
  assert.deepEqual(parseDuplicateProgress(value, "job-1"),
    { jobId: "job-1", stage: "comparing", filesDone: 2, filesTotal: 3, bytesDone: 10, bytesTotal: 30 });
  assert.equal(parseDuplicateProgress(value, "job-2"), null);
  for (const change of [{ stage: "copying" }, { files_done: 4 }, { bytes_done: 31 }, { bytes_total: -1 }, { files_total: 1.5 }]) {
    assert.equal(parseDuplicateProgress({ ...value, ...change }, "job-1"), null);
  }
});

test("the oldest copy is kept unless another is picked, and only chosen sets are cleaned", () => {
  const { groups } = parse(report());
  const [video, photos] = groups;
  assert.equal(keptCopy(video, new Map()), 4);
  assert.equal(keptCopy(photos, new Map([[groupKey(photos), 7]])), 7);
  assert.equal(keptCopy(photos, new Map([[groupKey(photos), 99]])), 2, "a pick no longer listed falls back");
  assert.deepEqual(extraCopies(groups, new Set(), new Map()), []);
  assert.deepEqual(extraCopies(groups, new Set([groupKey(photos)]), new Map()), [3, 7]);
  assert.deepEqual(extraCopies(groups, new Set(groups.map(groupKey)), new Map([[groupKey(photos), 3], [groupKey(video), 9]])), [4, 2, 7]);
});

test("all-cleanup groups require an explicit Keep choice before deleting", () => {
  const data = report();
  data.groups[1].all_cleanup = true;
  const { groups } = parse(data);
  const cleanupGroup = groups[1];
  const key = groupKey(cleanupGroup);
  assert.equal(keptCopy(cleanupGroup, new Map()), null);
  assert.equal(keptCopy(cleanupGroup, new Map([[key, 99]])), null, "an unlisted pick still requires an explicit choice");
  assert.deepEqual(extraCopies(groups, new Set([key]), new Map()), []);
  assert.equal(keptCopy(cleanupGroup, new Map([[key, 3]])), 3);
  assert.deepEqual(extraCopies(groups, new Set([key]), new Map([[key, 3]])), [2, 7]);
});
