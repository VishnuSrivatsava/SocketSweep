import { useState, useCallback, useEffect, useRef } from "react";
import { invoke, Channel } from "@tauri-apps/api/core";
import { deleteScanNode, deleteScanNodes, getScanNode, exportScanFile, exportScanFiles, uploadScanFiles, type UploadSource, cancelExport, findDuplicates, archiveScanFiles, MAX_BULK_DELETE, MAX_BULK_EXPORT } from "./scanIpc";
import { parseDuplicateProgress } from "./duplicateResults";
import type { DuplicatePage, DuplicateProgress } from "./duplicateResults";
import { confirmDaemonShutdown, stopDaemon } from "./daemonIpc";
import { formatBytes } from "./formatBytes";
import { sameScan } from "./scanView";
import type { ScanResponse, NodeDetail, ScanScope } from "./scanView";
import { parseExportProgress, classifyExportError, uploadSummary } from "./exportTransfer";
import type { ExportStage } from "./exportTransfer";
import { useScanRequest } from "./useScanRequest";
import type { Toast } from "./ToastContainer";

export type PushToast = (message: string, type?: Toast["type"]) => void;

/** Connection details and the terminal state of this session. */
export interface DeviceWorkspaceSpec {
  id: number;
  disconnected?: boolean;
  serial: string;
  /** The model, or null if unknown. Display text only, never an identifier. */
  model: string | null;
  scanPath: string;
  rootMode: boolean;
  /** A finished scan taken over from a previous window; null starts a scan. */
  adopted: ScanResponse | null;
}

export type WorkspacePhase = "scanning" | "result" | "ending";

/** What the delete dialog shows: fresh details for every item, from one scan. */
export interface DeleteReview extends ScanScope {
  items: NodeDetail[];
  trigger: HTMLButtonElement;
  /** Save, check and only then delete each file, instead of deleting at once. */
  archive?: boolean;
}

/** What the tab strip shows for a workspace it does not render. */
export interface WorkspaceStatus {
  phase: WorkspacePhase;
  busy: boolean;
  /** A confirmation or transfer dialog is open; switching tabs would hide it. */
  locked: boolean;
}

/** One-line phase breakdown for the terminal log; null if the daemon predates #3. */
const scanPhaseLog = (r: ScanResponse): string | null => {
  if (r.traverse_ms === undefined) return null;
  const kb = r.bytes_sent !== undefined ? `, ${(r.bytes_sent / 1024).toFixed(0)} KB sent` : "";
  return `[SCAN] ${r.streamed ? "Stream timings (overlap): scan" : "Phases: traverse"} ${r.traverse_ms}ms · sort ${r.sort_ms}ms · serialize ${r.serialize_ms}ms · send ${r.send_ms}ms${kb}`;
};

const errorText = (err: unknown) => err instanceof Error ? err.message : String(err);

/**
 * One connected phone: its scans, results, deletion and export. Every request
 * names this workspace's serial, and nothing here reads another phone's state,
 * so a failure resets only this workspace.
 */
