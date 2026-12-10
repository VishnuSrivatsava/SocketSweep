import { invoke, Channel } from "@tauri-apps/api/core";
import { DEFAULT_FILE_VIEW, viewOptionsArgument } from "./fileViewOptions";
import type { FileViewOptions } from "./fileViewOptions";
import { parseDeleteResult, parseNodeDetail, parseScanView } from "./scanView";
import type { PageCursor, ScanScope } from "./scanView";
import { parseBulkExportResult, parseExportResult, parseUploadResult } from "./exportTransfer";
import { parseLargestFiles } from "./largestFilesSummary";
import { parseSearchResults } from "./searchResults";
import type { SearchFolder } from "./searchResults";
import { parseFileTypes } from "./fileTypeSummary";
import type { FileType } from "./fileTypeSummary";
import { parseAppUsage } from "./appUsageSummary";
import type { AppUsageSort } from "./appUsageSummary";
import { parseScanComparison } from "./scanComparison";
import { parseDuplicatePage } from "./duplicateResults";
import { parseArchiveResult } from "./archiveResult";
import { parseCleanup } from "./cleanupSummary";

export async function getLargestFiles(scope: Parameters<typeof parseLargestFiles>[1], limit: number) {
  const raw = await invoke<string>("get_largest_files", { serial: scope.serial, generation: scope.generation, revision: scope.revision, limit });
  return parseLargestFiles(raw, scope, limit);
}

export async function getCleanup(scope: Parameters<typeof parseCleanup>[1]) {
  const raw = await invoke<string>("get_cleanup", { serial: scope.serial, generation: scope.generation, revision: scope.revision });
  return parseCleanup(raw, scope);
}

export async function getSearchResults(
  scope: Parameters<typeof parseSearchResults>[1], query: string, skip: number,
  folder: SearchFolder | null, fileType: FileType | null,
) {
  const raw = await invoke<string>("get_search_results", {
    serial: scope.serial, generation: scope.generation, revision: scope.revision, query, skip, folderId: folder?.id ?? null, fileType,
  });
  return parseSearchResults(raw, scope, query, skip, folder, fileType);
}

export async function getFileTypes(scope: Parameters<typeof parseFileTypes>[1]) {
  const raw = await invoke<string>("get_file_types", { serial: scope.serial, generation: scope.generation, revision: scope.revision });
  return parseFileTypes(raw, scope);
}

export async function getScanComparison(scope: Parameters<typeof parseScanComparison>[1]) {
  const raw = await invoke<string>("get_scan_comparison", { serial: scope.serial, generation: scope.generation, revision: scope.revision });
  return parseScanComparison(raw, scope);
}

export async function getScanView(scope: ScanScope, nodeId: number, cursor: PageCursor | null,
  options: FileViewOptions = DEFAULT_FILE_VIEW) {
  const raw = await invoke<string>("get_scan_view", {
    serial: scope.serial, generation: scope.generation, revision: scope.revision, nodeId, cursor,
    options: viewOptionsArgument(options),
  });
  return parseScanView(raw, scope, nodeId);
}

export async function getScanNode(scope: Parameters<typeof parseNodeDetail>[1], nodeId: number) {
  const raw = await invoke<string>("get_scan_node", { serial: scope.serial, generation: scope.generation, revision: scope.revision, nodeId });
  return parseNodeDetail(raw, scope, nodeId);
}

export async function deleteScanNode(scope: ScanScope, nodeId: number) {
  const raw = await invoke<string>("delete_item", { serial: scope.serial, generation: scope.generation, revision: scope.revision, nodeId });
  const result = parseDeleteResult(JSON.parse(raw));
  if (result.summary.serial !== scope.serial || result.summary.generation !== scope.generation
    || result.summary.revision !== scope.revision + 1) {
    throw new Error("Deletion returned an unexpected scan snapshot");
  }
  return result;
}


/** The most items one bulk delete accepts; matches the Rust command. */
export const MAX_BULK_DELETE = 1000;

