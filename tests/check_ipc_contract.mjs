// Invoked by scan_store::tests::rust_payloads_match_frontend_contracts.
// The Rust test passes the actual serialized IPC values on stdin.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import ts from "typescript";

const fixture = JSON.parse(readFileSync(0, "utf8"));
const source = name => readFileSync(new URL(`../src/${name}`, import.meta.url), "utf8");
const transpile = name => ts.transpileModule(source(name), {
  compilerOptions: { target: ts.ScriptTarget.ES2020, module: ts.ModuleKind.ESNext },
}).outputText;
const moduleUrl = code => `data:text/javascript;base64,${Buffer.from(code).toString("base64")}`;
const scanViewUrl = moduleUrl(transpile("scanView.ts"));
const scan = await import(scanViewUrl);
const loadParser = async name => import(moduleUrl(transpile(name).replace('"./scanView"', JSON.stringify(scanViewUrl))));

// Compare the actual Rust constants to declarations in their owning frontend files.
for (const [name, file] of [
  ["MAX_BULK_DELETE", "scanIpc.ts"],
  ["MAX_BULK_EXPORT", "scanIpc.ts"],
  ["MAX_SEARCH_RESULTS", "searchResults.ts"],
  ["MAX_SEARCH_QUERY_BYTES", "SearchFiles.tsx"],
  ["MAX_DUPLICATE_GROUPS", "duplicateResults.ts"],
  ["MAX_DUPLICATE_COPIES_LISTED", "duplicateResults.ts"],
  ["MAX_CLEANUP_ITEMS", "cleanupSummary.ts"],
]) {
  const ast = ts.createSourceFile(file, source(file), ts.ScriptTarget.Latest, true);
  const declarations = ast.statements.filter(ts.isVariableStatement)
    .flatMap(statement => [...statement.declarationList.declarations])
    .filter(declaration => ts.isIdentifier(declaration.name) && declaration.name.text === name);
  assert.equal(declarations.length, 1, `${file}: expected one declaration of ${name}`);
  const initializer = declarations[0].initializer;
  assert.ok(initializer && ts.isNumericLiteral(initializer), `${file}: expected a numeric constant for ${name}`);
  assert.equal(Number(initializer.text), fixture.limits[name], `${name}: Rust and TypeScript disagree`);
}

const summary = scan.parseScanSummary(JSON.parse(fixture.summary));
assert.equal(summary.serial, "contract-phone");
assert.equal(summary.total_files, fixture.file_count);
const view = scan.parseScanView(fixture.view, summary, 0);
assert.equal(view.children.length, fixture.page_size);
assert.ok(view.next_cursor);
assert.equal(scan.parseNodeDetail(fixture.detail, summary, 1).path, "/sdcard/file-1.jpg");

const { parseLargestFiles } = await loadParser("largestFilesSummary.ts");
assert.equal(parseLargestFiles(fixture.largest, summary, fixture.largest_limit).files.length, fixture.largest_limit);
const { parseSearchResults } = await loadParser("searchResults.ts");
const search = parseSearchResults(fixture.search, summary, "file-", 0);
assert.equal(search.results.length, fixture.limits.MAX_SEARCH_RESULTS);
assert.equal(search.has_more, true);

const { parseFileTypes } = await loadParser("fileTypeSummary.ts");
const types = parseFileTypes(fixture.file_types, summary);
assert.equal(types.categories.find(category => category.kind === "images").files, fixture.file_count);

const { parseAppUsage } = await loadParser("appUsageSummary.ts");
assert.equal(parseAppUsage(fixture.app_usage, summary, 0, "package_id").total_packages, 0);

const { parseCleanup } = await loadParser("cleanupSummary.ts");
assert.equal(parseCleanup(fixture.cleanup, summary).matched_size, 0);

const { parseDuplicatePage } = await loadParser("duplicateResults.ts");
const duplicates = parseDuplicatePage(fixture.duplicates, summary, 0);
assert.equal(duplicates.checked, true);
assert.equal(duplicates.groups.length, 1);
assert.equal(duplicates.groups[0].files.length, 2);

const { parseExportProgress } = await import(moduleUrl(transpile("exportTransfer.ts")));
assert.equal(parseExportProgress(fixture.export_progress, "contract-export").bytesCopied, 3);
assert.equal(scan.parseScanProgress(fixture.scan_progress, "contract-scan").total_size, 12);
