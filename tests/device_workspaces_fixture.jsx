// The real App with two mocked phones. Development React replays mount effects,
// so a workspace that starts its scan twice fails here. No native app or ADB.
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import App from "../src/App";
import "../src/App.css";

const A = "R58M11AAAA";
const B = "R58M22BBBB";
const check = (condition, message) => { if (!condition) throw Error(message); };
const pause = ms => new Promise(resolve => setTimeout(resolve, ms));
const waitFor = async (predicate, message, timeout = 5000) => {
  const end = Date.now() + timeout;
  while (!predicate()) { if (Date.now() > end) throw Error(message); await pause(20); }
};

// ── Mock phones ─────────────────────────────────────────────────────────────
const node = (id, parent_id, name, size, directory = false) => ({
  id, parent_id, name, size, type: directory ? "directory" : "file", counted: true,
  child_count: directory ? 200 : 0, can_delete: id !== 0,
});
const phone = (prefix) => ({
  prefix, session: false, generation: 0, revision: 0, hold: false, held: null, failDelete: false, scanned: false, scanRoot: null,
  folder: Array.from({ length: 200 }, (_, i) => node(1001 + i, 1, `${prefix}-nested-${i}`, 1)),
  root: [node(1, 0, "DCIM", 200, true), ...Array.from({ length: 299 }, (_, i) => node(i + 2, 0, `${prefix}-file-${i}`, 1))],
});
const phones = { [A]: phone("a"), [B]: phone("b") };
const devices = [
  { serial: A, state: "device", model: "Pixel 8" },
  { serial: B, state: "device", model: "Pixel 8" },
  { serial: "offline-phone", state: "offline", model: null },
];
const calls = [];
const unexpected = [];
const scope = serial => ({ serial, generation: `${serial}-${phones[serial].generation}`, revision: phones[serial].revision });
const summary = serial => {
  const p = phones[serial];
  const size = p.root.reduce((sum, item) => sum + item.size, 0);
  return { ...scope(serial), status: "ok", root_path: "/sdcard",
    root: { ...node(0, null, "sdcard", size, true), child_count: p.root.length },
    total_files: p.root.length - 1 + p.folder.length, total_dirs: 2, total_size: size,
    errors: 0, skipped: 0, scan_time_ms: 1, read_only: false };
};
const find = (serial, id) => id === 0 ? summary(serial).root
  : [...phones[serial].root, ...phones[serial].folder].find(item => item.id === id);
const detail = (serial, id) => {
  const target = find(serial, id);
  check(target, "Unknown mock node");
  return { ...scope(serial), node: target, path: `/sdcard/${target.parent_id === 1 ? "DCIM/" : ""}${target.name}` };
};
const view = (serial, args) => {
  const all = args.nodeId === 0 ? phones[serial].root : args.nodeId === 1 ? phones[serial].folder : [];
  let offset = 0;
  if (args.cursor) {
    const position = all.findIndex(item => item.id === args.cursor.node_id);
    offset = args.cursor.direction === "next" ? position + 1 : Math.max(0, position - 128);
  }
  const children = all.slice(offset, offset + 128);
  return { ...detail(serial, args.nodeId),
    breadcrumbs: args.nodeId === 0 ? [{ id: 0, name: "sdcard" }] : [{ id: 0, name: "sdcard" }, { id: 1, name: "DCIM" }],
    children, chart: children.slice(0, 16).map(item => ({ node_id: item.id, name: item.name, size: item.size })),
    previous_cursor: offset ? { direction: "previous", node_id: children[0].id } : null,
    next_cursor: offset + children.length < all.length ? { direction: "next", node_id: children.at(-1).id } : null,
  };
};
const finishScan = serial => {
  const p = phones[serial];
  p.generation++;
  p.revision = 0;
  p.scanned = true;
  return JSON.stringify(summary(serial));
};
const release = serial => {
  const held = phones[serial].held;
  phones[serial].held = null;
  held.resolve(finishScan(serial));
};
const fail = (serial, message) => {
  const held = phones[serial].held;
  phones[serial].held = null;
  held.reject(message);
};

