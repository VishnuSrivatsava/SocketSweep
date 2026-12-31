import type { SearchFolder } from "./searchResults";
import type { UploadSource } from "./scanIpc";
import { useUploadDrop } from "./uploadDrop";
import { AGE_FILTERS, FILE_SORTS, isFiltered, loadFileViewOptions, parseFileViewOptions, saveFileViewOptions } from "./fileViewOptions";
import type { FileViewOptions } from "./fileViewOptions";
import { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { StorageMap } from "./StorageMap";
import { formatBytes } from "./formatBytes";
import type { ScanResponse } from "./scanView";
import { useScanView } from "./useScanView";
import { FileTreeNode, QueryError } from "./FileTree";
import { LargestFiles } from "./LargestFiles";
import { SearchFiles } from "./SearchFiles";
import { FileTypes } from "./FileTypes";
import { AppUsage } from "./AppUsage";
import { ScanHistory } from "./ScanHistory";
import { DuplicateFiles } from "./DuplicateFiles";
import { CleanupSuggestions } from "./CleanupSuggestions";
import type { DuplicatePage, DuplicateProgress } from "./duplicateResults";

// ── Stat Card ───────────────────────────────────────────────────────────────

function StatCard({ label, value, accent = false }: { label: string; value: string; accent?: boolean }) {
  return (
    <div className="glass-card rounded-lg px-3 py-2 flex flex-col gap-0.5">
      <span className="text-[10px] font-medium text-zinc-500 uppercase tracking-wider">{label}</span>
      <span className={`text-lg font-bold font-mono tracking-tight ${accent ? "text-accent-400" : "text-zinc-100"}`}>
        {value}
      </span>
    </div>
  );
}

export function ResultScreen({
  data,
  onRescan,
  onDisconnect,
  onNuke,
  onExport,
  onExportMany,
  onUpload,
  onDropMiss,
  onArchive,
  duplicateCheck = null,
  onFindDuplicates,
  onCancelDuplicates,
  busy: working,
  reviewing = false,
  disconnected = false,
  deviceSerial,
  deviceLabel,
}: {
  data: ScanResponse;
  onRescan: () => void;
  onDisconnect: () => void;
  onNuke: (nodeIds: number | number[], trigger: HTMLButtonElement) => void;
  onExport: (nodeId: number, name: string, size: number) => void;
  onExportMany?: (nodeIds: number[]) => void;
  onUpload?: (nodeId: number, name: string, source: UploadSource) => void;
  onDropMiss?: (reason: string) => void;
  onArchive?: (nodeIds: number[], trigger: HTMLButtonElement) => void;
  duplicateCheck?: (DuplicateProgress & { cancelling: boolean }) | null;
  onFindDuplicates?: () => Promise<DuplicatePage | null>;
  onCancelDuplicates?: () => void;
  busy: boolean;
  /** True while confirmation details load; Rescan may still cancel it. */
  reviewing?: boolean;
  disconnected?: boolean;
  deviceSerial: string;
  deviceLabel: string;
}) {
  const busy = working || disconnected;
  const mapPanelId = useId();
  const [zoomId, setZoomId] = useState(data.root.id);
  const [expanded, setExpanded] = useState(() => new Set([data.root.id]));
  const [mode, setMode] = useState<"map" | "largest" | "types" | "search" | "apps" | "duplicates" | "cleanup">("map");
  const [searchFolder, setSearchFolder] = useState<SearchFolder | null>(null);
  // Once opened, the duplicate list stays mounted (hidden), so a trip to a
  // copy's folder keeps the page and the copies chosen to keep.
  const [duplicatesOpened, setDuplicatesOpened] = useState(false);
  const [searchVisit, setSearchVisit] = useState(0);
  const [searchReturn, setSearchReturn] = useState<number | null>(null);
  const searchPanel = useRef<HTMLDivElement>(null);
  // Files and folders dragged in from the computer upload into the folder
  // row they are dropped on (#292), while the storage map is showing.
  const treePanel = useRef<HTMLElement>(null);
  useUploadDrop(treePanel, !busy && !!onUpload,
    (id, name) => onUpload?.(id, name, "drop"),
    reason => onDropMiss?.(reason));
  const searchBackButton = useRef<HTMLButtonElement>(null);
  const [mapVisible, setMapVisible] = useState(true);
  const mapPanel = useRef<HTMLDivElement>(null);
  const [fileView, setFileView] = useState<FileViewOptions>(loadFileViewOptions);
  useEffect(() => saveFileViewOptions(fileView), [fileView]);
  const sortId = useId();
  const ageId = useId();
  const view = useScanView(data, zoomId, mode === "map", fileView);
  const page = view.page;
  const onZoom = (id: number) => {
    setExpanded(previous => new Set(previous).add(id));
    setZoomId(id);
    setMode("map");
  };
  const zoomFromSearch = (folderId: number, resultId: number) => {
    setSearchReturn(resultId);
    onZoom(folderId);
  };
  const startSearch = (folder: SearchFolder | null) => {
    setSearchReturn(null);
    setSearchFolder(folder);
    setSearchVisit(visit => visit + 1);
    setMode("search");
  };
  const selectView = (next: Exclude<typeof mode, "search">) => {
    if (next !== "map" || mode !== "map") setSearchReturn(null);
    setMode(next);
  };
  useLayoutEffect(() => {
    if (searchReturn === null) return;
    if (mode === "map") searchBackButton.current?.focus();
    if (mode === "search") {
      const panel = searchPanel.current;
      const result = panel?.querySelector<HTMLButtonElement>(`[data-search-result="${searchReturn}"]:enabled`);
      (result ?? panel?.querySelector<HTMLInputElement>("#search-input"))?.focus();
      setSearchReturn(null);
    }
  }, [mode, searchReturn]);
  const toggle = (id: number) => setExpanded(previous => {
    const next = new Set(previous);
    if (next.has(id)) next.delete(id); else next.add(id);
    return next;
  });
  useEffect(() => {
    if (view.error === "Scan node is no longer available") onZoom(data.root.id);
  }, [view.error, data.root.id]);

  const breadcrumbs = page?.breadcrumbs ?? [];
  const unreadable = data.unreadable_directories;
  const unreadableCount = unreadable ? unreadable.paths.length + unreadable.omitted : 0;

  return (
    <div className="flex flex-col h-full min-h-0 animate-fade-in-up">
      {/* Top bar */}
      <header className="flex items-center justify-between gap-3 px-4 py-2 border-b border-zinc-800/80 shrink-0">
        <div className="flex items-center gap-3">
          <div className={`w-2 h-2 rounded-full ${disconnected ? "bg-red-500" : "bg-emerald-500 animate-pulse"}`} />
          <h1 className="text-base font-semibold text-zinc-200 tracking-tight">SocketSweep</h1>
          <div className="flex items-center text-xs text-zinc-500 font-mono">
            {breadcrumbs.map((crumb, idx) => (
              <span key={crumb.id} className="inline-flex items-center">
                <button 
                  disabled={busy} onClick={() => onZoom(crumb.id)}
                  className={`hover:text-zinc-300 transition-colors ${idx === breadcrumbs.length - 1 ? 'text-zinc-300 font-semibold' : ''}`}
                >
                  {crumb.name}
                </button>
                {idx < breadcrumbs.length - 1 && (
                  <span className="mx-2 opacity-50">&gt;</span>
                )}
              </span>
            ))}
          </div>
        </div>
        <div className="flex items-center gap-2">
          {zoomId !== data.root.id && (
            <button
              disabled={busy} onClick={() => onZoom(data.root.id)}
              className="px-3 py-1.5 rounded-lg text-xs font-medium bg-zinc-800 text-zinc-300 hover:bg-zinc-700"
            >
              ← Back to Root
            </button>
          )}
          <button
            id="btn-rescan"
            disabled={disconnected || (working && !reviewing)} onClick={onRescan}
            className="px-3 py-1.5 rounded-lg text-xs font-medium bg-zinc-800 text-zinc-300
              enabled:hover:bg-zinc-700 enabled:hover:text-zinc-100 border border-zinc-700/50
              disabled:opacity-50 disabled:cursor-not-allowed"
          >
            ↻ Rescan
          </button>
          <button
            id="btn-disconnect"
            disabled={working} onClick={onDisconnect}
            className={`px-3 py-1.5 rounded-lg text-xs font-medium bg-zinc-800 border border-zinc-700/50
              disabled:opacity-50 disabled:cursor-not-allowed
              ${disconnected
                ? "text-zinc-100 enabled:hover:bg-zinc-700"
                : "text-zinc-400 enabled:hover:bg-red-950/50 enabled:hover:text-red-400"}`}
          >
            {disconnected ? "Close results" : "Disconnect"}
          </button>
        </div>
      </header>

      {disconnected && (
        <p role="alert" data-connection-lost className="shrink-0 bg-red-950/60 px-4 py-2 text-xs text-red-200">
          Connection lost. These are the last scan results. Close results, then reconnect the phone from Setup.
        </p>
      )}

      {/* One row on wide windows, so the tab strip does not cost the file list a line. */}
      <div className="flex flex-wrap items-baseline gap-x-4 gap-y-1 px-4 pt-2 text-xs text-zinc-500">
        <p id="connected-device" className="break-all">Device: {deviceLabel} · <span className="font-mono">{deviceSerial}</span></p>
        <ScanHistory scope={data} />
      </div>
      {data.read_only && (
        <div className="px-4 pt-2 text-xs text-accent-300">
          Root access · Read-only · Deletion disabled
        </div>
      )}

      {/* Stats row */}
      <div className="grid grid-cols-2 sm:grid-cols-4 gap-2 px-4 py-2 shrink-0">
        <StatCard label="Total Size" value={formatBytes(data.total_size)} accent />
        <StatCard label="Files" value={data.total_files.toLocaleString("en-US")} />
        <StatCard label="Directories" value={data.total_dirs.toLocaleString("en-US")} />
        <StatCard label="Scan Time" value={`${data.scan_time_ms}ms`} />
      </div>

      <div className="flex items-start gap-2 px-4 pb-2 shrink-0">
        <div className="flex flex-1 gap-2 min-w-0 overflow-x-auto [&>button]:shrink-0 [&>button]:whitespace-nowrap" role="group" aria-label="Scan view">
          <button aria-pressed={mode === "map"} disabled={busy} onClick={() => selectView("map")}
            className={`px-3 py-2 rounded-lg text-xs ${mode === "map" ? "bg-zinc-700 text-white" : "bg-zinc-900 text-zinc-400"}`}>Storage map</button>
          <button aria-pressed={mode === "largest"} disabled={busy} onClick={() => selectView("largest")}
            className={`px-3 py-2 rounded-lg text-xs ${mode === "largest" ? "bg-zinc-700 text-white" : "bg-zinc-900 text-zinc-400"}`}>Largest files</button>
          <button aria-pressed={mode === "types"} disabled={busy} onClick={() => selectView("types")}
            className={`px-3 py-2 rounded-lg text-xs ${mode === "types" ? "bg-zinc-700 text-white" : "bg-zinc-900 text-zinc-400"}`}>File types</button>
          <button aria-pressed={mode === "search"} disabled={busy} onClick={() => {
            if (searchReturn !== null) setMode("search");
            else if (mode !== "search" || searchFolder) startSearch(null);
          }}
            className={`px-3 py-2 rounded-lg text-xs ${mode === "search" ? "bg-zinc-700 text-white" : "bg-zinc-900 text-zinc-400"}`}>Search</button>
          <button aria-pressed={mode === "apps"} disabled={busy} onClick={() => selectView("apps")}
            className={`px-3 py-2 rounded-lg text-xs ${mode === "apps" ? "bg-zinc-700 text-white" : "bg-zinc-900 text-zinc-400"}`}>Package folders</button>
          <button aria-pressed={mode === "cleanup"} disabled={busy} onClick={() => selectView("cleanup")}
            className={`px-3 py-2 rounded-lg text-xs ${mode === "cleanup" ? "bg-zinc-700 text-white" : "bg-zinc-900 text-zinc-400"}`}>Safe to clear</button>
          {onFindDuplicates && <button aria-pressed={mode === "duplicates"} disabled={busy} onClick={() => { setDuplicatesOpened(true); selectView("duplicates"); }}
            className={`px-3 py-2 rounded-lg text-xs ${mode === "duplicates" ? "bg-zinc-700 text-white" : "bg-zinc-900 text-zinc-400"}`}>Duplicates</button>}
        </div>
        {mode === "map" && searchReturn !== null && (
          <button type="button" ref={searchBackButton} disabled={busy} onClick={() => setMode("search")}
            className="shrink-0 whitespace-nowrap rounded-lg px-3 py-2 text-xs bg-zinc-800 text-accent-300 hover:bg-zinc-700">
            Back to search results
          </button>
        )}
        {mode === "map" && (
          <button
            type="button"
            aria-controls={mapPanelId}
            aria-expanded={mapVisible}
            onClick={event => {
              if (mapVisible && mapPanel.current?.contains(document.activeElement)) {
                event.currentTarget.focus({ preventScroll: true });
              }
              setMapVisible(visible => !visible);
            }}
            className="shrink-0 whitespace-nowrap rounded-lg px-3 py-2 text-xs bg-zinc-900 text-zinc-300
              hover:bg-zinc-800 focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-accent-400"
          >
            {mapVisible ? "Hide map" : "Show map"}
          </button>
        )}
      </div>
      {(mode === "search" || searchReturn !== null) && (
        <div ref={searchPanel} hidden={mode !== "search"}
          className={mode === "search" ? "flex flex-col flex-1 min-h-0" : "hidden"}>
          <SearchFiles key={searchVisit} scope={data} folder={searchFolder} active={mode === "search"}
            busy={busy} onZoom={zoomFromSearch} onNuke={onNuke} onNukeSelected={onNuke} onExport={onExport} onExportSelected={onExportMany} onArchiveSelected={onArchive} />
        </div>
      )}
      {duplicatesOpened && onFindDuplicates && <div hidden={mode !== "duplicates"}
        className={mode === "duplicates" ? "flex flex-col flex-1 min-h-0" : "hidden"}>
        <DuplicateFiles scope={data} busy={busy} check={duplicateCheck}
          onFind={onFindDuplicates} onCancel={() => onCancelDuplicates?.()} onZoom={onZoom} onNuke={onNuke} />
      </div>}
      {mode === "cleanup" ? <CleanupSuggestions scope={data} busy={busy} onZoom={onZoom} onNuke={onNuke} /> : mode === "apps" ? <AppUsage key={data.revision} scope={data} busy={busy} /> : mode === "types" ? <FileTypes scope={data} busy={busy} onZoom={onZoom} onNuke={onNuke} onExport={onExport} /> : mode === "largest" ? <LargestFiles scope={data} busy={busy} onZoom={onZoom} onNuke={onNuke} onExport={onExport} /> : mode === "map" && <div className={`flex-1 min-h-0 grid gap-3 px-4 pb-3 ${mapVisible
        ? "grid-rows-[7rem_minmax(0,1fr)] md:grid-rows-1 md:grid-cols-[minmax(0,1fr)_minmax(0,2fr)]"
        : "grid-cols-1 grid-rows-1"}`}>
      <div id={mapPanelId} ref={mapPanel} hidden={!mapVisible} className="min-h-0 min-w-0">
        {mapVisible && <StorageMap page={page} busy={busy} onZoom={onZoom} />}
      </div>

      {/* File tree */}
      <section ref={treePanel} aria-label="Files and folders" className="glass-card rounded-xl overflow-y-auto px-2 pb-3 min-h-0 min-w-0">
        <div className="flex items-center gap-2 px-3 py-2 mb-1">
          <span className="text-xs font-semibold text-zinc-500 uppercase tracking-wider flex-1">Files and folders</span>
          <label htmlFor={sortId} className="sr-only">Sort files by</label>
          <select id={sortId} value={fileView.sort} disabled={busy}
            onChange={event => setFileView(current => parseFileViewOptions({ ...current, sort: event.target.value }))}
            className="bg-zinc-900 border border-zinc-700 rounded px-1.5 py-0.5 text-xs text-zinc-300">
            {FILE_SORTS.map(option => <option key={option.value} value={option.value}>Sort: {option.label}</option>)}
          </select>
          <label htmlFor={ageId} className="sr-only">Show files by age</label>
          <select id={ageId} value={fileView.olderThanDays ?? ""} disabled={busy}
            onChange={event => setFileView(current => parseFileViewOptions({
              ...current, olderThanDays: event.target.value === "" ? null : Number(event.target.value),
            }))}
            className={`bg-zinc-900 border rounded px-1.5 py-0.5 text-xs ${isFiltered(fileView) ? "border-accent-500/60 text-accent-300" : "border-zinc-700 text-zinc-300"}`}>
            {AGE_FILTERS.map(option => <option key={option.label} value={option.days ?? ""}>{option.label}</option>)}
          </select>
          {page?.node.type === "directory" && page.node.id !== data.root.id && (
            <button
              disabled={busy}
              onClick={() => startSearch({ id: page.node.id, name: page.node.name, path: page.path })}
              className="text-xs text-accent-400 hover:underline"
            >Search this folder</button>
          )}
          <span className="text-xs text-zinc-500">
            {[data.errors > 0 ? `${data.errors} access errors` : "", data.skipped > 0 ? `${data.skipped} excluded or duplicate entries` : ""].filter(Boolean).join(" · ")}
          </span>
        </div>
        {unreadable && unreadableCount > 0 && (
          <details className="px-3 pb-2 text-xs text-zinc-400">
            <summary className="cursor-pointer text-amber-300">
              {unreadableCount === 1 ? "1 folder could not be read" : `${unreadableCount.toLocaleString("en-US")} folders could not be read`}
            </summary>
            <ul aria-label="Unreadable folder paths" className="mt-1 max-h-32 overflow-y-auto font-mono">
              {unreadable.paths.map(path => (
                <li key={path} className="py-0.5 whitespace-pre-wrap break-all"><bdi>{path}</bdi></li>
              ))}
            </ul>
            {unreadable.omitted > 0 && <p className="mt-1">Plus {unreadable.omitted.toLocaleString("en-US")} more</p>}
          </details>
        )}
        {!page && !view.error && <p role="status" className="px-3 py-2 text-xs text-zinc-500">Loading storage map…</p>}
        {view.error && <div data-directory-query={zoomId} data-directory-request={view.request}><QueryError error={view.error} retry={view.retry} /></div>}
        {page && <FileTreeNode node={page.node} scope={data} parentSize={page.node.size} depth={0}
          onNuke={onNuke} onExport={onExport} onUpload={onUpload} onZoom={onZoom} expanded={expanded} toggle={toggle} busy={busy} rootView={view} options={fileView} />}

      </section>
      </div>}
    </div>
  );
}