/** Deletes reviewed items in order; the first failure stops the run. */
export async function deleteScanNodes(scope: ScanScope, nodeIds: number[]) {
  const raw = await invoke<string>("delete_items", { serial: scope.serial, generation: scope.generation, revision: scope.revision, nodeIds });
  const result = parseDeleteResult(JSON.parse(raw));
  if (result.summary.serial !== scope.serial || result.summary.generation !== scope.generation
    || result.summary.revision !== scope.revision + nodeIds.length) {
    throw new Error("Deletion returned an unexpected scan snapshot");
  }
  return result;
}

export async function getAppUsage(scope: Parameters<typeof parseAppUsage>[1], skip: number, sort: AppUsageSort) {
  const raw = await invoke<string>("get_app_usage", { serial: scope.serial, generation: scope.generation, revision: scope.revision, skip, sort });
  return parseAppUsage(raw, scope, skip, sort);
}

export async function exportScanFile(
  scope: ScanScope, nodeId: number, exportId: string, onProgress: Channel<unknown>,
) {
  const raw = await invoke<string>("export_file", {
    serial: scope.serial, generation: scope.generation, revision: scope.revision, nodeId, exportId, onProgress,
  });
  return parseExportResult(JSON.parse(raw));
}

/** The most files one bulk save accepts; matches the Rust command. */
export const MAX_BULK_EXPORT = 1000;

/** Saves the selected files into one folder the backend asks the user for. */
export async function exportScanFiles(
  scope: ScanScope, nodeIds: number[], exportId: string, onProgress: Channel<unknown>,
) {
  const raw = await invoke<string>("export_files", {
    serial: scope.serial, generation: scope.generation, revision: scope.revision, nodeIds, exportId, onProgress,
  });
  return parseBulkExportResult(JSON.parse(raw), nodeIds.length);
}

/** Where an upload's files come from: the picker for files or for folders,
 *  or what was just dropped onto the window. The backend owns the paths. */
export type UploadSource = "files" | "folder" | "drop";

/** Uploads into scanned folder `nodeId` the files the backend asks the user
 *  for, or the files and folders just dropped onto it. */
export async function uploadScanFiles(
  scope: ScanScope, nodeId: number, uploadId: string, onProgress: Channel<unknown>, source: UploadSource = "files",
) {
  const args = { serial: scope.serial, generation: scope.generation, revision: scope.revision, nodeId, uploadId, onProgress };
  const raw = source === "drop"
    ? await invoke<string>("upload_dropped", args)
    : await invoke<string>("upload_files", { ...args, folders: source === "folder" });
  return parseUploadResult(JSON.parse(raw));
}

/** Saves files to a chosen folder, checks each copy, then deletes the matching ones. */
export async function archiveScanFiles(
  scope: ScanScope, nodeIds: number[], archiveId: string, onProgress: Channel<unknown>,
) {
  const raw = await invoke<string>("archive_files", {
    serial: scope.serial, generation: scope.generation, revision: scope.revision, nodeIds, archiveId, onProgress,
  });
  return parseArchiveResult(raw, scope, nodeIds.length);
}

export async function cancelExport(exportId: string) {
  await invoke("cancel_export", { exportId });
}

/** One page of the scan's last duplicate check; `checked` is false before one. */
export async function getDuplicates(scope: Parameters<typeof parseDuplicatePage>[1], skip: number) {
  const raw = await invoke<string>("get_duplicates", { serial: scope.serial, generation: scope.generation, revision: scope.revision, skip });
  return parseDuplicatePage(raw, scope, skip);
}

/** Runs a duplicate check on the phone and returns the first page of groups. */
export async function findDuplicates(
  scope: Parameters<typeof parseDuplicatePage>[1], jobId: string, onProgress: Channel<unknown>,
) {
  const raw = await invoke<string>("find_duplicates", {
    serial: scope.serial, generation: scope.generation, revision: scope.revision, jobId, onProgress,
  });
  return parseDuplicatePage(raw, scope, 0);
}
