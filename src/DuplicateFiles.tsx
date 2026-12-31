import { useEffect, useState } from "react";
import { getDuplicates } from "./scanIpc";
import { extraCopies, groupKey, keptCopy } from "./duplicateResults";
import type { DuplicatePage, DuplicateProgress } from "./duplicateResults";
import { formatModified } from "./fileViewOptions";
import type { ScanResponse } from "./scanView";
import { formatBytes } from "./formatBytes";
import { usePagingFocus } from "./usePagingFocus";

const count = (value: number) => value.toLocaleString("en-US");
const percent = (done: number, total: number) => total === 0 ? 0 : Math.floor((done / total) * 100);

function CheckProgress({ check, onCancel }: { check: DuplicateProgress & { cancelling: boolean }; onCancel: () => void }) {
  const sampling = check.stage === "sampling";
  const share = percent(check.bytesDone, check.bytesTotal);
  return <div role="status" aria-live="polite" className="glass-card rounded-xl p-4 flex flex-col gap-3 max-w-xl">
    <p className="text-sm text-zinc-200">
      {sampling ? "Step 1 of 2 · Comparing the start and end of same-size files" : "Step 2 of 2 · Reading whole files whose samples match"}
    </p>
    <div className="h-1.5 rounded-full bg-zinc-800 overflow-hidden">
      <div className="h-full bg-accent-500 transition-[width]" style={{ width: `${share}%` }} />
    </div>
    <p className="text-xs text-zinc-400">
      {check.filesTotal === 0 ? "Finding files with matching sizes…"
        : `${count(check.filesDone)} of ${count(check.filesTotal)} files · ${formatBytes(check.bytesDone)} of ${formatBytes(check.bytesTotal)} read on the phone`}
    </p>
    <div>
      <button type="button" id="duplicates-cancel" disabled={check.cancelling} onClick={onCancel}
        className="px-3 py-1.5 rounded-lg text-xs font-medium bg-zinc-800 text-zinc-300 border border-zinc-700/50 disabled:text-zinc-600">
        {check.cancelling ? "Cancelling…" : "Cancel"}
      </button>
    </div>
  </div>;
}

/**
 * Groups of identical files from the scan's last duplicate check. The phone
 * compares contents in place; this view only lists matches, lets the user
 * pick the copy to keep, and hands the rest to the reviewed bulk delete.
 */