let deviceWatch;
let callbackId = 0;
const callbacks = new Map();
// Sends one scan-progress message on a phone's held scan channel.
const progress = (serial, files) => {
  const { channel, scanId, sent } = phones[serial].progress;
  phones[serial].progress.sent++;
  callbacks.get(channel)({ index: sent, message: { scan_id: scanId, files, directories: 3, total_size: 4096, recent_names: [`${phones[serial].prefix}-recent`] } });
};
window.__TAURI_INTERNALS__ = {
  transformCallback: callback => { callbacks.set(++callbackId, callback); return callbackId; },
  unregisterCallback: () => {},
  invoke: async (command, args = {}) => {
    calls.push({ command, args });
    if (command === "list_devices") { await pause(30); return devices; }
    if (command === "watch_devices") { deviceWatch = args.onChange.id; return null; }
    if (command === "check_adb") return "Mock ADB";
    if (command === "acknowledge_scan_progress") return null;
    if (command === "adopt_sessions") {
      // Like Rust: the previous window's scans are cancelled. A reloaded page
      // never hears back, so the held reply is dropped rather than settled.
      return Object.entries(phones).filter(([, p]) => p.session).map(([serial, p]) => {
        if (p.held) { p.held = null; p.scanned = false; }
        return { serial, read_only: false, scan_root: p.scanRoot, scan: p.scanned ? JSON.stringify(summary(serial)) : null };
      });
    }
    const p = phones[args.serial];
    if (command === "init_daemon") {
      check(p && !p.session, `Duplicate or unknown session for ${args.serial}`);
      p.session = true;
      return "Mock daemon";
    }
    check(p?.session, `${command} targeted ${args.serial}, which has no session`);
    if (command === "stop_daemon") {
      p.session = false;
      p.scanned = false;
      await pause(50);
      return JSON.stringify({ status: "ok", message: "shutting down" });
    }
    if (command === "run_scan") {
      p.scanned = false;
      p.scanRoot = args.path;
      p.progress = { channel: args.onProgress.id, scanId: args.scanId, sent: 0 };
      if (!p.hold) return finishScan(args.serial);
      p.hold = false;
      return new Promise((resolve, reject) => { p.held = { resolve, reject }; });
    }
    // Every scan query must carry the generation of the phone it names.
    check(args.generation === scope(args.serial).generation && args.revision === p.revision,
      `${command} used ${args.generation}/${args.revision}, not ${args.serial}'s current scan`);
    if (command === "get_scan_view") return JSON.stringify(view(args.serial, args));
    if (command === "get_scan_comparison") return JSON.stringify({ ...scope(args.serial), first: true, previous: null, delta: null });
    if (command === "get_scan_node") return JSON.stringify(detail(args.serial, args.nodeId));
    if (command === "delete_item") {
      if (p.failDelete) throw "Partially deleted directory";
      p.root = p.root.filter(item => item.id !== args.nodeId);
      p.revision++;
      return JSON.stringify({ summary: summary(args.serial), message: "Deleted", removed: { files: 1, dirs: 0, size: 1 } });
    }
    unexpected.push(command);
    throw Error(`Unexpected IPC ${command}`);
  },
};

// ── Page helpers ────────────────────────────────────────────────────────────
const $ = selector => document.querySelector(selector);
const tab = serial => $(`[role="tab"][data-tab-serial="${serial}"]`);
const setupTab = () => $('[role="tab"][data-tab-serial=""]');
const panel = serial => $(`[data-workspace="${serial}"]`);
const rowsIn = element => [...(element?.querySelectorAll(".file-row") ?? [])];
const buttonIn = (element, text) => [...element.querySelectorAll("button")].find(item => item.textContent.trim() === text);
const selected = element => element?.getAttribute("aria-selected") === "true";
const shown = serial => panel(serial) && !panel(serial).inert && !panel(serial).classList.contains("invisible");
const count = (command, serial) => calls.filter(call => call.command === command && (!serial || call.args.serial === serial)).length;
const setupReady = () => $("#btn-connect") && !$("#btn-refresh-devices").disabled;
const choose = serial => {
  const picker = $("#android-device");
  picker.value = serial;
  picker.dispatchEvent(new Event("change", { bubbles: true }));
};
const connect = async serial => {
  await waitFor(setupReady, "Setup did not finish discovery");
  choose(serial);
  await waitFor(() => !$("#btn-connect").disabled, `Connect did not enable for ${serial}`);
  $("#btn-connect").click();
  await waitFor(() => tab(serial) && panel(serial), `No tab opened for ${serial}`);
};

