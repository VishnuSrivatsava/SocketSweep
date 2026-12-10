import { isCount, isRecord, isU32, parseNodeReference, sameScan } from "./scanView";
import type { NodeDetail, ScanResponse, ScanScope } from "./scanView";

/** Rule IDs in the order the backend sends them; see docs/cleanup.md. */
export const CLEANUP_RULES = ["whatsapp_sent", "telegram_media", "thumbnails", "trashed", "old_apk"] as const;
export type CleanupRule = typeof CLEANUP_RULES[number];
// Keep in sync with MAX_CLEANUP_ITEMS in scan_store/cleanup.rs.
export const MAX_CLEANUP_ITEMS = 50;

export interface CleanupGroup {
  rule: CleanupRule;
  title: string;
  reason: string;
  count: number;
  size: number;
  items: Pick<NodeDetail, "node" | "path">[];
}
export interface CleanupResponse extends ScanScope {
  groups: CleanupGroup[];
  matched_size: number;
}
type Expected = Pick<ScanResponse, "serial" | "generation" | "revision" | "root_path" | "read_only" | "total_size">;

/** Validate the scoped, bounded rule groups before offering delete controls. */
export function parseCleanup(raw: string, expected: Expected): CleanupResponse {
  const data: unknown = JSON.parse(raw);
  const invalid = () => new Error("Cleanup response does not match this scan");
  if (!isRecord(data) || typeof data.generation !== "string" || !isU32(data.revision)
    || !sameScan({ serial: expected.serial, generation: data.generation, revision: data.revision }, expected)
    || data.total_size !== expected.total_size
    || !Array.isArray(data.groups) || data.groups.length !== CLEANUP_RULES.length) throw invalid();
  const seen = new Set<number>();
  const paths: string[] = [];
  let matched = 0;
  const groups = data.groups.map((group: unknown, index): CleanupGroup => {
    if (!isRecord(group) || group.rule !== CLEANUP_RULES[index]
      || typeof group.title !== "string" || !group.title || typeof group.reason !== "string" || !group.reason
      || !isCount(group.count) || !isCount(group.size) || !Array.isArray(group.items)
      || group.items.length !== Math.min(group.count, MAX_CLEANUP_ITEMS)) throw invalid();
    let listed = 0;
    let previous = Infinity;
    const items = group.items.map((item: unknown) => {
      const reference = parseNodeReference(item, expected);
      const { node, path } = reference;
      if (node.id === 0 || !node.counted || node.size === 0 || node.size > previous || seen.has(node.id)
        || (group.rule === "trashed" || group.rule === "old_apk" ? node.type !== "file" : node.type !== "directory")) throw invalid();
      seen.add(node.id);
      paths.push(path);
      previous = node.size;
      listed += node.size;
      return reference;
    });
    if (listed > group.size || (items.length === group.count && listed !== group.size)
      || (group.count === 0) !== (group.size === 0)) throw invalid();
    matched += group.size;
    if (!isCount(matched) || matched > expected.total_size) throw invalid();
    return { rule: CLEANUP_RULES[index], title: group.title, reason: group.reason, count: group.count, size: group.size, items };
  });
  // Matched folders are listed whole, so no listed item may sit inside another.
  const sorted = [...paths].sort();
  for (let index = 1; index < sorted.length; index++) {
    if (sorted[index].startsWith(`${sorted[index - 1]}/`)) throw invalid();
  }
  return { serial: expected.serial, generation: data.generation, revision: data.revision, groups, matched_size: matched };
}
