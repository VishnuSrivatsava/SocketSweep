import { isCount, isRecord, sameScan } from "./scanView";
import type { ScanResponse, ScanScope } from "./scanView";

interface PackageUsage { package_id: string; scanned_size: number; locations: number }
export type AppUsageSort = "scanned_size" | "package_id";
export interface AppUsageResponse extends ScanScope {
  total_size: number;
  attributed_size: number;
  unattributed_size: number;
  total_packages: number;
  errors: number;
  skipped: number;
  skip: number;
  next_skip: number | null;
  sort: AppUsageSort;
  packages: PackageUsage[];
}
type Expected = Pick<ScanResponse, "serial" | "generation" | "revision" | "total_size" | "errors" | "skipped">;

export function parseAppUsage(raw: string, expected: Expected, skip: number, sort: AppUsageSort): AppUsageResponse {
  const data: unknown = JSON.parse(raw);
  const invalid = () => new Error("Package-folder usage does not match this scan");
  if (!isRecord(data) || typeof data.generation !== "string" || !isCount(data.revision)
    || !sameScan({ serial: expected.serial, generation: data.generation, revision: data.revision }, expected)
    || data.total_size !== expected.total_size || data.errors !== expected.errors || data.skipped !== expected.skipped
    || !isCount(data.attributed_size) || !isCount(data.unattributed_size)
    || data.attributed_size + data.unattributed_size !== expected.total_size
    || !isCount(data.total_packages) || data.skip !== skip || !isCount(skip) || data.sort !== sort
    || skip > data.total_packages || (skip > 0 && skip === data.total_packages)
    || !Array.isArray(data.packages) || data.packages.length !== Math.min(100, data.total_packages - skip)) throw invalid();
  const seen = new Set<string>();
  let previous: PackageUsage | undefined;
  let pageBytes = 0;
  const packages = data.packages.map((row: unknown) => {
    if (!isRecord(row) || typeof row.package_id !== "string" || row.package_id.length > 255
      || !/^[A-Za-z][A-Za-z0-9_]*(\.[A-Za-z][A-Za-z0-9_]*)+$/.test(row.package_id)
      || seen.has(row.package_id) || !isCount(row.scanned_size) || !isCount(row.locations) || row.locations === 0) throw invalid();
    if (previous) {
      const inOrder = sort === "package_id" || row.scanned_size === previous.scanned_size
        ? row.package_id > previous.package_id
        : row.scanned_size < previous.scanned_size;
      if (!inOrder) throw invalid();
    }
    seen.add(row.package_id);
    pageBytes += row.scanned_size;
    previous = { package_id: row.package_id, scanned_size: row.scanned_size, locations: row.locations };
    return previous;
  });
  const end = skip + packages.length;
  const next = end < data.total_packages ? end : null;
  if (data.next_skip !== next || !isCount(pageBytes) || pageBytes > data.attributed_size
    || (skip === 0 && next === null && pageBytes !== data.attributed_size)) throw invalid();
  return {
    serial: expected.serial, generation: data.generation, revision: data.revision, total_size: expected.total_size,
    attributed_size: data.attributed_size, unattributed_size: data.unattributed_size,
    total_packages: data.total_packages, errors: expected.errors, skipped: expected.skipped,
    skip, next_skip: next, sort, packages,
  };
}