let root = createRoot(document.getElementById("root"));
const report = async (passed, error) => {
  await fetch("/report", { method: "POST", body: JSON.stringify({ fixture: "device-workspaces", passed, error, ipc_calls: calls.length,
    checks: passed ? ["one scan per workspace under StrictMode", "tab per phone with scanning status", "concurrent scans with per-tab progress", "connected phone blocked in setup",
      "same-model tab labels", "background scan completion", "hidden workspaces inert", "zoom, paging and scroll kept across tabs",
      "no refetch on tab switch", "tabs locked during confirmation", "delete failure ends only its phone", "background failure keeps the current tab",
      "setup failure badge", "device-labelled toasts and serial-tagged logs", "reload adopts finished and scanning phones",
      "adopted phones get model titles and disconnect", "keyboard tab navigation", "last disconnect removes tabs"] : undefined }) });
};

void (async () => {
  root.render(<StrictMode><App /></StrictMode>);
  await waitFor(setupReady, "Setup did not render");
  check(!$('[role="tablist"]'), "Tabs appeared before any phone connected");

  // Phone A: a tab opens at once and scans exactly once.
  phones[A].hold = true;
  await connect(A);
  check(selected(tab(A)) && shown(A), "A new phone's tab was not opened");
  await pause(150);
  check(count("run_scan", A) === 1, `Workspace started ${count("run_scan", A)} scans`);
  check(tab(A).querySelector(".animate-spin") && panel(A).textContent.includes("Scanning"), "Scanning tab shows no progress");

  // Back on setup while A scans: A is marked connected and cannot connect again.
  setupTab().click();
  await waitFor(setupReady, "Setup tab did not render");
  check(panel(A).inert && panel(A).classList.contains("invisible") && !panel(A).checkVisibility({ visibilityProperty: true }), "Hidden workspace stayed usable");
  const optionA = [...$("#android-device").options].find(option => option.value === A);
  check(optionA.disabled && optionA.textContent.includes("Connected"), "Picker did not mark the connected phone");
  choose(A);
  await waitFor(() => $("#device-status").textContent.includes("This phone already has a tab"), "No hint for a connected phone");
  check($("#btn-connect").disabled, "Connect allowed a second session for one phone");

  // Phone B opens its own tab; the same model gets serial tails.
  phones[B].hold = true;
  await connect(B);
  check(selected(tab(B)) && shown(B) && !shown(A), "Second phone's tab was not selected");
  check(tab(A).textContent === "Pixel 8 · …AAAA" && tab(B).textContent === "Pixel 8 · …BBBB", "Same-model tabs are ambiguous");
  // Both scans run at once; each tab shows only its own progress.
  progress(A, 1111);
  progress(B, 2222);
  await waitFor(() => panel(A).textContent.includes("1,111 files") && panel(B).textContent.includes("2,222 files"), "Scan progress did not reach its tab");
  check(!panel(A).textContent.includes("2,222") && !panel(B).textContent.includes("1,111")
    && panel(A).textContent.includes("a-recent") && !panel(B).textContent.includes("a-recent"), "Scan progress crossed tabs");
  release(B);
  await waitFor(() => rowsIn(panel(B)).length === 129, "B's results did not render");
  check(rowsIn(panel(B)).some(row => row.textContent.includes("b-file-0")), "B shows another phone's files");
  release(A);
  await waitFor(() => !tab(A).querySelector(".animate-spin"), "A's background scan did not finish");
  check(shown(B) && !shown(A), "A background scan changed the tab");

  // A keeps zoom, paging and scroll while hidden, without refetching.
  tab(A).click();
  await waitFor(() => shown(A) && rowsIn(panel(A)).length === 129, "A's results did not render");
  check(!shown(B) && panel(B).inert, "B stayed visible behind A");
  const dcim = rowsIn(panel(A)).find(row => row.textContent.includes("DCIM"));
  buttonIn(dcim, "Zoom").click();
  await waitFor(() => rowsIn(panel(A)).some(row => row.textContent.includes("a-nested-0")), "A did not zoom");
  buttonIn(panel(A), "Next").click();
  await waitFor(() => rowsIn(panel(A)).some(row => row.textContent.includes("a-nested-199")), "A did not page");
  const list = panel(A).querySelector('section[aria-label="Files and folders"]');
  list.scrollTop = 600;
  await pause(100);
  const scrolled = list.scrollTop;
  check(scrolled > 0, "A's list did not scroll");
  const viewsA = count("get_scan_view", A);
  tab(B).click();
  await waitFor(() => shown(B), "B did not show");
  check(rowsIn(panel(B)).some(row => row.textContent.includes("b-file-0")), "B lost its results");
  tab(A).click();
  await waitFor(() => shown(A), "A did not show again");
  await pause(100);
  check(rowsIn(panel(A)).some(row => row.textContent.includes("a-nested-199")), "A lost its zoom or page");
  check(list.isConnected && list.scrollTop === scrolled, `A's scroll moved from ${scrolled} to ${list.scrollTop}`);
  check(count("get_scan_view", A) === viewsA, "Switching tabs refetched A's view");

  // A failed delete on B: tabs lock during the confirmation, and only B ends.
  tab(B).click();
  await waitFor(() => shown(B), "B did not show for deletion");
  phones[B].failDelete = true;
  panel(B).querySelector('[aria-label="Delete b-file-0"]').click();
  await waitFor(() => panel(B).querySelector("dialog[open]"), "B's confirmation did not open");
  // The lock reaches the tab strip one render after the dialog opens.
  await waitFor(() => setupTab().disabled && tab(A).disabled && !tab(B).disabled, "Tabs stayed switchable during a confirmation");
  buttonIn(panel(B), "NUKE IT").click();
  await waitFor(() => !tab(B) && !panel(B) && setupReady(), "B's failed delete did not return to setup");
  check($("#last-scan-error")?.textContent.includes("The last scan on Pixel 8 · …BBBB did not finish")
    && $("#last-scan-error").textContent.includes("Delete failed"), "Setup did not name the failed phone");
  check(count("stop_daemon", B) === 1 && count("stop_daemon", A) === 0 && phones[A].session, "B's failure touched A's session");
  check(tab(A).textContent === "Pixel 8", "A kept a disambiguated title after B left");
  tab(A).click();
  await waitFor(() => shown(A), "A did not show after B ended");
  check(rowsIn(panel(A)).some(row => row.textContent.includes("a-nested-199")), "B's failure reset A");

  // B fails in the background while A is on screen: A stays, Setup is flagged.
  setupTab().click();
  await waitFor(setupReady, "Setup did not return");
  $("#btn-dismiss-error").click();
  phones[B].failDelete = false;
  phones[B].hold = true;
  await connect(B);
  tab(A).click();
  await waitFor(() => shown(A) && !setupTab().querySelector('[role="img"]'), "A did not show with a clean Setup tab");
  fail(B, "Fixture scan failure\nsecond line");
  await waitFor(() => !tab(B), "B's failed scan kept its tab");
  check(selected(tab(A)) && shown(A), "A background failure moved the user off A");
  check(setupTab().querySelector('[role="img"]')?.getAttribute("aria-label").includes("Pixel 8 · …BBBB"), "Setup tab has no failure badge");
  check($("#toast-container").textContent.includes("Pixel 8 · …BBBB: Fixture scan failure")
    && !$("#toast-container").textContent.includes("second line"), "Toast did not name its phone");
  check($("#terminal-log").textContent.includes(`[${B}] [ERROR] Fixture scan failure`)
    && $("#terminal-log").textContent.includes(`[${A}] [SCAN] Complete!`), "Logs were not tagged with serials");

  // A reload while A has results and B is scanning: the new window takes both
  // over without reconnecting. A keeps its scan; B rescans the same folder.
  setupTab().click();
  await waitFor(setupReady, "Setup did not return before the reload");
  phones[B].hold = true;
  const scansOfB = count("run_scan", B);
  await connect(B);
  // The tab opens before its scan starts; reload only once B is scanning.
  await waitFor(() => count("run_scan", B) > scansOfB, "B's scan did not start before the reload");
  const beforeReload = calls.length;
  root.unmount();
  root = createRoot(document.getElementById("root"));
  root.render(<StrictMode><App /></StrictMode>);
  await waitFor(() => tab(A) && tab(B), "Reload did not reopen both phones");
  await waitFor(() => selected(tab(A)) && rowsIn(panel(A)).length === 129, "A's adopted results did not show");
  await waitFor(() => !tab(B).querySelector(".animate-spin"), "B's rescan after the reload did not finish");
  const reloaded = calls.slice(beforeReload);
  check(reloaded.filter(call => call.command === "adopt_sessions").length === 1, "The reloaded window adopted more than once");
  check(!reloaded.some(call => call.command === "init_daemon" || (call.command === "run_scan" && call.args.serial === A)),
    "The reload reconnected phones or rescanned a finished scan");
  check(reloaded.filter(call => call.command === "run_scan" && call.args.serial === B && call.args.path === "/sdcard").length === 1,
    "B did not rescan its folder exactly once");
  await waitFor(() => tab(A).textContent === "Pixel 8 · …AAAA" && tab(B).textContent === "Pixel 8 · …BBBB", "Adopted tabs did not get model titles");
  check($("#terminal-log").textContent.includes(`[${A}] [SOCKET] Took over the session left by the previous window.`)
    && $("#terminal-log").textContent.includes(`[${B}] [SOCKET] Took over the session left by the previous window; rescanning /sdcard.`),
  "Adoption was not logged");
  tab(B).click();
  await waitFor(() => shown(B) && rowsIn(panel(B)).length === 129, "B's rescanned results did not show");
  // Keep the ADB watcher silent, as on the Windows laptop.
  const [removed] = devices.splice(1, 1);
  await waitFor(() => panel(B).querySelector("[data-connection-lost]"), "An unplug without an ADB event left completed results looking connected");
  check(panel(B).querySelector("#btn-rescan").disabled && !panel(B).querySelector("#btn-disconnect").disabled
    && rowsIn(panel(B)).length === 129 && tab(B).querySelector('[role="img"]'), "Disconnected results lost the snapshot or allowed rescan");
  const rescanStyle = getComputedStyle(panel(B).querySelector("#btn-rescan"));
  const closeStyle = getComputedStyle(panel(B).querySelector("#btn-disconnect"));
  check(Number(rescanStyle.opacity) < Number(closeStyle.opacity), "Rescan looked as available as Close results");
  check(!panel(A).querySelector("#btn-rescan").disabled && !tab(A).querySelector('[role="img"]'), "Unplugging B disabled A");
  const beforeReplug = calls.length;
  devices.splice(1, 0, removed);
  callbacks.get(deviceWatch)({ index: 0, message: null });
  await waitFor(() => calls.slice(beforeReplug).some(call => call.command === "list_devices"), "Replug missed discovery");
  await waitFor(() => $("#terminal-log").textContent.includes("change, 2 ready of 3"), "Replug discovery did not finish");
  check(panel(B).querySelector("#btn-rescan").disabled, "Replug revived a dead session");
  panel(B).querySelector("#btn-disconnect").click();
  await waitFor(() => !tab(B) && selected(setupTab()), "An adopted phone did not disconnect");
  check(!phones[B].session && phones[A].session, "Disconnecting adopted B touched A");

  // Arrow keys move between tabs.
  tab(A).focus();
  tab(A).dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowLeft", bubbles: true }));
  await waitFor(() => selected(setupTab()) && document.activeElement === setupTab() && setupReady(), "ArrowLeft did not select Setup");
  setupTab().dispatchEvent(new KeyboardEvent("keydown", { key: "End", bubbles: true }));
  await waitFor(() => selected(tab(A)) && shown(A), "End did not select the last tab");

  // Disconnecting the last phone removes the tab strip.
  panel(A).querySelector("#btn-disconnect").click();
  await waitFor(() => !$('[role="tablist"]') && setupReady(), "Last disconnect left tabs behind");
  check(count("stop_daemon", A) === 1 && !phones[A].session, "A's session did not stop once");
  check(unexpected.length === 0, `Unexpected IPC: ${unexpected.join(", ")}`);
  root.unmount();
  await report(true);
})().catch(error => report(false, error.stack ?? String(error)));
