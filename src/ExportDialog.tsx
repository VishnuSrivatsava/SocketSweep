import { useId, useLayoutEffect, useRef } from "react";
import { formatBytes } from "./formatBytes";
import type { ExportStage } from "./exportTransfer";

export function ExportDialog({ name, size, count = 1, item, stage, bytesCopied, totalBytes, archive = false, upload = false, cancelling, onCancel }: {
  name: string;
  /** Files go from the computer into the phone folder `name`. */
  upload?: boolean;
  /** An archive also checks each copy on the phone, then deletes it there. */
  archive?: boolean;
  /** How many files this save covers, and which one (from 1) is in flight. */
  count?: number;
  item?: number;
  size: number;
  stage: ExportStage;
  bytesCopied: number;
  totalBytes: number;
  cancelling: boolean;
  onCancel: () => void;
}) {
  const dialogRef = useRef<HTMLDialogElement>(null);
  const cancelRef = useRef<HTMLButtonElement>(null);
  const titleId = useId();
  const descriptionId = useId();
  useLayoutEffect(() => {
    const dialog = dialogRef.current;
    if (!dialog) return;
    dialog.showModal();
    cancelRef.current?.focus();
    return () => { dialog.close(); };
  }, []);

  const total = totalBytes || size;
  const ratio = total > 0 ? Math.min(bytesCopied / total, 1) : 0;
  const bulk = count > 1 || archive || upload;
  const copied = `${formatBytes(bytesCopied)} of ${formatBytes(total)} copied`;
  const of = (items: number) => `${item?.toLocaleString("en-US")} of ${items.toLocaleString("en-US")}`;
  const status = archive && item && stage === "verifying"
    ? `Checking copies against the phone · ${formatBytes(bytesCopied)} of ${formatBytes(total)} read`
    : archive && item && stage === "deleting"
    ? `Deleting checked file ${of(totalBytes)} from the phone`
    : upload && item && stage === "committing"
    ? `File ${of(count)} · Saving on the phone…`
    : bulk
    ? item ? `File ${of(count)} · ${copied}` : upload ? "Choose files to upload…" : `Choose a folder to ${archive ? "archive" : "save"} into…`
    : stage === "committing" ? "Publishing the saved file…" : copied;
  return <dialog ref={dialogRef} aria-labelledby={titleId} aria-describedby={descriptionId}
    onCancel={event => { event.preventDefault(); onCancel(); }}
    className="m-auto bg-zinc-900 text-zinc-100 border border-zinc-800 rounded-2xl p-6 max-w-sm w-[calc(100%-2rem)] shadow-2xl backdrop:bg-black/60 backdrop:backdrop-blur-sm open:flex flex-col">
    <h3 id={titleId} className="text-lg font-bold text-zinc-100 mb-1">{upload ? `Uploading to ${name}…` : archive ? `Archiving ${name}…` : bulk ? `Saving ${count.toLocaleString("en-US")} files…` : "Saving file…"}</h3>
    {!bulk && <p className="text-sm text-zinc-300 font-mono break-all mb-3">{name}</p>}
    <p id={descriptionId} role="status" aria-live="polite" className="text-xs text-zinc-400 mb-2">
      {cancelling ? "Cancelling…" : status}
    </p>
    <div className="h-1.5 rounded-full bg-zinc-800 overflow-hidden mb-5" aria-hidden="true">
      <div className="h-full bg-accent-500 transition-[width] duration-200"
        style={{ width: `${Math.round(ratio * 100)}%` }} />
    </div>
    <p className="text-[11px] text-zinc-500 mb-4">
      {upload
        ? "Each file is written to a hidden file on the phone and gets its name only when complete. A file on the phone is never replaced: a clashing name gets a number, like “photo (2).jpg”. Cancel removes the file in progress."
        : archive
        ? "Each file is saved, read back and checked against the phone before it is deleted there. A file that fails any check stays on the phone. Cancel deletes nothing more."
        : bulk
        ? "Files are saved one at a time, each published only when complete. An existing file is never replaced: a clashing name gets a number, like “photo (2).jpg”. The first failure stops the rest."
        : "The file is written beside the destination and published only when complete; an existing file is never replaced."}
    </p>
    <div className="flex justify-end">
      <button ref={cancelRef} type="button" onClick={onCancel} disabled={cancelling}
        className="px-4 py-2 rounded-lg text-sm font-medium text-zinc-400 hover:text-zinc-200 hover:bg-zinc-800 transition-colors disabled:opacity-50">
        {cancelling ? "Cancelling…" : "Cancel"}
      </button>
    </div>
  </dialog>;
}
