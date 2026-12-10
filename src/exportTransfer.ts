// Validation layer for single-file export IPC. Progress payloads from the
// backend channel and the final result string enter React state only through
// these parsers, mirroring the scanView.ts discipline: anything malformed is
// rejected, never thrown into a channel handler.

export interface ExportScope {
  generation: string;
  revision: number;
}

/** An archive adds "verifying" (the phone hashes its originals) and "deleting". */
export type ExportStage = "transferring" | "committing" | "verifying" | "deleting";

export interface ExportProgress {
  exportId: string;
  stage: ExportStage;
  bytesCopied: number;
  totalBytes: number;
  /** In a bulk export: the file (from 1) being saved, of how many. */
  item?: number;
  items?: number;
}

export interface ExportResult {
  name: string;
  path: string;
  size: number;
  sha256: string;
  caveat: string | null;
}

const STAGES: readonly ExportStage[] = ["transferring", "committing", "verifying", "deleting"];

function safeCount(value: unknown): number | null {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 0 ? value : null;
}

function plainObject(value: unknown): Record<string, unknown> | null {
  return typeof value === "object" && value !== null && !Array.isArray(value)
    ? value as Record<string, unknown>
    : null;
}

/** Returns the parsed progress, or null for any foreign or malformed payload. */
export function parseExportProgress(value: unknown, exportId: string): ExportProgress | null {
  const record = plainObject(value);
  if (!record || record.export_id !== exportId) return null;
  const stage = STAGES.find(candidate => candidate === record.stage);
  const bytesCopied = safeCount(record.bytes_copied);
  const totalBytes = safeCount(record.total_bytes);
  if (!stage || bytesCopied === null || totalBytes === null) return null;
  if (record.item === undefined && record.items === undefined) return { exportId, stage, bytesCopied, totalBytes };
  const item = safeCount(record.item);
  const items = safeCount(record.items);
  if (item === null || items === null || item < 1 || item > items) return null;
  return { exportId, stage, bytesCopied, totalBytes, item, items };
}

/** Parses the saved result; throws on any shape the backend must never send. */
export function parseExportResult(value: unknown): ExportResult {
  const record = plainObject(value);
  const name = typeof record?.name === "string" ? record.name : "";
  const path = typeof record?.path === "string" ? record.path : "";
  const size = safeCount(record?.size);
  const sha256 = typeof record?.sha256 === "string" ? record.sha256 : "";
  const caveatRaw = record?.caveat;
  const caveatMissing = caveatRaw === null || caveatRaw === undefined;
  const caveat = caveatMissing ? null : typeof caveatRaw === "string" && caveatRaw.length > 0 ? caveatRaw : null;
  if (record?.status !== "saved" || !name || !path || size === null || !/^[0-9a-f]{64}$/.test(sha256)
    || (!caveatMissing && caveat === null)) {
    throw new Error("Export returned an unexpected result");
  }
  return { name, path, size, sha256, caveat };
}

export interface BulkExportResult {
  folder: string;
  count: number;
  size: number;
  files: Omit<ExportResult, "caveat">[];
  caveat: string | null;
}

/** Parses a bulk save result; throws on any shape the backend must never send. */
export function parseBulkExportResult(value: unknown, count: number): BulkExportResult {
  const record = plainObject(value);
  const folder = typeof record?.folder === "string" ? record.folder : "";
  const size = safeCount(record?.size);
  const files = Array.isArray(record?.files) ? record.files.map(file => {
    const parsed = parseExportResult({ ...plainObject(file), status: "saved", caveat: null });
    return { name: parsed.name, path: parsed.path, size: parsed.size, sha256: parsed.sha256 };
  }) : [];
  const caveatRaw = record?.caveat;
  const caveatMissing = caveatRaw === null || caveatRaw === undefined;
  const caveat = !caveatMissing && typeof caveatRaw === "string" && caveatRaw.length > 0 ? caveatRaw : null;
  if (record?.status !== "saved" || !folder || size === null || record.count !== count || files.length !== count
    || files.reduce((sum, file) => sum + file.size, 0) !== size || (!caveatMissing && caveat === null)) {
    throw new Error("Export returned an unexpected result");
  }
  return { folder, count, size, files, caveat };
}