export function useDeviceWorkspace(
  spec: DeviceWorkspaceSpec,
  /** The tab's title, which can change as other phones connect. */
  label: string,
  active: boolean,
  pushToast: PushToast,
  addLog: (message: string) => void,
  onEnded: (spec: DeviceWorkspaceSpec, label: string, failure: string | null) => void,
) {
  const { serial, scanPath, rootMode, adopted } = spec;
  // Read when a message is shown, so a scan that started before another phone
  // of the same model connected still names the right tab.
  const labelRef = useRef(label);
  useEffect(() => { labelRef.current = label; }, [label]);
  const toast = useCallback<PushToast>((message, type) => pushToast(`${labelRef.current}: ${message}`, type), [pushToast]);
  const log = useCallback((message: string) => addLog(`[${serial}] ${message}`), [addLog, serial]);
  const [phase, setPhase] = useState<WorkspacePhase>(adopted ? "result" : "scanning");
  const [statusText, setStatusText] = useState(`Scanning ${scanPath} …`);
  const [scanData, setScanData] = useState<ScanResponse | null>(adopted);
  const snapshot = useRef<ScanResponse | null>(adopted);
  const [busy, setBusy] = useState(false);
  const [reviewing, setReviewing] = useState(false);
  // The first scan starts on mount, so the workspace begins with its guard held.
  const actionPending = useRef(adopted === null);
  const confirmationRequest = useRef(0);
  const reviewGuard = useRef<number | null>(null);
  const [confirmDelete, setConfirmDelete] = useState<DeleteReview | null>(null);
  const activeRef = useRef(active);
  const { scanProgress, cancelling, runScan, cancelScan } = useScanRequest(toast);

  // A hidden workspace must not open a dialog. Leaving the tab withdraws any
  // confirmation that is still being prepared.
  useEffect(() => {
    activeRef.current = active;
    if (!active) {
      confirmationRequest.current += 1;
      if (reviewGuard.current !== null) {
        reviewGuard.current = null;
        actionPending.current = false;
        setBusy(false);
        setReviewing(false);
      }
      setConfirmDelete(null);
    }
  }, [active]);

  /** Stops this phone's session and hands the tab back. The guard stays held. */
  const end = useCallback(async (failure: string | null) => {
    reviewGuard.current = null;
    setReviewing(false);
    actionPending.current = true;
    snapshot.current = null;
    confirmationRequest.current += 1;
    setConfirmDelete(null);
    setScanData(null);
    setPhase("ending");
    try { await stopDaemon(serial); } catch { /* keep the original failure */ }
    onEnded(spec, labelRef.current, failure);
  }, [serial, spec, onEnded]);

  const scan = useCallback(async (path: string, rescan: boolean) => {
    snapshot.current = null;
    confirmationRequest.current += 1;
    setConfirmDelete(null);
    setPhase("scanning");
    setStatusText(`${rescan ? "Re-scanning" : "Scanning"} ${path} …`);
    log(rescan ? `[SCAN] Re-scanning ${path}...` : `[SCAN] Requesting ${path}${rootMode ? " with read-only root access" : ""}...`);
    try {
      const parsed = await runScan(serial, path);
      snapshot.current = parsed;
      setScanData(parsed);
      setPhase("result");
      log(`[SCAN] Complete! ${rescan ? "" : `${parsed.total_files} files, `}${parsed.scan_time_ms}ms.`);
      const phases = scanPhaseLog(parsed);
      if (phases) log(phases);
      actionPending.current = false;
    } catch (err: unknown) {
      const message = errorText(err);
      const cancelled = message === "Scan cancelled";
      toast(message.split("\n", 1)[0], cancelled ? "info" : "error");
      log(`${cancelled ? "[SCAN]" : "[ERROR]"} ${message}`);
      // A failed generation is not an authoritative deletion root. End the
      // session rather than offering actions backed by an invalid scan.
      await end(cancelled ? null : message);
    }
  }, [serial, rootMode, runScan, toast, log, end]);

  // StrictMode replays mount effects; the ref keeps this to one scan. An
  // adopted scan is already finished.
  const started = useRef(adopted !== null);
  useEffect(() => {
    if (started.current) return;
    started.current = true;
    void scan(scanPath, false);
  }, [scan, scanPath]);

  // ── Rescan ──────────────────────────────────────────────────────────────
  const handleRescan = useCallback(() => {
    const current = snapshot.current;
    // A pending confirmation review is read-only; rescan may supersede it.
    if (!current || (actionPending.current && reviewGuard.current === null)) return;
    reviewGuard.current = null;
    setReviewing(false);
    setBusy(false);
    actionPending.current = true;
    void scan(current.root_path, true);
  }, [scan]);

  // ── Disconnect ──────────────────────────────────────────────────────────
  const handleDisconnect = useCallback(async () => {
    if (actionPending.current) return;
    actionPending.current = true;
    setBusy(true);
    snapshot.current = null;
    confirmationRequest.current += 1;
    setConfirmDelete(null);
    log("[SOCKET] Disconnecting daemon...");
    try {
      await confirmDaemonShutdown(serial);
      toast("Daemon shutdown acknowledged", "info");
      log("[SOCKET] Daemon acknowledged shutdown. App disconnected.");
    } catch (err) {
      toast("App disconnected; daemon shutdown could not be confirmed", "info");
      log(`[SOCKET] App disconnected; daemon shutdown could not be confirmed: ${errorText(err)}`);
    }
    onEnded(spec, labelRef.current, null);
  }, [serial, spec, toast, log, onEnded]);

  // Resolve confirmation details separately; destructive IPC accepts only IDs.
  // Several IDs come from a selection, such as checked search results.
  const review = useCallback(async (nodeIds: number | number[], trigger: HTMLButtonElement, archive: boolean) => {
    const scope = snapshot.current;
    const ids = Array.isArray(nodeIds) ? nodeIds : [nodeIds];
    if (!scope || scope.read_only || actionPending.current || ids.length === 0) return;
    const limit = archive ? Math.min(MAX_BULK_DELETE, MAX_BULK_EXPORT) : MAX_BULK_DELETE;
    if (ids.length > limit) {
      toast(`Select at most ${limit.toLocaleString("en-US")} ${archive ? "files to archive" : "items to delete"} at once.`, "info");
      return;
    }
    const request = ++confirmationRequest.current;
    reviewGuard.current = request;
    actionPending.current = true;
    setBusy(true);
    setReviewing(true);
    try {
      const items = await Promise.all(ids.map(id => getScanNode(scope, id)));
      if (request === confirmationRequest.current && activeRef.current && reviewGuard.current === request
        && sameScan(snapshot.current, scope) && items.every(item => item.node.can_delete)
        && (!archive || items.every(item => item.node.type === "file"))) {
        const { serial, generation, revision } = scope;
        setConfirmDelete({ serial, generation, revision, items, trigger, ...(archive ? { archive } : {}) });
      }
    } catch (err) {
      if (request === confirmationRequest.current && sameScan(snapshot.current, scope)) toast(String(err), "error");
    } finally {
      if (reviewGuard.current === request) {
        reviewGuard.current = null;
        actionPending.current = false;
        setBusy(false);
        setReviewing(false);
      }
    }
  }, [toast]);
  const handleNuke = useCallback((nodeIds: number | number[], trigger: HTMLButtonElement) => review(nodeIds, trigger, false), [review]);
  /** Reviews files to copy to this computer and then free on the phone. */
  const handleArchive = useCallback((nodeIds: number[], trigger: HTMLButtonElement) => review(nodeIds, trigger, true), [review]);

  const executeDelete = useCallback(async () => {
    const target = confirmDelete;
    confirmationRequest.current += 1;
    setConfirmDelete(null);
    if (!target || target.archive || actionPending.current || !sameScan(snapshot.current, target)) return;
    actionPending.current = true;
    setBusy(true);
    const [first] = target.items;
    const many = target.items.length > 1;
    log(many ? `[DELETE] Requesting deletion of ${target.items.length} items...` : `[DELETE] Requesting deletion of ${first.path}...`);
    let ended = false;
    try {
      const result = many
        ? await deleteScanNodes(target, target.items.map(item => item.node.id))
        : await deleteScanNode(target, first.node.id);
      if (!sameScan(snapshot.current, target)) return;
      snapshot.current = result.summary;
      setScanData(result.summary);
      toast(many ? `Deleted ${target.items.length} items (${formatBytes(result.removed.size)})` : `Successfully deleted ${first.node.name}`, "success");
      log(`[DELETE] Success: ${result.message}`);
      log(`[DELETE] Scan updated (removed ${result.removed.files} files, ${result.removed.dirs} dirs, ${formatBytes(result.removed.size)})`);
    } catch (err: unknown) {
      if (!sameScan(snapshot.current, target)) return;
      const message = errorText(err);
      const failure = `Delete failed: ${message}. Reconnect and rescan before continuing.`;
      toast(failure, "error");
      log(`[ERROR] Delete failed: ${message}`);
      // The daemon may have partially deleted a directory before reporting an
      // error. Discard its snapshot; never offer a blind retry with stale IDs.
      ended = true;
      await end(failure);
    } finally {
      if (!ended) actionPending.current = false;
      setBusy(false);
    }
  }, [confirmDelete, toast, log, end]);

  const cancelDelete = useCallback(() => {
    confirmationRequest.current += 1;
    setConfirmDelete(null);
  }, []);

  // ── Export ──────────────────────────────────────────────────────────────
  // The backend owns the save picker, staging and commit; the frontend only
  // forwards IDs, renders progress, and never sees a device or destination
  // path it could forge. Export failures never invalidate the scan snapshot:
  // the transfer is read-only, unlike deletion.
  const [exportState, setExportState] = useState<{
    exportId: string; name: string; size: number; stage: ExportStage; bytesCopied: number; totalBytes: number;
    count: number; item?: number; archive?: boolean; upload?: boolean;
  } | null>(null);
  const [exportCancelling, setExportCancelling] = useState(false);
  const exportActive = useRef<string | null>(null);

  /** Runs one save (a file or a selection) behind the progress dialog. */
  const runExport = useCallback(async (
    label: { name: string; size: number; count: number; upload?: boolean },
    save: (scope: ScanScope, exportId: string, onProgress: Channel<unknown>) => Promise<{ toast: string; log: string; caveat: string | null }>,
  ) => {
    const scope = snapshot.current;
    if (!scope || actionPending.current) return;
    // Export eligibility follows the shell-readable shared-storage policy, so
    // read-only root sessions cannot export regardless of what they scanned.
    const tag = label.upload ? "UPLOAD" : "EXPORT";
    if (scope.read_only) {
      toast(`${label.upload ? "Upload" : "Export"} is available in normal-mode scans only.`, "info");
      return;
    }
    actionPending.current = true;
    setBusy(true);
    const exportId = crypto.randomUUID();
    exportActive.current = exportId;
    setExportCancelling(false);
    setExportState({ exportId, ...label, stage: "transferring", bytesCopied: 0, totalBytes: label.size });
    log(label.upload ? `[UPLOAD] Choosing files for ${label.name}...`
      : `[EXPORT] Requesting ${label.name}${label.count > 1 ? "" : ` (${formatBytes(label.size)})`}...`);
    const onProgress = new Channel<unknown>();
    onProgress.onmessage = (progress) => {
      const parsed = parseExportProgress(progress, exportId);
      if (exportActive.current === exportId && parsed) {
        setExportState(prev => prev && prev.exportId === exportId
          ? { ...prev, stage: parsed.stage, bytesCopied: parsed.bytesCopied, totalBytes: parsed.totalBytes, item: parsed.item, count: parsed.items ?? prev.count }
          : prev);
      }
      // Release backpressure for this channel even if the payload was ignored.
      void invoke("acknowledge_export_progress", { exportId }).catch(() => {});
    };
    try {
      const result = await save(scope, exportId, onProgress);
      if (exportActive.current !== exportId) return;
      toast(result.toast, "success");
      log(result.log);
      if (result.caveat) toast(result.caveat, "info");
    } catch (err: unknown) {
      if (exportActive.current !== exportId) return;
      const message = errorText(err);
      const cancelled = classifyExportError(message) === "cancelled";
      toast(message, cancelled ? "info" : "error");
      const verb = label.upload ? "Upload" : "Export";
      log(message === `${verb} cancelled` ? `[${tag}] Cancelled.` : `[${cancelled ? tag : "ERROR"}] ${verb} ${cancelled ? "stopped" : "failed"}: ${message}`);
    } finally {
      if (exportActive.current === exportId) {
        exportActive.current = null;
        setExportState(null);
        setExportCancelling(false);
      }
      actionPending.current = false;
      setBusy(false);
    }
  }, [toast, log]);

  const handleExport = useCallback((nodeId: number, name: string, size: number) => runExport(
    { name, size, count: 1 },
    async (scope, exportId, onProgress) => {
      const result = await exportScanFile(scope, nodeId, exportId, onProgress);
      return {
        toast: `Saved ${result.name} (${formatBytes(result.size)})`,
        log: `[EXPORT] Saved ${result.path} — ${formatBytes(result.size)} · sha256 ${result.sha256.slice(0, 16)}…`,
        caveat: result.caveat,
      };
    },
  ), [runExport]);

  /** Uploads files picked on the computer into scanned folder `nodeId`. The
   * scan is not changed: the new files show up after a rescan. */
  const handleUpload = useCallback((nodeId: number, name: string, source: UploadSource = "files") => runExport(
    { name, size: 0, count: 0, upload: true },
    async (scope, uploadId, onProgress) => {
      const result = await uploadScanFiles(scope, nodeId, uploadId, onProgress, source);
      for (const folder of result.folders) log(`[UPLOAD] Created ${folder.path}`);
      for (const file of result.files) log(`[UPLOAD] Saved ${file.path} — ${formatBytes(file.size)}`);
      const what = uploadSummary(result);
      const one = result.count + result.folders.length === 1;
      return {
        toast: `Uploaded ${what} (${formatBytes(result.size)}) to ${name}. Rescan to see ${one ? "it" : "them"} here.`,
        log: `[UPLOAD] Uploaded ${result.count} file${result.count === 1 ? "" : "s"}`
          + (result.createdFolders > 0 ? ` in ${result.createdFolders} new folder${result.createdFolders === 1 ? "" : "s"}` : "")
          + ` to ${result.folder}`,
        caveat: result.skipped > 0
          ? `${result.skipped.toLocaleString("en-US")} link${result.skipped === 1 ? "" : "s"} or special file${result.skipped === 1 ? "" : "s"} inside the folder ${result.skipped === 1 ? "was" : "were"} not copied.`
          : null,
      };
    },
  ), [runExport, log]);

  /** A drop that cannot become an upload says why. */
  const handleDropMiss = useCallback((reason: string) => toast(reason, "info"), [toast]);

  /** Saves every selected file into one folder chosen in the native picker. */
  const handleExportMany = useCallback((nodeIds: number[]) => {
    if (nodeIds.length > MAX_BULK_EXPORT) {
      toast(`Select at most ${MAX_BULK_EXPORT.toLocaleString("en-US")} files to save at once.`, "info");
      return;
    }
    if (nodeIds.length === 0) return;
    const count = nodeIds.length;
    return runExport(
      { name: `${count.toLocaleString("en-US")} files`, size: 0, count },
      async (scope, exportId, onProgress) => {
        const result = await exportScanFiles(scope, nodeIds, exportId, onProgress);
        for (const file of result.files) {
          log(`[EXPORT] Saved ${file.path} — ${formatBytes(file.size)} · sha256 ${file.sha256.slice(0, 16)}…`);
        }
        return {
          toast: `Saved ${result.count.toLocaleString("en-US")} files (${formatBytes(result.size)})`,
          log: `[EXPORT] Saved ${result.count} files to ${result.folder}`,
          caveat: result.caveat,
        };
      },
    );
  }, [runExport, toast, log]);

  // ── Archive ─────────────────────────────────────────────────────────────
  // Copies reviewed files into a chosen folder, then deletes from the phone
  // only those whose copy reads back and matches the phone's own hash. The
  // backend decides what is deleted; this only shows progress and the report.
  const executeArchive = useCallback(async () => {
    const target = confirmDelete;
    confirmationRequest.current += 1;
    setConfirmDelete(null);
    if (!target?.archive || actionPending.current || !sameScan(snapshot.current, target)) return;
    actionPending.current = true;
    setBusy(true);
    const archiveId = crypto.randomUUID();
    exportActive.current = archiveId;
    setExportCancelling(false);
    const count = target.items.length;
    const size = target.items.reduce((sum, item) => sum + item.node.size, 0);
    const name = `${count.toLocaleString("en-US")} ${count === 1 ? "file" : "files"}`;
    setExportState({ exportId: archiveId, name, size, count, archive: true, stage: "transferring", bytesCopied: 0, totalBytes: size });
    log(`[ARCHIVE] Archiving ${name} (${formatBytes(size)})...`);
    const onProgress = new Channel<unknown>();
    onProgress.onmessage = progress => {
      const parsed = parseExportProgress(progress, archiveId);
      if (exportActive.current === archiveId && parsed) {
        setExportState(prev => prev && prev.exportId === archiveId
          ? { ...prev, stage: parsed.stage, bytesCopied: parsed.bytesCopied, totalBytes: parsed.totalBytes, item: parsed.item }
          : prev);
      }
      void invoke("acknowledge_export_progress", { exportId: archiveId }).catch(() => {});
    };
    let ended = false;
    try {
      const result = await archiveScanFiles(target, target.items.map(item => item.node.id), archiveId, onProgress);
      if (exportActive.current !== archiveId || !sameScan(snapshot.current, target)) return;
      for (const file of result.archived) {
        log(`[ARCHIVE] Saved ${file.path} — ${formatBytes(file.size)} · sha256 ${file.sha256.slice(0, 16)}… matches the phone; deleted ${file.source}`);
      }
      for (const file of result.kept) {
        log(`[ARCHIVE] Kept ${file.source} on the phone: ${file.reason}${file.copy ? ` (a copy is at ${file.copy})` : ""}`);
      }
      for (const file of result.unknown) {
        log(`[ARCHIVE] Unconfirmed ${file.source}: ${file.reason} (a verified copy is at ${file.copy}). Rescan before relying on the phone copy.`);
      }
      if (result.summary) {
        snapshot.current = result.summary;
        setScanData(result.summary);
      }
      const archived = result.archived.length;
      const kept = result.kept.length;
      const unknown = result.unknown.length;
      const parts: string[] = [];
      if (kept) parts.push(`${kept.toLocaleString("en-US")} kept on the phone`);
      if (unknown) parts.push(`${unknown.toLocaleString("en-US")} unconfirmed (rescan the phone)`);
      const message = archived === 0 && unknown === 0
        ? `Nothing archived; ${kept.toLocaleString("en-US")} ${kept === 1 ? "file stays" : "files stay"} on the phone`
        : archived === 0
          ? `Nothing confirmed archived; ${parts.join(" · ")}`
          : `Archived ${archived.toLocaleString("en-US")} of ${count.toLocaleString("en-US")} files to ${result.folder}, freeing ${formatBytes(result.removed.size)}`
            + (parts.length ? ` · ${parts.join(" · ")}` : "");
      toast(result.stopped && !result.cancelled ? `${message}. Stopped: ${result.stopped}` : message,
        unknown > 0 || (result.stopped && !result.cancelled) ? "error" : kept === 0 ? "success" : "info");
      log(`[ARCHIVE] ${message}${result.stopped ? `. Stopped: ${result.stopped}` : ""}`);
      if (result.caveat) toast(result.caveat, "info");
      if (result.scanLost) {
        ended = true;
        await end(`Archive stopped while deleting: ${result.stopped ?? "unknown error"}. Reconnect and rescan before continuing.`);
      }
    } catch (err: unknown) {
      if (exportActive.current !== archiveId || !sameScan(snapshot.current, target)) return;
      const message = errorText(err);
      const cancelled = message === "Archive cancelled";
      toast(
        cancelled ? message : `${message}. Reconnect and rescan before continuing.`,
        cancelled ? "info" : "error",
      );
      log(
        cancelled
          ? "[ARCHIVE] Cancelled; nothing was deleted."
          : `[ERROR] Archive failed; the outcome could not be confirmed: ${message}. Reconnect and rescan before continuing.`,
      );
      if (!cancelled) {
        ended = true;
        await end(`Archive failed: ${message}. Reconnect and rescan before continuing.`);
      }
    } finally {
      if (exportActive.current === archiveId) {
        exportActive.current = null;
        setExportState(null);
        setExportCancelling(false);
      }
      if (!ended) actionPending.current = false;
      setBusy(false);
    }
  }, [confirmDelete, toast, log, end]);

  const handleCancelExport = useCallback(async () => {
    const exportId = exportActive.current;
    if (!exportId) return;
    setExportCancelling(true);
    try {
      await cancelExport(exportId);
    } catch (err) {
      toast(String(err), "error");
      setExportCancelling(false);
    }
  }, [toast]);

  // ── Duplicate check ─────────────────────────────────────────────────────
  // Read-only on the phone, but it holds the workspace busy, so no delete or
  // rescan changes the scan while its files are being compared.
  const [duplicateCheck, setDuplicateCheck] = useState<(DuplicateProgress & { cancelling: boolean }) | null>(null);
  const duplicateActive = useRef<string | null>(null);

  /** Runs a check; resolves to its first page, or null if it did not finish. */
  const handleFindDuplicates = useCallback(async (): Promise<DuplicatePage | null> => {
    const scope = snapshot.current;
    if (!scope || actionPending.current) return null;
    if (scope.read_only) {
      toast("Duplicate checks are available in normal-mode scans only.", "info");
      return null;
    }
    actionPending.current = true;
    setBusy(true);
    const jobId = crypto.randomUUID();
    duplicateActive.current = jobId;
    setDuplicateCheck({ jobId, stage: "sampling", filesDone: 0, filesTotal: 0, bytesDone: 0, bytesTotal: 0, cancelling: false });
    log("[DUPLICATES] Comparing files with matching sizes on the phone...");
    const onProgress = new Channel<unknown>();
    onProgress.onmessage = progress => {
      const parsed = parseDuplicateProgress(progress, jobId);
      if (duplicateActive.current === jobId && parsed) {
        setDuplicateCheck(previous => previous?.jobId === jobId ? { ...parsed, cancelling: previous.cancelling } : previous);
      }
      // Same backpressure registry as exports: release it even if ignored.
      void invoke("acknowledge_export_progress", { exportId: jobId }).catch(() => {});
    };
    try {
      const page = await findDuplicates(scope, jobId, onProgress);
      if (duplicateActive.current !== jobId) return null;
      const found = page.group_count === 0
        ? "No duplicate files found"
        : `Found ${page.group_count.toLocaleString("en-US")} sets of duplicates · ${formatBytes(page.reclaimable)} can be freed`;
      toast(found, page.group_count === 0 ? "info" : "success");
      log(`[DUPLICATES] ${found}${page.changed ? ` (${page.changed} changed since the scan, skipped)` : ""}`);
      return page;
    } catch (err: unknown) {
      if (duplicateActive.current !== jobId) return null;
      const message = errorText(err);
      const cancelled = message === "Duplicate check cancelled";
      toast(message, cancelled ? "info" : "error");
      log(cancelled ? "[DUPLICATES] Cancelled." : `[ERROR] Duplicate check failed: ${message}`);
      return null;
    } finally {
      if (duplicateActive.current === jobId) {
        duplicateActive.current = null;
        setDuplicateCheck(null);
      }
      actionPending.current = false;
      setBusy(false);
    }
  }, [toast, log]);

  const handleCancelDuplicates = useCallback(async () => {
    const jobId = duplicateActive.current;
    if (!jobId) return;
    setDuplicateCheck(previous => previous?.jobId === jobId ? { ...previous, cancelling: true } : previous);
    try {
      await cancelExport(jobId);
    } catch (err) {
      toast(String(err), "error");
    }
  }, [toast]);

  const status: WorkspaceStatus = { phase, busy, locked: confirmDelete !== null || exportState !== null || duplicateCheck !== null };

  return {
    phase, statusText, scanData, busy, reviewing, status, scanProgress, cancelScan, cancelling,
    confirmDelete, handleRescan, handleDisconnect, handleNuke, handleArchive, executeDelete, cancelDelete,
    exportState, exportCancelling, handleExport, handleExportMany, handleUpload, handleDropMiss, handleCancelExport,
    duplicateCheck, handleFindDuplicates, handleCancelDuplicates, executeArchive,
  };
}
