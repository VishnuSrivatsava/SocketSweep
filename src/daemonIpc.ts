import { invoke } from "@tauri-apps/api/core";
import { isRecord, parseScanSummary } from "./scanView";
import type { ScanResponse } from "./scanView";

export const checkAdb = () => invoke<string>("check_adb");

export const startDaemon = (serial: string, rootMode: boolean) =>
  invoke<string>("init_daemon", { serial, rootMode });

export const stopDaemon = (serial: string) => invoke<string>("stop_daemon", { serial });

export async function confirmDaemonShutdown(serial: string) {
  const raw = await stopDaemon(serial);
  let response: unknown;
  try {
    response = JSON.parse(raw);
  } catch {
    throw new Error("Daemon did not acknowledge shutdown");
  }
  if (!isRecord(response) || response.status !== "ok" || response.message !== "shutting down") {
    throw new Error("Daemon did not acknowledge shutdown");
  }
}

/** A phone that Rust still has connected when this window loads. */
export interface AdoptedSession {
  serial: string;
  readOnly: boolean;
  /** The folder to scan again when no finished scan is left. */
  scanRoot: string;
  /** The finished scan, when one is still current. */
  scan: ScanResponse | null;
}

/**
 * Takes over the sessions a previous window left, such as after a reload.
 * Rust cancels that window's scans and exports first. A malformed entry is
 * rejected as a whole; a malformed scan only costs that phone a rescan.
 */
export const adoptSessions = async () => parseAdoptedSessions(await invoke<unknown>("adopt_sessions"));

export function parseAdoptedSessions(raw: unknown): AdoptedSession[] {
  const invalid = () => new Error("Invalid session list");
  if (!Array.isArray(raw)) throw invalid();
  const seen = new Set<string>();
  return raw.map((entry: unknown) => {
    if (!isRecord(entry) || typeof entry.serial !== "string" || !entry.serial || seen.has(entry.serial)
      || typeof entry.read_only !== "boolean"
      || (entry.scan_root !== null && (typeof entry.scan_root !== "string" || !entry.scan_root.startsWith("/")))
      || (entry.scan !== null && typeof entry.scan !== "string")) throw invalid();
    seen.add(entry.serial);
    let scan: ScanResponse | null = null;
    try {
      if (entry.scan !== null) scan = parseScanSummary(JSON.parse(entry.scan));
    } catch { /* rescan instead */ }
    if (scan && scan.serial !== entry.serial) scan = null;
    return { serial: entry.serial, readOnly: entry.read_only, scan,
      scanRoot: scan?.root_path ?? entry.scan_root ?? "/sdcard" };
  });
}
