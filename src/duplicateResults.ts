import { isCount, isRecord, isU32, parseNodeReference, sameScan } from "./scanView";
import type { NodeDetail, ScanResponse } from "./scanView";

/** Matches MAX_DUPLICATE_GROUPS and MAX_DUPLICATE_COPIES_LISTED in scan_store.rs. */
export const MAX_DUPLICATE_GROUPS = 25;
export const MAX_DUPLICATE_COPIES_LISTED = 200;

export interface DuplicateGroup {
  size: number;
  /** Every live copy, including any beyond those listed. */
  copies: number;
  reclaimable: number;
  /** True when every live copy (including unlisted ones) matches a Safe to clear rule. */
  all_cleanup: boolean;
  /** Copies outside Safe to clear rules first, then oldest, shorter path, stable ID. */
  files: Pick<NodeDetail, "node" | "path">[];
}

export interface DuplicatePage {
  serial: string;
  generation: string;
  revision: number;
  /** False until a check has run on this scan. */
  checked: boolean;
  skip: number;
  has_more: boolean;
  group_count: number;
  copy_count: number;
  reclaimable: number;
  changed: number;
  unavailable: number;
  groups: DuplicateGroup[];
}

type Expected = Pick<ScanResponse, "serial" | "generation" | "revision" | "root_path" | "read_only" | "total_size">;

/** Validates one page of duplicate groups before any delete control renders. */
export function parseDuplicatePage(raw: string, expected: Expected, skip: number): DuplicatePage {
  const data: unknown = JSON.parse(raw);
  const invalid = () => new Error("Duplicate results do not match this scan");
  if (!isRecord(data) || typeof data.generation !== "string" || !isU32(data.revision)
    || !sameScan({ serial: expected.serial, generation: data.generation, revision: data.revision }, expected)
    || typeof data.checked !== "boolean" || data.skip !== skip || typeof data.has_more !== "boolean"
    || !isCount(data.group_count) || !isCount(data.copy_count) || !isCount(data.reclaimable)
    || !isU32(data.changed) || !isU32(data.unavailable)
    || !Array.isArray(data.groups) || data.groups.length > MAX_DUPLICATE_GROUPS
    || (data.groups.length === 0 && data.has_more)
    || (!data.checked && (data.groups.length > 0 || data.group_count > 0))) throw invalid();
  const seen = new Set<number>();
  const groups: DuplicateGroup[] = [];
  for (const group of data.groups) {
    if (!isRecord(group) || !isCount(group.size) || group.size === 0 || !isCount(group.copies) || group.copies < 2
      || !isCount(group.reclaimable) || group.reclaimable !== group.size * (group.copies - 1)
      || typeof group.all_cleanup !== "boolean"
      || !Array.isArray(group.files) || group.files.length < 2
      || group.files.length > Math.min(group.copies, MAX_DUPLICATE_COPIES_LISTED)
      || (group.files.length < group.copies && group.files.length !== MAX_DUPLICATE_COPIES_LISTED)) throw invalid();
    const files: DuplicateGroup["files"] = [];
    for (const row of group.files) {
      const reference = parseNodeReference(row, expected);
      const { node } = reference;
      if (node.id === 0 || node.type !== "file" || !node.counted || node.size !== group.size || seen.has(node.id)) {
        throw invalid();
      }
      seen.add(node.id);
      files.push(reference);
    }
    groups.push({ size: group.size, copies: group.copies, reclaimable: group.reclaimable, all_cleanup: group.all_cleanup, files });
  }
  if (groups.length > data.group_count - Math.min(skip, data.group_count)) throw invalid();
  return {
    serial: expected.serial, generation: data.generation, revision: data.revision, checked: data.checked, skip,
    has_more: data.has_more, group_count: data.group_count, copy_count: data.copy_count, reclaimable: data.reclaimable,
    changed: data.changed, unavailable: data.unavailable, groups,
  };
}

export type DuplicateStage = "sampling" | "comparing";

export interface DuplicateProgress {
  jobId: string;
  stage: DuplicateStage;
  filesDone: number;
  filesTotal: number;
  bytesDone: number;
  bytesTotal: number;
}

/** Returns the parsed progress, or null for any foreign or malformed payload. */
export function parseDuplicateProgress(value: unknown, jobId: string): DuplicateProgress | null {
  if (!isRecord(value) || value.job_id !== jobId) return null;
  const stage = value.stage === "sampling" || value.stage === "comparing" ? value.stage : null;
  const { files_done, files_total, bytes_done, bytes_total } = value;
  if (!stage || !isCount(files_done) || !isCount(files_total) || !isCount(bytes_done) || !isCount(bytes_total)
    || files_done > files_total || bytes_done > bytes_total) return null;
  return { jobId, stage, filesDone: files_done, filesTotal: files_total, bytesDone: bytes_done, bytesTotal: bytes_total };
}

/** The copies to delete: every listed copy except the one kept in each chosen group. */
export function extraCopies(groups: DuplicateGroup[], chosen: ReadonlySet<string>, kept: ReadonlyMap<string, number>): number[] {
  const ids: number[] = [];
  for (const group of groups) {
    const key = groupKey(group);
    if (!chosen.has(key)) continue;
    const keep = keptCopy(group, kept);
    if (keep === null) continue;
    for (const { node } of group.files) if (node.id !== keep) ids.push(node.id);
  }
  return ids;
}

/** Identifies a group by its listed copies; a change in them resets choices. */
export const groupKey = (group: DuplicateGroup) => group.files.map(file => file.node.id).join(",");

/**
 * The kept copy: the user's pick if it is still listed, else the first listed
 * copy — or null when every copy is a Safe to clear candidate so the user must
 * pick explicitly before deleting.
 */
export function keptCopy(group: DuplicateGroup, kept: ReadonlyMap<string, number>): number | null {
  const pick = kept.get(groupKey(group));
  if (pick !== undefined && group.files.some(file => file.node.id === pick)) return pick;
  return group.all_cleanup ? null : group.files[0].node.id;
}
