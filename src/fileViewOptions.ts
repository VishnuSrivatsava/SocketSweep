// The file view's sort order and age filter. The choice is saved between
// launches and validated on load: anything unexpected falls back to the
// default rather than reaching the backend.

export type FileSort = "size" | "name" | "date";

export interface FileViewOptions {
  sort: FileSort;
  /** Show only entries with nothing modified in this many days; null shows everything. */
  olderThanDays: number | null;
}

export const DEFAULT_FILE_VIEW: FileViewOptions = { sort: "size", olderThanDays: null };

export const FILE_SORTS: readonly { value: FileSort; label: string }[] = [
  { value: "size", label: "Size" },
  { value: "name", label: "Name" },
  { value: "date", label: "Date modified" },
];

export const AGE_FILTERS: readonly { days: number | null; label: string }[] = [
  { days: null, label: "Any age" },
  { days: 30, label: "Unchanged for 1 month" },
  { days: 182, label: "Unchanged for 6 months" },
  { days: 365, label: "Unchanged for 1 year" },
  { days: 730, label: "Unchanged for 2 years" },
];

const STORAGE_KEY = "socketsweep.fileView.v1";

/** Accepts only a known sort and one of the offered age filters. */
export function parseFileViewOptions(value: unknown): FileViewOptions {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return DEFAULT_FILE_VIEW;
  const record = value as Record<string, unknown>;
  const sort = FILE_SORTS.find(option => option.value === record.sort)?.value;
  const age = AGE_FILTERS.find(option => option.days === record.olderThanDays);
  if (!sort || !age || Object.keys(record).some(key => key !== "sort" && key !== "olderThanDays")) return DEFAULT_FILE_VIEW;
  return { sort, olderThanDays: age.days };
}

// Reading `localStorage` can throw when the webview denies access, so it is
// resolved inside the try blocks and not as a default argument.
export function loadFileViewOptions(storage?: Pick<Storage, "getItem">): FileViewOptions {
  try {
    const raw = (storage ?? globalThis.localStorage)?.getItem(STORAGE_KEY);
    return raw ? parseFileViewOptions(JSON.parse(raw)) : DEFAULT_FILE_VIEW;
  } catch {
    return DEFAULT_FILE_VIEW;
  }
}

export function saveFileViewOptions(options: FileViewOptions, storage?: Pick<Storage, "setItem">) {
  try {
    (storage ?? globalThis.localStorage)?.setItem(STORAGE_KEY, JSON.stringify(parseFileViewOptions(options)));
  } catch {
    // Denied access, private mode or a full quota: the choice just isn't remembered.
  }
}

/** The shape the `get_scan_view` command takes; omitted when it is the default. */
export function viewOptionsArgument(options: FileViewOptions) {
  return options.sort === "size" && options.olderThanDays === null
    ? null
    : { sort: options.sort, older_than_days: options.olderThanDays };
}

export const isFiltered = (options: FileViewOptions) => options.olderThanDays !== null;

const dateFormat = new Intl.DateTimeFormat("en-US", { year: "numeric", month: "short", day: "numeric" });

/** A modification time in seconds since the epoch, as a short date. */
export function formatModified(seconds: number | null | undefined): string {
  return typeof seconds === "number" ? dateFormat.format(new Date(seconds * 1000)) : "—";
}
