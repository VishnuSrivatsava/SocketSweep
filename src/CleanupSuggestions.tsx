import { useEffect, useState } from "react";
import { getCleanup } from "./scanIpc";
import type { CleanupResponse } from "./cleanupSummary";
import type { ScanResponse } from "./scanView";
import { formatBytes } from "./formatBytes";

/** Lists common space users that are usually safe to clear. Nothing is
 * deleted from here directly: selections go to the reviewed delete. */
export function CleanupSuggestions({ scope, busy, onZoom, onNuke }: {
  scope: ScanResponse;
  busy: boolean;
  onZoom: (id: number) => void;
  onNuke: (ids: number[], trigger: HTMLButtonElement) => void;
}) {
  const { serial, generation, revision, root_path, read_only, total_size } = scope;
  const [retry, setRetry] = useState(0);
  const key = JSON.stringify([serial, generation, revision, root_path, read_only, total_size, retry]);
  const [state, setState] = useState<{ key: string; data?: CleanupResponse; error?: string }>({ key: "" });
  const [selection, setSelection] = useState<{ key: string; ids: Set<number> } | null>(null);
  useEffect(() => {
    let current = true;
    void getCleanup({ serial, generation, revision, root_path, read_only, total_size }).then(data => {
      if (current) setState({ key, data });
    }).catch(error => {
      if (current) setState({ key, error: String(error) });
    });
    return () => { current = false; };
  }, [serial, generation, revision, root_path, read_only, total_size, key]);
  // Hide the previous revision synchronously, before its effect cleans up.
  const data = state.key === key ? state.data : undefined;
  const error = state.key === key ? state.error : undefined;
  const selected = selection?.key === key ? selection.ids : undefined;
  const selectedCount = selected?.size ?? 0;
  const setSelected = (ids: number[], checked: boolean) => setSelection(current => {
    const next = new Set(current?.key === key ? current.ids : undefined);
    for (const id of ids) {
      if (checked) next.add(id); else next.delete(id);
    }
    return { key, ids: next };
  });
  const groups = data?.groups.filter(group => group.count > 0) ?? [];
  const status = data
    ? groups.length ? `${formatBytes(data.matched_size)} in ${groups.length === 1 ? "1 kind" : `${groups.length} kinds`} of usually clearable files`
      : "Nothing from the list below was found in this scan"
    : error ? "Suggestions unavailable" : "Looking for clearable files…";
  return <section aria-label="Safe to clear" className="flex-1 min-h-0 overflow-y-auto px-6 pb-4">
    <div className="flex flex-wrap items-center justify-between gap-3 py-3">
      <p role="status" className="text-xs text-zinc-400">{status}</p>
      {!read_only && <div className="flex flex-wrap items-center gap-3 text-xs">
        <span id="cleanup-selection-count" role="status" className={selectedCount ? "text-accent-300" : "sr-only"}>
          {selectedCount === 1 ? "1 item selected" : selectedCount > 1 ? `${selectedCount} items selected` : ""}
        </span>
        {selectedCount > 0 && <button type="button" disabled={busy} onClick={() => setSelection(null)}
          className="text-accent-400 hover:underline">Clear selection</button>}
        {selectedCount > 0 && <button type="button" id="cleanup-delete-selected" disabled={busy}
          onClick={event => onNuke([...(selected ?? [])], event.currentTarget)}
          className="text-red-400 hover:underline disabled:text-zinc-600">Delete selected</button>}
      </div>}
    </div>
    <p className="text-xs text-zinc-500 mb-3">
      {read_only ? "Root scans are read-only, so nothing can be deleted here. " : "Nothing is deleted until you review it. "}
      Matches use exact folder and file names from this scan; rescan to refresh device changes.
    </p>
    {error && <div role="alert" className="text-xs text-red-400 py-2">{error} <button onClick={() => setRetry(value => value + 1)} className="underline">Retry</button></div>}
    {data && groups.length === 0 && <p className="text-sm text-zinc-400 py-4">
      No WhatsApp sent media, Telegram downloads, gallery thumbnails, Android trash or old installers in Download.
    </p>}
    {groups.map(group => {
      const ids = group.items.filter(({ node }) => node.can_delete).map(({ node }) => node.id);
      const allSelected = ids.length > 0 && ids.every(id => selected?.has(id));
      return <section key={group.rule} aria-label={group.title} data-cleanup-rule={group.rule} className="mb-5">
        <div className="flex flex-wrap items-baseline gap-x-3 gap-y-1 border-b border-zinc-800/80 pb-2">
          <h2 className="text-sm font-semibold text-zinc-200">{group.title}</h2>
          <span className="text-xs font-mono text-zinc-300">{formatBytes(group.size)}</span>
          <span className="text-xs text-zinc-500">{group.count === 1 ? "1 item" : `${group.count.toLocaleString("en-US")} items`}</span>
          {!read_only && ids.length > 0 && <button type="button" disabled={busy} onClick={() => setSelected(ids, !allSelected)}
            className="text-xs text-accent-400 hover:underline">{allSelected ? "Deselect these" : "Select these"}</button>}
        </div>
        <p className="text-xs text-zinc-400 pt-2">{group.reason}</p>
        {group.count > group.items.length && <p className="text-xs text-zinc-500 pt-1">
          Showing the {group.items.length} largest of {group.count.toLocaleString("en-US")}.
        </p>}
        <ol className="divide-y divide-zinc-800/80">
          {group.items.map(({ node, path }) => <li key={node.id} className="cleanup-row flex items-center gap-3 py-2">
            {!read_only && <div className="w-4 shrink-0">
              {node.can_delete && <input type="checkbox" disabled={busy} aria-label={`Select ${node.name}`}
                checked={selected?.has(node.id) ?? false} onChange={event => setSelected([node.id], event.currentTarget.checked)}
                className="block size-4 accent-accent-500 cursor-pointer" />}
            </div>}
            <div className="flex-1 min-w-0">
              <p className="text-sm text-zinc-200 whitespace-pre-wrap break-all">{node.name}</p>
              <p className="text-xs text-zinc-500 font-mono whitespace-pre-wrap break-all" dir="auto">{path}</p>
            </div>
            <span className="text-xs text-zinc-300 font-mono shrink-0">{formatBytes(node.size)}</span>
            <div className="flex flex-col gap-1 shrink-0 text-xs">
              <button disabled={busy || node.parent_id === null}
                onClick={() => onZoom(node.type === "directory" ? node.id : node.parent_id!)}
                className="text-accent-400 hover:underline">Show folder</button>
              {!read_only && <button aria-label={`Delete ${node.name}`} disabled={busy || !node.can_delete}
                onClick={event => onNuke([node.id], event.currentTarget)}
                className="text-red-400 hover:underline disabled:text-zinc-600">Delete</button>}
            </div>
          </li>)}
        </ol>
      </section>;
    })}
  </section>;
}
