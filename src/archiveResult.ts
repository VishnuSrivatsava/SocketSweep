import { parseExportResult } from "./exportTransfer";
import { isCount, isRecord, parseScanSummary } from "./scanView";
import type { ScanResponse, ScanScope } from "./scanView";

export interface ArchivedFile {
  name: string;
  /** The verified copy on this computer. */
  path: string;
  /** Where the file was on the phone; it has been deleted there. */
  source: string;
  size: number;
  sha256: string;
}

export interface KeptFile {
  source: string;
  size: number;
  reason: string;
  /** The copy saved on this computer, if one was. */
  copy: string | null;
}

export interface UnknownFile {
  source: string;
  size: number;
  reason: string;
  /** The verified copy saved on this computer. */
  copy: string;
}

export interface ArchiveResult {
  folder: string;
  count: number;
  archived: ArchivedFile[];
  kept: KeptFile[];
  /** Files whose DELETE was sent without a confirmed reply. */
  unknown: UnknownFile[];
  removed: { files: number; dirs: number; size: number };
  /** The scan after the deletions; null when nothing was deleted or the scan was lost. */
  summary: ScanResponse | null;
  stopped: string | null;
  cancelled: boolean;
  /** A delete failed on the phone and the scan was discarded. */
  scanLost: boolean;
  caveat: string | null;
}

const text = (value: unknown) => typeof value === "string" && value.length > 0 ? value : null;

/**
 * Parses an archive report. Every requested file must be accounted for exactly
 * once, archived, kept, or unknown, and a returned scan must be this one,
 * advanced by one revision per confirmed deleted file.
 */
export function parseArchiveResult(raw: string, scope: ScanScope, count: number): ArchiveResult {
  const data: unknown = JSON.parse(raw);
  const invalid = () => new Error("Archive returned an unexpected result");
  if (!isRecord(data) || data.status !== "archived" || !text(data.folder) || data.count !== count
    || !Array.isArray(data.archived) || !Array.isArray(data.kept) || !Array.isArray(data.unknown) || !isRecord(data.removed)
    || !isCount(data.removed.files) || !isCount(data.removed.dirs) || !isCount(data.removed.size)
    || typeof data.cancelled !== "boolean" || typeof data.scan_lost !== "boolean"
    || (data.stopped !== null && !text(data.stopped)) || (data.caveat !== null && data.caveat !== undefined && !text(data.caveat))) {
    throw invalid();
  }
  const archived = data.archived.map(entry => {
    if (!isRecord(entry) || !text(entry.source)) throw invalid();
    const file = parseExportResult({ ...entry, status: "saved", caveat: null });
    return { name: file.name, path: file.path, source: entry.source as string, size: file.size, sha256: file.sha256 };
  });
  const kept = data.kept.map(entry => {
    if (!isRecord(entry) || !text(entry.source) || !isCount(entry.size) || !text(entry.reason)
      || (entry.copy !== null && !text(entry.copy))) throw invalid();
    return { source: entry.source as string, size: entry.size, reason: entry.reason as string, copy: (entry.copy as string | null) };
  });
  const unknown = data.unknown.map(entry => {
    if (!isRecord(entry) || !text(entry.source) || !isCount(entry.size) || !text(entry.reason)
      || !text(entry.copy)) throw invalid();
    return { source: entry.source as string, size: entry.size, reason: entry.reason as string, copy: entry.copy as string };
  });
  const sources = new Set([...archived, ...kept, ...unknown].map(file => file.source));
  if (archived.length + kept.length + unknown.length !== count || sources.size !== count
    || (unknown.length > 0 && !data.scan_lost)
    || data.removed.files !== archived.length || data.removed.size !== archived.reduce((sum, file) => sum + file.size, 0)) {
    throw invalid();
  }
  let summary: ScanResponse | null = null;
  if (data.summary !== null) {
    summary = parseScanSummary(data.summary);
    if (data.scan_lost || archived.length === 0 || summary.serial !== scope.serial || summary.generation !== scope.generation
      || summary.revision !== scope.revision + archived.length) throw invalid();
  } else if (archived.length > 0 && !data.scan_lost) {
    throw invalid();
  }
  return {
    folder: data.folder as string, count, archived, kept, unknown, removed: { files: data.removed.files, dirs: data.removed.dirs, size: data.removed.size },
    summary, stopped: (data.stopped as string | null), cancelled: data.cancelled, scanLost: data.scan_lost,
    caveat: text(data.caveat),
  };
}
