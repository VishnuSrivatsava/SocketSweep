import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import ts from "typescript";

const source = await readFile(new URL("../src/fileViewOptions.ts", import.meta.url), "utf8");
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { target: ts.ScriptTarget.ES2020, module: ts.ModuleKind.ESNext },
});
const { DEFAULT_FILE_VIEW, parseFileViewOptions, loadFileViewOptions, saveFileViewOptions, viewOptionsArgument, formatModified } = await import(
  `data:text/javascript;base64,${Buffer.from(outputText).toString("base64")}`
);

const memory = (initial = null) => {
  let value = initial;
  return { getItem: () => value, setItem: (_key, next) => { value = next; }, get value() { return value; } };
};

test("only known sorts and offered age filters survive loading", () => {
  assert.deepEqual(parseFileViewOptions({ sort: "date", olderThanDays: 365 }), { sort: "date", olderThanDays: 365 });
  assert.deepEqual(parseFileViewOptions({ sort: "name", olderThanDays: null }), { sort: "name", olderThanDays: null });
  for (const bad of [null, [], "date", { sort: "colour", olderThanDays: null }, { sort: "date", olderThanDays: 3 },
    { sort: "date", olderThanDays: "365" }, { sort: "date" }, { sort: "date", olderThanDays: null, extra: true }]) {
    assert.deepEqual(parseFileViewOptions(bad), DEFAULT_FILE_VIEW, JSON.stringify(bad));
  }
});

test("the choice round-trips through storage and corrupt storage falls back", () => {
  const storage = memory();
  saveFileViewOptions({ sort: "date", olderThanDays: 730 }, storage);
  assert.deepEqual(loadFileViewOptions(storage), { sort: "date", olderThanDays: 730 });
  assert.deepEqual(loadFileViewOptions(memory("{not json")), DEFAULT_FILE_VIEW);
  assert.deepEqual(loadFileViewOptions(memory(null)), DEFAULT_FILE_VIEW);
  assert.deepEqual(loadFileViewOptions({ getItem: () => { throw new Error("denied"); } }), DEFAULT_FILE_VIEW);
  assert.doesNotThrow(() => saveFileViewOptions(DEFAULT_FILE_VIEW, { setItem: () => { throw new Error("full"); } }));
  assert.deepEqual(loadFileViewOptions(undefined), DEFAULT_FILE_VIEW);
});

test("denied access to localStorage falls back instead of throwing", () => {
  const original = Object.getOwnPropertyDescriptor(globalThis, "localStorage");
  Object.defineProperty(globalThis, "localStorage", {
    configurable: true,
    get() { throw new DOMException("Access is denied", "SecurityError"); },
  });
  try {
    assert.deepEqual(loadFileViewOptions(), DEFAULT_FILE_VIEW);
    assert.doesNotThrow(() => saveFileViewOptions(DEFAULT_FILE_VIEW));
  } finally {
    if (original) Object.defineProperty(globalThis, "localStorage", original);
    else delete globalThis.localStorage;
  }
});

test("the backend gets options only when they differ from the default", () => {
  assert.equal(viewOptionsArgument(DEFAULT_FILE_VIEW), null);
  assert.deepEqual(viewOptionsArgument({ sort: "name", olderThanDays: null }), { sort: "name", older_than_days: null });
  assert.deepEqual(viewOptionsArgument({ sort: "size", olderThanDays: 30 }), { sort: "size", older_than_days: 30 });
});

test("modification times format as short dates and unknown times as a dash", () => {
  assert.equal(formatModified(0).includes("1970") || formatModified(0).includes("1969"), true);
  assert.match(formatModified(1_700_000_000), /2023/);
  assert.equal(formatModified(null), "—");
  assert.equal(formatModified(undefined), "—");
});