export function DuplicateFiles({ scope, busy, check, onFind, onCancel, onZoom, onNuke }: {
  scope: ScanResponse;
  busy: boolean;
  check: (DuplicateProgress & { cancelling: boolean }) | null;
  onFind: () => Promise<DuplicatePage | null>;
  onCancel: () => void;
  onZoom: (folderId: number) => void;
  onNuke: (ids: number[], trigger: HTMLButtonElement) => void;
}) {
  const { serial, generation, revision, root_path, read_only, total_size } = scope;
  const [offsets, setOffsets] = useState([0]);
  const skip = offsets[offsets.length - 1];
  const [retry, setRetry] = useState(0);
  const pageKey = (offset: number, attempt: number) =>
    JSON.stringify([serial, generation, revision, root_path, read_only, total_size, offset, attempt]);
  const key = pageKey(skip, retry);
  const [state, setState] = useState<{ key: string; data?: DuplicatePage; error?: string }>({ key: "" });
  const hasReply = state.key === key;
  useEffect(() => {
    if (hasReply || read_only) return;
    let current = true;
    void getDuplicates({ serial, generation, revision, root_path, read_only, total_size }, skip).then(data => {
      if (!current) return;
      // Deletions can empty the last page; step back rather than show nothing.
      if (data.groups.length === 0 && skip > 0) setOffsets(previous => previous.length > 1 ? previous.slice(0, -1) : [0]);
      else setState({ key, data });
    }).catch(error => {
      if (current) setState({ key, error: String(error) });
    });
    return () => { current = false; };
  }, [serial, generation, revision, root_path, read_only, total_size, skip, key, hasReply]);
  const data = hasReply ? state.data : undefined;
  const error = hasReply ? state.error : undefined;
  const { region, rememberFocus } = usePagingFocus(key, data ? "ready" : error ? "error" : "loading");
  const [chosen, setChosen] = useState<ReadonlySet<string>>(new Set());
  const [kept, setKept] = useState<ReadonlyMap<string, number>>(new Map());

  const find = async () => {
    const page = await onFind();
    if (!page) return;
    setChosen(new Set());
    setKept(new Map());
    setOffsets([0]);
    setState({ key: pageKey(0, retry), data: page });
  };
  const goToPage = (next: number[], trigger: HTMLButtonElement) => {
    rememberFocus(pageKey(next[next.length - 1], retry), trigger);
    setOffsets(next);
  };

  if (read_only) {
    return <section aria-label="Duplicate files" className="flex-1 min-h-0 overflow-y-auto px-6 py-4">
      <p className="text-sm text-zinc-400">Duplicate checks are available in normal-mode scans only.</p>
    </section>;
  }
  const groups = data?.groups ?? [];
  const selectableKeys = groups.filter(group => keptCopy(group, kept) !== null).map(groupKey);
  const toDelete = data ? extraCopies(groups, chosen, kept) : [];
  const toFree = groups.filter(group => chosen.has(groupKey(group)) && keptCopy(group, kept) !== null)
    .reduce((total, group) => total + group.size * (group.files.length - 1), 0);
  const allChosen = selectableKeys.length > 0 && selectableKeys.every(k => chosen.has(k));
  const choose = (keys: string[], on: boolean) => setChosen(previous => {
    const next = new Set(previous);
    for (const k of keys) if (on) next.add(k); else next.delete(k);
    return next;
  });

  return <section ref={region} aria-label="Duplicate files" className="flex-1 min-h-0 overflow-y-auto px-6 pb-4">
    <div className="flex flex-wrap items-center gap-3 py-3">
      <h2 className="text-sm font-semibold text-zinc-200">Duplicate files</h2>
      {data?.checked && !check && <button type="button" id="duplicates-check-again" disabled={busy} onClick={() => void find()}
        className="text-xs text-accent-400 hover:underline disabled:text-zinc-600">Check again</button>}
    </div>
    {check && <CheckProgress check={check} onCancel={onCancel} />}
    {!check && error && <div role="alert" className="text-xs text-red-400 py-2">{error} <button data-page-action="retry" disabled={busy}
      onClick={event => {
        rememberFocus(pageKey(skip, retry + 1), event.currentTarget);
        setRetry(retry + 1);
      }} className="underline">Retry</button></div>}
    {!check && !data && !error && <p role="status" className="text-xs text-zinc-500">Loading…</p>}
    {!check && data && !data.checked && <div className="glass-card rounded-xl p-4 flex flex-col gap-3 max-w-xl">
      <p className="text-sm text-zinc-300">Find files with identical contents, such as photos saved twice or media downloaded again.</p>
      <p className="text-xs text-zinc-500">
        The phone compares files that have the same size, reading them where they are: nothing is copied to this computer.
        Large files can take a while; you can cancel at any time.
      </p>
      <div>
        <button type="button" id="duplicates-find" disabled={busy} onClick={() => void find()}
          className="px-3 py-1.5 rounded-lg text-xs font-medium bg-accent-600 text-white hover:bg-accent-500 disabled:bg-zinc-800 disabled:text-zinc-600">
          Find duplicates
        </button>
      </div>
    </div>}
    {!check && data?.checked && <>
      <div className="flex flex-wrap items-center justify-between gap-3 pb-3">
        <div className="flex flex-wrap items-center gap-x-3 gap-y-1 text-xs text-zinc-400">
          <p role="status" data-page-status tabIndex={-1}>
            {data.group_count === 0 ? "No duplicate files in this scan."
              : `${count(data.group_count)} ${data.group_count === 1 ? "set" : "sets"} of identical files · ${count(data.copy_count)} copies · ${formatBytes(data.reclaimable)} can be freed`}
          </p>
          {(data.changed > 0 || data.unavailable > 0) && <p className="text-amber-300">
            {[data.changed > 0 ? `${count(data.changed)} changed since the scan` : "",
              data.unavailable > 0 ? `${count(data.unavailable)} could not be read` : ""].filter(Boolean).join(" · ")}
            {" — not compared. Rescan to include them."}
          </p>}
        </div>
        {(skip > 0 || data.has_more) && <div className="flex gap-2 shrink-0 text-xs">
          <button data-page-action="previous" disabled={busy || skip === 0}
            onClick={event => goToPage(offsets.slice(0, -1), event.currentTarget)}
            className="text-zinc-300 hover:underline disabled:text-zinc-600">Previous</button>
          <button data-page-action="next" disabled={busy || !data.has_more}
            onClick={event => goToPage([...offsets, skip + groups.length], event.currentTarget)}
            className="text-zinc-300 hover:underline disabled:text-zinc-600">Next</button>
        </div>}
      </div>
      {groups.length > 0 && <div className="flex flex-wrap items-center gap-3 pb-3 text-xs">
        <button type="button" disabled={busy || selectableKeys.length === 0} onClick={() => choose(selectableKeys, !allChosen)}
          className="text-accent-400 hover:underline disabled:text-zinc-600">{allChosen ? "Deselect this page" : "Select this page"}</button>
        <span id="duplicates-selection" role="status" className={toDelete.length ? "text-accent-300" : "text-zinc-500"}>
          {toDelete.length ? `${count(toDelete.length)} extra ${toDelete.length === 1 ? "copy" : "copies"} selected · ${formatBytes(toFree)}`
            : "Select sets to remove their extra copies."}
        </span>
        {toDelete.length > 0 && <button type="button" id="duplicates-delete" disabled={busy}
          onClick={event => onNuke(toDelete, event.currentTarget)}
          className="text-red-400 hover:underline disabled:text-zinc-600">Delete extra copies</button>}
      </div>}
      <ol className="flex flex-col gap-3">
        {groups.map(group => {
          const k = groupKey(group);
          const keep = keptCopy(group, kept);
          const name = group.files[0].node.name;
          return <li key={k} className="duplicate-group glass-card rounded-xl px-3 py-2">
            <div className="flex flex-wrap items-center gap-3 py-1">
              <input type="checkbox" disabled={busy || keep === null} checked={keep !== null && chosen.has(k)}
                aria-label={`Remove the extra copies of ${name}`}
                onChange={event => choose([k], event.currentTarget.checked)}
                className="size-4 accent-accent-500 cursor-pointer disabled:cursor-not-allowed" />
              <span className="text-xs text-zinc-300">
                {count(group.copies)} copies · {formatBytes(group.size)} each · <span className="text-accent-300">{formatBytes(group.reclaimable)} reclaimable</span>
              </span>
            </div>
            {group.all_cleanup && <p role="note" className="text-xs text-amber-300 pb-1">
              {keep === null
                ? "Every copy is in a Safe to clear location. Choose which copy to keep before deleting."
                : "Every copy is in a Safe to clear location. Safe to clear may remove your selected copy later."}
            </p>}
            <fieldset>
              <legend className="sr-only">Copy of {name} to keep</legend>
              <ul className="divide-y divide-zinc-800/80">
                {group.files.map(({ node, path }) => <li key={node.id} className="flex items-center gap-3 py-2">
                  <label className="flex items-center gap-1.5 text-xs text-zinc-400 shrink-0 w-14 cursor-pointer">
                    <input type="radio" name={`keep-${k}`} disabled={busy} checked={keep === node.id}
                      aria-label={`Keep ${path}`}
                      onChange={() => setKept(previous => new Map(previous).set(k, node.id))}
                      className="accent-accent-500" />
                    {keep === node.id ? "Keep" : ""}
                  </label>
                  <div className="flex-1 min-w-0">
                    <p className={`text-sm whitespace-pre-wrap break-all ${keep === node.id ? "text-zinc-100" : "text-zinc-400"}`}>{node.name}</p>
                    <p className="text-xs text-zinc-500 font-mono whitespace-pre-wrap break-all" dir="auto">{path}</p>
                  </div>
                  <span className="hidden sm:inline text-xs text-zinc-500 shrink-0 w-24 text-right">{formatModified(node.modified)}</span>
                  <button type="button" disabled={busy || node.parent_id === null}
                    onClick={() => onZoom(node.parent_id!)}
                    className="shrink-0 text-xs text-accent-400 hover:underline disabled:text-zinc-600">Show folder</button>
                </li>)}
              </ul>
            </fieldset>
            {group.files.length < group.copies && <p className="text-xs text-zinc-500 pt-1">
              Showing {count(group.files.length)} of {count(group.copies)} copies; delete these first to see the rest.
            </p>}
          </li>;
        })}
      </ol>
    </>}
  </section>;
}
