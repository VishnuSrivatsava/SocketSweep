import type { KeyboardEvent } from "react";
import { Spinner } from "./Icons";

/** DOM ids use the workspace's number; serials are not guaranteed to be valid ids. */
export const workspaceTabId = (id: number | "setup") => `workspace-tab-${id}`;
export const workspacePanelId = (id: number | "setup") => `workspace-panel-${id}`;

export interface WorkspaceTab {
  /** null is Setup; otherwise the phone's serial. */
  serial: string | null;
  id: number | "setup";
  label: string;
  /** Shows a spinner while the tab is scanning or acting. */
  working: boolean;
  /** A failure is waiting on this tab. */
  alert: string | null;
}

/**
 * `[Setup] [phone] [phone]…`. Arrow keys, Home and End move between tabs and
 * select them. While a dialog is open on the current tab, the others are
 * disabled so the dialog cannot end up hidden.
 */
export function WorkspaceTabs({ tabs, active, locked, onSelect }: {
  tabs: WorkspaceTab[];
  active: string | null;
  locked: boolean;
  onSelect: (serial: string | null) => void;
}) {
  const onKeyDown = (event: KeyboardEvent<HTMLButtonElement>, index: number) => {
    if (locked) return;
    const last = tabs.length - 1;
    const next = event.key === "ArrowRight" ? (index === last ? 0 : index + 1)
      : event.key === "ArrowLeft" ? (index === 0 ? last : index - 1)
        : event.key === "Home" ? 0 : event.key === "End" ? last : null;
    if (next === null) return;
    event.preventDefault();
    onSelect(tabs[next].serial);
    document.getElementById(workspaceTabId(tabs[next].id))?.focus();
  };
  return (
    <div role="tablist" aria-label="Connected phones"
      className="flex items-end gap-1 px-3 pt-2 border-b border-zinc-800/80 overflow-x-auto shrink-0">
      {tabs.map((tab, index) => {
        const selected = tab.serial === active;
        return (
          <button key={tab.id} type="button" role="tab" id={workspaceTabId(tab.id)}
            aria-selected={selected} aria-controls={workspacePanelId(tab.id)} tabIndex={selected ? 0 : -1}
            disabled={locked && !selected} data-tab-serial={tab.serial ?? ""}
            onClick={() => onSelect(tab.serial)} onKeyDown={event => onKeyDown(event, index)}
            className={`flex items-center gap-2 max-w-56 shrink-0 rounded-t-lg border border-b-0 px-3 py-1.5 text-xs
              focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-accent-400 disabled:opacity-50
              ${selected ? "bg-zinc-800 border-zinc-700 text-zinc-100" : "border-transparent text-zinc-400 hover:text-zinc-200 hover:bg-zinc-900"}`}>
            {tab.working && <Spinner size={12} className="shrink-0 text-accent-400" />}
            <span className="truncate">{tab.label}</span>
            {tab.alert && <span role="img" aria-label={tab.alert} title={tab.alert}
              className="size-2 shrink-0 rounded-full bg-red-500" />}
          </button>
        );
      })}
    </div>
  );
}

/**
 * Tab titles use the model. Phones of the same model add the serial's last
 * four characters, or the whole serial if those match too.
 */
export function tabLabels(phones: { serial: string; label: string }[]): string[] {
  return phones.map(phone => {
    const twins = phones.filter(other => other.label === phone.label);
    if (twins.length === 1) return phone.label;
    const tail = phone.serial.slice(-4);
    const unique = twins.every(other => other === phone || other.serial.slice(-4) !== tail);
    return `${phone.label} · ${unique ? `…${tail}` : phone.serial}`;
  });
}
