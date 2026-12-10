import { useEffect, useRef } from "react";
import { listen } from "@tauri-apps/api/event";

/** A folder row that takes uploads, as found under a drop point. */
export interface DropFolder {
  id: number;
  name: string;
  element: HTMLElement;
}

/** A drag over the window as Rust sends it (see `DragPoint` in lib.rs). */
export interface DragPoint {
  kind: "enter" | "over" | "drop" | "leave";
  x: number;
  y: number;
  /** macOS: the window's height in CSS pixels, title bar included. */
  frame_height: number | null;
}

/** Takes the macOS title bar off a drag point: the page is shorter than its
 *  window by exactly that much. Other platforms already count from the page. */
export function dragPointOnPage(point: DragPoint, pageHeight: number): DragPoint {
  const titleBar = point.frame_height === null ? 0 : Math.max(0, point.frame_height - pageHeight);
  return { ...point, y: point.y - titleBar };
}

/** The topmost element of `container` at CSS pixel (`x`, `y`). Toasts and
 *  other overlays above the tree do not hide the row beneath them. */
function containerHit(container: HTMLElement, x: number, y: number): Element | null {
  return document.elementsFromPoint(x, y).find(element => container.contains(element)) ?? null;
}

/** The upload folder row at CSS pixel (`x`, `y`) inside `container`, if any. */
export function uploadFolderAt(container: HTMLElement, x: number, y: number): DropFolder | null {
  const hit = containerHit(container, x, y);
  if (!hit) return null;
  const row = hit.closest<HTMLElement>("[data-upload-folder]");
  const id = Number(row?.dataset.uploadFolder);
  const name = row?.dataset.uploadName;
  return row && container.contains(row) && Number.isSafeInteger(id) && id >= 0 && name ? { id, name, element: row } : null;
}

/**
 * Makes the folder rows inside `container` drop targets for files and folders
 * dragged in from the computer (#292). The page cannot choose what gets
 * uploaded: Rust keeps the dropped paths, and `onDrop` only names the folder.
 * A drop inside the container that misses every upload folder calls `onMiss`;
 * drops elsewhere belong to whatever screen is there.
 */
export function useUploadDrop(
  container: React.RefObject<HTMLElement | null>,
  enabled: boolean,
  onDrop: (id: number, name: string) => void,
  onMiss: (reason: string) => void,
) {
  const latest = useRef({ enabled, onDrop, onMiss });
  latest.current = { enabled, onDrop, onMiss };
  useEffect(() => {
    let highlighted: HTMLElement | null = null;
    const highlight = (element: HTMLElement | null) => {
      if (highlighted === element) return;
      highlighted?.classList.remove("drop-target");
      element?.classList.add("drop-target");
      highlighted = element;
    };
    let unlisten: (() => unknown) | null = null;
    // Unlistening can fail when the window is going away; nothing is left to do.
    const stop = (unlistenNow: () => unknown) => { Promise.resolve().then(unlistenNow).catch(() => {}); };
    let stopped = false;
    try {
      // Rust turns each native drag into page pixels (never paths) and sends
      // it as this event.
      listen<DragPoint>("socketsweep://drag", event => {
        const root = container.current;
        const { kind, x, y } = dragPointOnPage(event.payload, window.innerHeight);
        if (!root || kind === "leave") {
          highlight(null);
          return;
        }
        const inside = containerHit(root, x, y);
        const folder = uploadFolderAt(root, x, y);
        // An open dialog (a confirmation, a transfer) owns the window; the rows
        // behind it are not targets even though the hit test sees through it.
        const dialog = document.querySelector("dialog[open]");
        const ready = latest.current.enabled && !dialog;
        if (kind !== "drop") {
          highlight(ready ? folder?.element ?? null : null);
          return;
        }
        highlight(null);
        if (!inside) return;
        if (!ready) latest.current.onMiss(dialog ? "Close the open dialog, then drop again." : "Wait for the current action to finish, then drop again.");
        else if (folder) latest.current.onDrop(folder.id, folder.name);
        else latest.current.onMiss("Drop onto a folder in shared storage to upload into it.");
      }).then(unlistenNow => {
        if (stopped) stop(unlistenNow);
        else unlisten = unlistenNow;
      }).catch(() => {});
    } catch {
      // Outside Tauri (tests in a plain browser) there is nothing to listen to.
    }
    return () => {
      stopped = true;
      if (unlisten) stop(unlisten);
      highlight(null);
    };
  }, [container]);
}