export interface UploadResult {
  /** The phone folder the files went into. */
  folder: string;
  count: number;
  size: number;
  /** Each file's name on the phone, which may carry a number like "photo (2).jpg". */
  files: { name: string; path: string; size: number }[];
  /** Picked or dropped folders as created on the phone, maybe numbered like "Trip (2)". */
  folders: { name: string; path: string }[];
  /** Every folder the upload created, nested ones included. */
  createdFolders: number;
  /** Links and special files inside picked folders, which were not copied. */
  skipped: number;
}

/** Parses an upload result; throws on any shape the backend must never send. */
export function parseUploadResult(value: unknown): UploadResult {
  const record = plainObject(value);
  const folder = typeof record?.folder === "string" ? record.folder : "";
  const size = safeCount(record?.size);
  const count = safeCount(record?.count);
  // Older results carry no folder fields; they uploaded files only.
  const createdFolders = record?.created_folders === undefined ? 0 : safeCount(record.created_folders);
  const skipped = record?.skipped === undefined ? 0 : safeCount(record.skipped);
  const named = (item: unknown, nested: boolean) => {
    const entry = plainObject(item);
    const name = typeof entry?.name === "string" ? entry.name : "";
    const path = typeof entry?.path === "string" ? entry.path : "";
    const inside = nested
      ? path.startsWith(`${folder}/`) && path.endsWith(`/${name}`) && !path.slice(folder.length).includes("/../")
      : path === `${folder}/${name}`;
    return name && !name.includes("/") && inside ? { entry, name, path } : null;
  };
  const files = Array.isArray(record?.files) ? record.files.flatMap(file => {
    const found = named(file, true);
    const fileSize = safeCount(found?.entry?.size);
    return found && fileSize !== null ? [{ name: found.name, path: found.path, size: fileSize }] : [];
  }) : [];
  const rawFolders = record?.folders === undefined ? [] : record.folders;
  const folders = Array.isArray(rawFolders) ? rawFolders.flatMap(item => {
    const found = named(item, false);
    return found ? [{ name: found.name, path: found.path }] : [];
  }) : [];
  if (record?.status !== "uploaded" || !folder || size === null || count === null
    || createdFolders === null || skipped === null || count + createdFolders < 1
    || files.length !== count || (Array.isArray(record.files) && record.files.length !== count)
    || !Array.isArray(rawFolders) || folders.length !== rawFolders.length || folders.length > createdFolders
    || files.reduce((sum, file) => sum + file.size, 0) !== size) {
    throw new Error("Upload returned an unexpected result");
  }
  return { folder, count, size, files, folders, createdFolders, skipped };
}

/** Names what an upload put on the phone: "Trip (2) with 12 files",
 *  "notes.txt", "2 folders and 3 files". */
export function uploadSummary(result: UploadResult): string {
  const plural = (count: number, word: string) => `${count.toLocaleString("en-US")} ${word}${count === 1 ? "" : "s"}`;
  const top = result.files.filter(file => file.path === `${result.folder}/${file.name}`);
  const parts: string[] = [];
  if (result.folders.length === 1) parts.push(result.folders[0].name);
  else if (result.folders.length > 1) parts.push(plural(result.folders.length, "folder"));
  if (top.length === 1) parts.push(top[0].name);
  else if (top.length > 1) parts.push(plural(top.length, "file"));
  const what = parts.join(" and ");
  if (result.folders.length === 0 || top.length > 0) return what;
  return result.count === 0 ? `${what}, with no files` : `${what} with ${plural(result.count, "file")}`;
}

export type ExportErrorKind = "cancelled" | "collision" | "stale-session" | "source-changed" | "failed";

/** Classifies backend error text so toasts and log lines can be specific. */
export function classifyExportError(message: string): ExportErrorKind {
  // A bulk save cancelled part-way reads "Saved K of N files, then stopped: Export cancelled".
  if (message === "Export cancelled" || message.endsWith(": Export cancelled")
    || message === "Upload cancelled" || message.endsWith(": Upload cancelled")) return "cancelled";
  if (message.startsWith("Destination already exists")) return "collision";
  if (message.startsWith("Source changed during export")) return "source-changed";
  // Every session-loss variant instructs a reconnect: daemon identity changed,
  // session changed/ended, connection lost (idle and mid-transfer), timeout.
  if (message.includes("econnect and retry")) return "stale-session";
  return "failed";
}
