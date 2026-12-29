import { useEffect, useId, useRef, useState } from "react";
import { getSearchResults } from "./scanIpc";
import { FILE_TYPE_LABELS } from "./fileTypeSummary";
import type { FileType } from "./fileTypeSummary";
import type { SearchFolder, SearchResponse } from "./searchResults";
import type { ScanNode, ScanResponse } from "./scanView";
import { formatBytes } from "./formatBytes";
import { usePagingFocus } from "./usePagingFocus";

const isSelectableFile = (node: ScanNode) => node.type === "file" && node.counted && !node.escaped_path;
// Keep in sync with MAX_SEARCH_QUERY_BYTES in scan_store.rs.
const MAX_SEARCH_QUERY_BYTES = 255;
const utf8 = new TextEncoder();

export function SearchFiles({ scope, folder, category, active = true, busy, onZoom, onNuke, onNukeSelected, onExport, onExportSelected, onArchiveSelected }: {
  scope: ScanResponse;
  folder: SearchFolder | null;
  category?: { kind: FileType; clear: () => void };
  active?: boolean;
  busy: boolean;
  onZoom: (folderId: number, resultId: number) => void;
  onNuke: (id: number, trigger: HTMLButtonElement) => void;
  /** Reviews every selected file in one delete dialog. */
  onNukeSelected?: (ids: number[], trigger: HTMLButtonElement) => void;
  onExport: (id: number, name: string, size: number) => void;
  /** Saves every selected file into one chosen folder. */
  onExportSelected?: (ids: number[]) => void;
  /** Reviews the selected files, then copies them here and frees them on the phone. */
  onArchiveSelected?: (ids: number[], trigger: HTMLButtonElement) => void;
}) {
  const { serial, generation, revision, root_path, read_only, total_size } = scope;
  const [input, setInput] = useState("");
  const lengthErrorId = useId();
  const [query, setQuery] = useState("");
  const tooLong = input.length > MAX_SEARCH_QUERY_BYTES || utf8.encode(input).length > MAX_SEARCH_QUERY_BYTES;
  const [selection, setSelection] = useState<{ scope: string; ids: Set<number> } | null>(null);
  const searchInput = useRef<HTMLInputElement>(null);
  const [entireScan, setEntireScan] = useState(false);
  const fileType = category?.kind ?? null;
  const activeFolder = entireScan ? null : folder;
  const pageScope = JSON.stringify([serial, generation, revision, activeFolder?.id, fileType]);
  const selectionScope = JSON.stringify([pageScope, query]);
  const selected = selection?.scope === selectionScope ? selection.ids : undefined;
  const selectedCount = selected?.size ?? 0;
  const [pagination, setPagination] = useState({ scope: pageScope, offsets: [0] });
  // A revision changes DFS order. Reset synchronously before issuing a request;
  // keep the submitted query, but never carry offsets into a changed snapshot.
  const offsets = pagination.scope === pageScope ? pagination.offsets : [0];
  const skip = offsets[offsets.length - 1];
  const [retry, setRetry] = useState(0);
  const pageKey = (offset: number, attempt: number) =>
    JSON.stringify([pageScope, root_path, read_only, total_size, query, offset, attempt]);
  const key = pageKey(skip, retry);
  const [state, setState] = useState<{ key: string; data?: SearchResponse; error?: string }>({ key: "" });
  const hasReply = state.key === key;
  useEffect(() => {
    if (!active || hasReply || (!query && !fileType)) return;
    let current = true;
    void getSearchResults({ serial, generation, revision, root_path, read_only, total_size }, query, skip, activeFolder, fileType).then(data => {
      if (current) setState({ key, data });
    }).catch(error => {
      if (current) setState({ key, error: String(error) });
    });
    return () => { current = false; };
  }, [serial, generation, revision, root_path, read_only, total_size, query, skip, activeFolder, fileType, key, active, hasReply]);
  // Hide the previous query/revision/page synchronously, before its effect cleans up.
  const data = hasReply ? state.data : undefined;
  const error = hasReply ? state.error : undefined;
  const { region, rememberFocus } = usePagingFocus(key, data ? "ready" : error ? "error" : "loading");
  const goToPage = (nextOffsets: number[], trigger: HTMLButtonElement) => {
    rememberFocus(pageKey(nextOffsets[nextOffsets.length - 1], retry), trigger);
    setPagination({ scope: pageScope, offsets: nextOffsets });
  };
  const submit = () => {
    if (!input || tooLong) return;
    if (input !== query) setSelection(null);
    setQuery(input);
    setPagination({ scope: pageScope, offsets: [0] });
  };
  const clearSearch = () => {
    setInput("");
    setQuery("");
    setPagination({ scope: pageScope, offsets: [0] });
    setSelection(null);
    setRetry(0);
    setState({ key: "" });
    searchInput.current?.focus();
  };
  const results = data?.results ?? [];
  const pageFileIds = category ? [] : results.filter(({ node }) => isSelectableFile(node)).map(({ node }) => node.id);
  const pageSelected = pageFileIds.every(id => selected?.has(id));
  const changeScope = () => {
    setSelection(null);
    setEntireScan(value => !value);
    setPagination({ scope: "", offsets: [0] });
  };
  const setFilesSelected = (fileIds: number[], checked: boolean) => {
    setSelection(current => {
      const ids = new Set(current?.scope === selectionScope ? current.ids : undefined);
      for (const id of fileIds) {
        if (checked) ids.add(id); else ids.delete(id);
      }
      return { scope: selectionScope, ids };
    });
  };
  const clearSelection = () => {
    setSelection(null);
    searchInput.current?.focus();
  };
  const range = results.length ? `${skip + 1}–${skip + results.length}` : "0";
  const status = category
    ? data ? `Showing ${range} files` : error ? "Files unavailable" : "Loading files…"
    : data ? `Showing ${range} matches for “${query}”` : error ? "Search unavailable"
      : activeFolder ? "Search names in this folder." : "Search names in the completed scan.";
  return <section ref={region} aria-label={category ? "Files by type" : "Search"} className="flex-1 min-h-0 overflow-y-auto px-6 pb-4">
    {category ? <div className="flex items-center gap-3 py-3">
      <h2 className="text-sm font-semibold text-zinc-200">{FILE_TYPE_LABELS[category.kind]}</h2>
      <button type="button" autoFocus disabled={busy} onClick={category.clear}
        className="text-xs text-accent-400 hover:underline">Clear filter</button>
    </div> : <form className="py-3" onSubmit={event => { event.preventDefault(); submit(); }}>
      <div className="flex items-center gap-2">
        <input id="search-input" ref={searchInput} value={input} disabled={busy}
          aria-label="Search file and folder names" aria-invalid={tooLong}
          aria-describedby={tooLong ? lengthErrorId : undefined}
          onChange={event => setInput(event.target.value)}
          placeholder={activeFolder ? "Search names in this folder" : "Search names in this scan"}
          className="min-w-0 flex-1 bg-zinc-900 border border-zinc-700 rounded px-3 py-1.5 text-sm text-zinc-200" />
        <button type="submit" id="search-submit" disabled={busy || !input || tooLong}
          className="px-3 py-1.5 rounded-lg text-xs font-medium bg-zinc-800 text-zinc-300 border border-zinc-700/50 disabled:text-zinc-600">Search</button>
        {(input || query) && <button type="button" disabled={busy} onClick={clearSearch}
          className="shrink-0 text-xs text-accent-400 hover:underline disabled:text-zinc-600">Clear search</button>}
      </div>
      <p id={lengthErrorId} role="status" className={tooLong ? "mt-2 text-xs text-red-400" : "sr-only"}>
        {tooLong ? `Search text is too long (maximum ${MAX_SEARCH_QUERY_BYTES} UTF-8 bytes).` : ""}
      </p>
    </form>}
    {folder && <div className="flex flex-wrap items-center gap-2 pb-3 text-xs text-zinc-400">
      <span className="min-w-0 break-all">{activeFolder ? "Folder: " + activeFolder.name : "Entire scan"}</span>
      <button type="button" disabled={busy} onClick={changeScope} className="shrink-0 text-accent-400 hover:underline">
        {activeFolder ? "Search entire scan" : "Search this folder"}
      </button>
    </div>}
    <div className="flex flex-wrap items-center justify-between gap-3 pb-3">
      <div className="flex flex-wrap items-center gap-x-3 gap-y-1 text-xs text-zinc-400">
        <p role="status" data-page-status tabIndex={-1} className="break-all">{status}</p>
        {!category && <span id="search-selection-count" role="status" className={selectedCount ? "text-accent-300" : "sr-only"}>
          {selectedCount === 1 ? "1 file selected" : selectedCount > 1 ? `${selectedCount.toLocaleString("en-US")} files selected` : ""}
        </span>}
        {pageFileIds.length > 0 && <button type="button" disabled={busy}
          onClick={() => setFilesSelected(pageFileIds, !pageSelected)}
          className="text-accent-400 hover:underline">{pageSelected ? "Deselect this page" : "Select this page"}</button>}
        {selectedCount > 0 && <button type="button" disabled={busy} onClick={clearSelection}
          className="text-accent-400 hover:underline">Clear selection</button>}
        {selectedCount > 0 && onExportSelected && !read_only && <button type="button" id="search-save-selected" disabled={busy}
          onClick={() => onExportSelected([...(selected ?? [])])}
          className="text-accent-400 hover:underline disabled:text-zinc-600">Save selected</button>}
        {selectedCount > 0 && onArchiveSelected && !read_only && <button type="button" id="search-archive-selected" disabled={busy}
          onClick={event => onArchiveSelected([...(selected ?? [])], event.currentTarget)}
          className="text-accent-400 hover:underline disabled:text-zinc-600">Archive selected</button>}
        {selectedCount > 0 && onNukeSelected && !read_only && <button type="button" id="search-delete-selected" disabled={busy}
          onClick={event => onNukeSelected([...(selected ?? [])], event.currentTarget)}
          className="text-red-400 hover:underline disabled:text-zinc-600">Delete selected</button>}
      </div>
      <div className="flex gap-2 shrink-0 text-xs">
        <button data-page-action="previous" disabled={busy || !data || skip === 0}
          onClick={event => goToPage(offsets.slice(0, -1), event.currentTarget)}
          className="text-zinc-300 hover:underline disabled:text-zinc-600">Previous</button>
        <button data-page-action="next" disabled={busy || !data?.has_more}
          onClick={event => goToPage([...offsets, skip + results.length], event.currentTarget)}
          className="text-zinc-300 hover:underline disabled:text-zinc-600">Next</button>
      </div>
    </div>
    {error && <div role="alert" className="text-xs text-red-400 py-2">{error} <button data-page-action="retry" disabled={busy}
      onClick={event => {
        rememberFocus(pageKey(skip, retry + 1), event.currentTarget);
        setRetry(retry + 1);
      }} className="underline">Retry</button></div>}
    {data && results.length === 0 && <p className="text-sm text-zinc-400 py-4">
      {category ? "No files of this type in the scan." : `No matching names in this ${activeFolder ? "folder" : "scan"}.`}
    </p>}
    <ol className="divide-y divide-zinc-800/80">
      {results.map(({ node, path }) => <li key={node.id} className="search-result-row flex items-center gap-3 py-3">
        {!category && <div className="w-4 shrink-0">
          {isSelectableFile(node) && <input type="checkbox" disabled={busy}
            aria-label={`Select ${node.name}`} checked={selected?.has(node.id) ?? false}
            onChange={event => setFilesSelected([node.id], event.currentTarget.checked)}
            className="block size-4 accent-accent-500 cursor-pointer" />}
        </div>}
        <div className="flex-1 min-w-0">
          <p className="text-sm text-zinc-200 whitespace-pre-wrap break-all">{node.name}</p>
          <p className="text-xs text-zinc-500 font-mono whitespace-pre-wrap break-all" dir="auto">{path}</p>
        </div>
        <span className="text-xs text-zinc-300 font-mono shrink-0">{node.counted ? formatBytes(node.size) : "—"}</span>
        <div className="flex flex-col gap-2 shrink-0 text-xs">
          <button data-search-result={category ? undefined : node.id} disabled={busy || node.parent_id === null}
            onClick={() => onZoom(node.type === "directory" ? node.id : node.parent_id!, node.id)}
            className="text-accent-400 hover:underline">Show folder</button>
          {node.type === "file" && !node.escaped_path && !read_only && <button aria-label={`Save ${node.name}`} disabled={busy}
            onClick={() => onExport(node.id, node.name, node.size)}
            className="text-accent-400 hover:underline disabled:text-zinc-600">Save</button>}
          <button aria-label={`Delete ${node.name}`} disabled={busy || !node.can_delete} onClick={event => onNuke(node.id, event.currentTarget)}
            className="text-red-400 hover:underline disabled:text-zinc-600">Delete</button>
        </div>
      </li>)}
    </ol>
  </section>;
}
