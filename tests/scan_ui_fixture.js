// Real built frontend, mocked Tauri IPC. No native app, ADB or device calls.
(() => {
  const calls = [];
  const violations = [];
  document.addEventListener("securitypolicyviolation", event => violations.push(event.blockedURI));
  let generation = 1;
  let revision = 0;
  let unavailable = false;
  let readOnly = false;
  let scanRoot = "/fixture";
  let delayedZoom = true;
  let delayedFilteredView = false;
  let slowDiscovery = false;
  let holdView = false;
  let releaseView;
  let failView = false;
  let delayedDetail = true;
  let holdDetail = false;
  let releaseExport = null;
  let releaseUpload = null;
  const eventListeners = [];
  let releaseArchive = null;
  let archiveOutcome = "partial";
  let duplicateSet = null;
  let releaseDuplicates = null;
  let cancelledDuplicates = false;
  let releaseDetail;
  let badDetail = null;
  let delayedLargest = true;
  let failLargest = false;
  let malformedLargest = false;
  let holdSearch = false;
  let resolveSearch;
  let failSearch = false;
  let malformedSearch = false;
  let holdApps = false;
  let resolveApps;
  let failApps = false;
  let invalidApps = false;
  let holdTypes = false;
  let resolveTypes;
  let failTypes = false;
  let invalidTypes = false;
  let wideFolders = false;
  let expandedTree;
  let emptyScan = false;
  let coverageErrors = 0;
  let unreadableDirectories;
  let coverageSkipped = 0;
  let failDelete = false;
  let failScan = false;
  let holdScan = false;
  let heldScan;
  let stopOutcome = "acknowledged";
  const readyDevices = [
    { serial: "phone-one", state: "device", model: "Pixel <One>" },
    { serial: "phone-two", state: "device", model: "Tablet Two" },
    { serial: "offline-phone", state: "offline", model: null },
    { serial: "locked-phone", state: "unauthorized", model: null },
  ];
  let listedDevices = readyDevices;
  let discoveryError = false;
  const discoveryDump = "adb devices -l failed (exit 1):\n* daemon not running; starting now at tcp:5037\nADB server didn't ACK\nFull server startup log: /tmp/adb.fixture.log\ncould not install *smartsocket* listener: Address already in use\n<img src=invalid onerror=alert(1)>\n" + "startup diagnostics\n".repeat(2000);
  let activeDevice = null;
  const scanRecords = [];
  let callbacks = 0;
  const registeredCallbacks = new Map();
  let deviceWatch = null;
  let deviceChangeIndex = 0;
  let rootChildren;
  let folderChildren;
  const pause = ms => new Promise(resolve => setTimeout(resolve, ms));
  const check = (condition, message) => { if (!condition) throw Error(message); };
  const pressKey = async key => {
    const response = await fetch("/keyboard", { method: "POST", body: JSON.stringify({ key }) });
    check(response.ok, `Trusted keyboard input failed: ${key} (${response.status})`);
  };
  const node = (id, parent_id, name, size, directory = false) => ({
    id, parent_id, name, size, type: directory ? "directory" : "file", counted: true,
    child_count: directory ? 200 : 0, can_delete: id !== 0 && !readOnly,
    ...(directory && !readOnly ? { can_upload: true } : {}),
  });
  const whitespaceName = " file-3  double\t  ";
  const spacedNames = ["file photo", "file  photo"];
  const longName = "file " + "long ".repeat(40);
  const reset = () => {
    folderChildren = Array.from({ length: 200 }, (_, i) => node(i + 1001, 1, `nested-${i}`, 1));
    const names = { 3: whitespaceName, 4: spacedNames[0], 5: spacedNames[1], 6: longName, 7: readOnly ? "file\r\nbreak" : undefined };
    rootChildren = [node(1, 0, "large-folder", 200, true), ...Array.from({ length: 536 }, (_, i) => node(i + 2, 0, names[i] ?? ` file-${i} `, 1))];
    if (wideFolders) {
      rootChildren = Array.from({ length: 128 }, (_, index) => ({
        ...node(index + 1, 0, `wide-${String(index + 1).padStart(3, "0")}`, 128, true),
        child_count: 128,
      }));
      folderChildren = [];
    }
    if (emptyScan) { rootChildren = []; folderChildren = []; }
    unavailable = false;
    revision = 0;
  };
  reset();
  const scope = () => ({ serial: activeDevice, generation: `fixture-${generation}`, revision });
  const summary = () => ({
    ...scope(), status: "ok", root_path: scanRoot, root: { ...node(0, null, "fixture", rootChildren.reduce((sum, item) => sum + item.size, 0), true), child_count: rootChildren.length },
    total_files: wideFolders ? 128 * 128 : rootChildren.filter(item => item.type === "file").length + folderChildren.length, total_dirs: 1 + rootChildren.filter(item => item.type === "directory").length,
    total_size: rootChildren.reduce((sum, item) => sum + item.size, 0), errors: coverageErrors, skipped: coverageSkipped, scan_time_ms: 1, read_only: readOnly,
    unreadable_directories: unreadableDirectories,
  });
  const wideEntries = parent => Array.from({ length: 128 }, (_, index) =>
    node(1000 + (parent - 1) * 128 + index, parent, `entry-${parent}-${index}`, 1));
  const detail = id => {
    const target = id === 0 ? summary().root : wideFolders && id >= 1000
      ? wideEntries(Math.floor((id - 1000) / 128) + 1).find(item => item.id === id)
      : [...rootChildren, ...folderChildren].find(item => item.id === id);
    check(target, "Unknown mock node");
    const parent = wideFolders && target.parent_id > 0
      ? rootChildren.find(item => item.id === target.parent_id).name + "/"
      : target.parent_id === 1 ? "large-folder/" : "";
    return { ...scope(), node: target, path: `${scanRoot}/${parent}${target.name}` };
  };
  const view = args => {
    const directory = args.nodeId === 0 ? summary().root : detail(args.nodeId).node;
    const all = args.nodeId === 0 ? rootChildren : wideFolders
      ? wideEntries(args.nodeId)
      : args.nodeId === 1 ? folderChildren : [];
    let offset = 0;
    if (args.cursor) {
      const position = all.findIndex(item => item.id === args.cursor.node_id);
      offset = args.cursor.direction === "next" ? position + 1 : Math.max(0, position - 128);
    }
    const children = all.slice(offset, offset + 128);
    const chart = all.slice(0, 64).map(item => ({ node_id: item.id, name: item.name, size: item.size }));
    const remainder = directory.size - chart.reduce((sum, tile) => sum + tile.size, 0);
    if (all.length && remainder) chart.push({ node_id: null, name: "Other", size: remainder });
    return { ...scope(), node: directory, path: args.nodeId === 0 ? scanRoot : detail(args.nodeId).path,
      breadcrumbs: args.nodeId === 0 ? [{ id: 0, name: "fixture" }] : [{ id: 0, name: "fixture" }, { id: args.nodeId, name: directory.name }],
      children, chart,
      previous_cursor: offset ? { direction: "previous", node_id: children[0].id } : null,
      next_cursor: offset + children.length < all.length ? { direction: "next", node_id: children.at(-1).id } : null,
    };
  };
  // Rust sends native drags to the page as page-pixel points; dragEvent plays one.
  const dragEvent = (kind, point = { x: 0, y: 0 }, frameHeight = null) => {
    const event = "socketsweep://drag";
    for (const listener of eventListeners.filter(entry => entry.event === event)) {
      registeredCallbacks.get(listener.handler)?.({ event, id: listener.id, payload: { kind, ...point, frame_height: frameHeight } });
    }
  };
  window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener: () => {} };
  window.__TAURI_INTERNALS__ = {
    transformCallback: callback => {
      registeredCallbacks.set(++callbacks, callback);
      return callbacks;
    },
    unregisterCallback: id => registeredCallbacks.delete(id),
    invoke: async (command, args = {}) => {
      // The page listens for native drag and drop events. Listening is not an
      // app command, so it stays out of the recorded calls.
      if (command === "plugin:event|listen") {
        eventListeners.push({ id: eventListeners.length + 1, event: args.event, handler: args.handler });
        return eventListeners.length;
      }
      if (command === "plugin:event|unlisten") return null;
      calls.push({ command, args });
      if (command === "open_project_support") {
        if (calls.filter(call => call.command === command).length === 1) throw new Error("No browser");
        return null;
      }
      // Every scan-scoped command must name the phone this window connected.
      if (["delete_item", "delete_items", "export_file", "export_files", "upload_files", "upload_dropped", "get_scan_view", "get_scan_node", "get_largest_files", "get_file_types",
        "get_app_usage", "get_search_results", "get_scan_comparison", "get_cleanup"].includes(command)) {
        check(args.serial === activeDevice, `${command} targeted ${args.serial}, not the connected ${activeDevice}`);
      }
      if (command === "list_devices") {
        await pause(slowDiscovery ? 1400 : 50);
        if (discoveryError) throw discoveryDump;
        return listedDevices;
      }
      if (command === "watch_devices") {
        deviceWatch = args.onChange.id;
        deviceChangeIndex = 0;
        return null;
      }
      if (command === "check_adb") return "Mock ADB " + "x".repeat(20000);
      if (command === "adopt_sessions") return [];
      if (command === "init_daemon") {
        check(listedDevices.some(device => device.serial === args.serial && device.state === "device"), "Selected device disconnected before startup\nfixture startup details <stderr>");
        activeDevice = args.serial;
        return "Mock daemon";
      }
      if (command === "run_scan") {
        check(args.serial === activeDevice, `Scan targeted ${args.serial}, not the connected ${activeDevice}`);
        if (failScan) { failScan = false; throw "Fixture rescan failure"; }
        if (holdScan) {
          holdScan = false;
          return new Promise((_, reject) => { heldScan = { scanId: args.scanId, reject }; });
        }
        generation++;
        reset();
        const stats = summary();
        scanRecords.push({
          generation: scope().generation,
          device: activeDevice,
          readOnly, errors: stats.errors, skipped: stats.skipped, root: stats.root_path,
          totals: { total_files: stats.total_files, total_dirs: stats.total_dirs, total_size: stats.total_size },
          at: Date.now(),
        });
        return JSON.stringify(stats);
      }
      if (command === "cancel_scan") {
        check(heldScan && args.scanId === heldScan.scanId, "Cancellation targeted the wrong scan");
        heldScan.reject("Scan cancelled");
        heldScan = undefined;
        return;
      }
      if (command === "stop_daemon") {
        check(args.serial === activeDevice, `Stop targeted ${args.serial}, not the connected ${activeDevice}`);
        await pause(150);
        unavailable = true;
        if (stopOutcome === "unreachable") throw "No Android device detected";
        if (stopOutcome === "invalid") return "daemon already stopped";
        if (stopOutcome === "wrong-ack") return JSON.stringify({ status: "ok", message: "pong" });
        if (stopOutcome === "error-status") return JSON.stringify({ status: "error", message: "Authentication failed" });
        return JSON.stringify({ status: "ok", message: "shutting down" });
      }
      if (command === "cancel_export") {
        if (releaseDuplicates) { cancelledDuplicates = true; releaseDuplicates(); }
        return null;
      }
      check(!unavailable, "Snapshot unavailable");
      check(args.generation === scope().generation && args.revision === revision, "Stale mock snapshot");
      if (command === "get_app_usage") {
        check(["scanned_size", "package_id"].includes(args.sort), "Invalid package sort mode");
        if (failApps) { failApps = false; throw "Fixture package query failure"; }
        const stats = summary();
        const all = emptyScan ? [] : Array.from({ length: 205 }, (_, id) => ({
          package_id: `com.fixture${String(id).padStart(3, "0")}`,
          scanned_size: id === 204 ? (revision === 0 ? 9 : 0) : id === 0 ? 0 : 1, locations: 1,
        }));
        if (args.sort === "scanned_size") all.sort((a, b) => b.scanned_size - a.scanned_size
          || (a.package_id < b.package_id ? -1 : 1));
        const attributed = all.reduce((total, row) => total + row.scanned_size, 0);
        const end = Math.min(args.skip + 100, all.length);
        const response = {
          ...scope(), total_size: stats.total_size, errors: stats.errors, skipped: stats.skipped,
          total_packages: all.length, attributed_size: attributed,
          unattributed_size: stats.total_size - attributed,
          skip: args.skip, next_skip: end < all.length ? end : null, sort: args.sort,
          packages: all.slice(args.skip, end),
        };
        if (invalidApps) { invalidApps = false; response.packages = null; }
        if (holdApps) {
          holdApps = false;
          response.packages[0].package_id += "Old";
          return new Promise(resolve => { resolveApps = () => resolve(JSON.stringify(response)); });
        }
        return JSON.stringify(response);
      }
      if (command === "get_cleanup") {
        // The folder stands in for WhatsApp Sent media, the last two
        // remaining top-level files for Android trash.
        const stats = summary();
        const folders = rootChildren.filter(item => item.type === "directory").slice(0, 1);
        const files = rootChildren.filter(item => item.type === "file").slice(-2);
        const group = (rule, items) => ({ rule, title: { whatsapp_sent: "WhatsApp sent media", trashed: "Android trash" }[rule] ?? rule,
          reason: `Fixture reason for ${rule}`, count: items.length, size: items.reduce((sum, item) => sum + item.size, 0),
          items: items.map(item => detail(item.id)) });
        return JSON.stringify({ ...scope(), total_size: stats.total_size, groups: [
          group("whatsapp_sent", folders), group("telegram_media", []), group("thumbnails", []),
          group("trashed", files), group("old_apk", []),
        ] });
      }
      if (command === "get_file_types") {
        if (failTypes) { failTypes = false; throw "Fixture file-type query failure"; }
        const stats = summary();
        const data = { ...scope(), total_files: stats.total_files, total_size: stats.total_size,
          categories: ["images", "videos", "audio", "documents", "archives", "android_packages", "no_extension", "other"].map(kind => ({ kind, files: kind === "no_extension" ? stats.total_files : 0, size: kind === "no_extension" ? stats.total_size : 0 })) };
        if (invalidTypes) { invalidTypes = false; data.categories[0].files = 1; }
        const raw = JSON.stringify(data);
        if (holdTypes) { holdTypes = false; return new Promise(resolve => { resolveTypes = () => resolve(raw); }); }
        return raw;
      }
      if (command === "get_largest_files") {
        check(Number.isInteger(args.limit) && args.limit > 0 && args.limit <= 100, "Unbounded largest-files query");
        if (failLargest) { failLargest = false; throw "Mock largest-files failure"; }
        if (malformedLargest) {
          malformedLargest = false;
          return JSON.stringify({ ...scope(), limit: args.limit, total_files: summary().total_files, files: null });
        }
        const files = [...rootChildren, ...folderChildren].filter(item => item.type === "file")
          .sort((a, b) => b.size - a.size || (a.name < b.name ? -1 : a.name > b.name ? 1 : a.id - b.id));
        const response = JSON.stringify({ ...scope(), limit: args.limit, total_files: files.length,
          files: files.slice(0, args.limit).map(item => detail(item.id)) });
        if (delayedLargest) { delayedLargest = false; await pause(300); }
        return response;
      }
      if (command === "get_search_results") {
        const category = args.fileType;
        check(typeof args.query === "string" && new TextEncoder().encode(args.query).length <= 255
          && (category ? args.query === "" && args.folderId === null : args.query !== ""), "Invalid search filter");
        check(Number.isInteger(args.skip) && args.skip >= 0, "Invalid search skip");
        check(args.folderId === null || args.folderId === 1, "Unexpected search folder");
        if (failSearch) { failSearch = false; throw "Fixture search failure"; }
        if (malformedSearch) {
          malformedSearch = false;
          return JSON.stringify({ ...scope(), query: args.query, skip: args.skip, folder_id: args.folderId, has_more: false, results: null });
        }
        const candidates = args.folderId === 1 ? folderChildren : [...rootChildren, ...folderChildren];
        const matches = candidates.filter(item => category
          ? category === "no_extension" && item.type === "file" && item.counted
          : item.name.toLowerCase().includes(args.query.toLowerCase()));
        // Simulate a page shortened by the backend's serialized-byte budget.
        const limit = category || args.query === "nested" ? 37 : 100;
        const response = JSON.stringify({ ...scope(), query: args.query, skip: args.skip, folder_id: args.folderId,
          ...(category && { file_type: category }),
          has_more: matches.length > args.skip + limit,
          results: matches.slice(args.skip, args.skip + limit).map(item => detail(item.id)) });
        if (holdSearch) { holdSearch = false; return new Promise(resolve => { resolveSearch = () => resolve(response); }); }
        return response;
      }
      if (command === "get_scan_comparison") {
        // Same shape as the Rust query: the delta compares the live totals
        // with the previous scan of the same device, so deletions count.
        const current = scanRecords.find(record => record.generation === scope().generation);
        check(current, "Comparison requested for an unknown mock scan");
        check(current.errors === 0, "Scans with access errors are not recorded as history baselines");
        const previous = scanRecords.slice(0, scanRecords.indexOf(current)).reverse()
          .find(record => record.errors === 0 && record.device === current.device
            && record.readOnly === current.readOnly && record.root === current.root && record.skipped === current.skipped);
        if (!previous) return JSON.stringify({ ...scope(), first: true, previous: null, delta: null });
        const stats = summary();
        return JSON.stringify({ ...scope(), first: false,
          previous: { recorded_at: Math.floor(previous.at / 1000), ...previous.totals },
          delta: {
            files: stats.total_files - previous.totals.total_files,
            dirs: stats.total_dirs - previous.totals.total_dirs,
            size: stats.total_size - previous.totals.total_size,
          } });
      }
      if (command === "get_scan_view") {
        check(args.options === null || (["size", "name", "date"].includes(args.options?.sort)
          && (args.options.older_than_days === null || Number.isInteger(args.options.older_than_days))), "Malformed view options");
        const page = view(args);
        // One folder carries a time so the date column can be checked.
        page.children = page.children.map(child => child.name === "large-folder" ? { ...child, modified: 1_700_000_000 } : child);
        const response = JSON.stringify(args.options?.older_than_days
          ? { ...page, children: [], matching: 0, previous_cursor: null, next_cursor: null } : page);
        if (failView) { failView = false; throw Error("Directory page fixture failure"); }
        if (holdView) { holdView = false; await new Promise(resolve => { releaseView = resolve; }); }
        if (args.nodeId === 1 && delayedZoom) { delayedZoom = false; await pause(300); }
        if (args.options?.older_than_days && delayedFilteredView) { delayedFilteredView = false; await pause(400); }
        return response;
      }
      if (command === "get_scan_node") {
        if (badDetail) {
          const path = badDetail === "object" ? {} : "/outside/file-0";
          badDetail = null;
          return JSON.stringify({ ...detail(args.nodeId), path });
        }
        const response = JSON.stringify(detail(args.nodeId));
        if (holdDetail) { holdDetail = false; return new Promise(resolve => { releaseDetail = () => resolve(response); }); }
        if (delayedDetail) { delayedDetail = false; await pause(300); }
        return response;
      }
      if (command === "delete_item") {
        check(!("path" in args), "Frontend passed a destructive path");
        check(args.nodeId !== 0 && !readOnly, "Unsafe mock deletion");
        if (failDelete) { unavailable = true; throw "Partially deleted directory"; }
        const selected = detail(args.nodeId);
        rootChildren = rootChildren.filter(item => item.id !== args.nodeId);
        revision++;
        return JSON.stringify({ summary: summary(), message: "Deleted fixture item", removed: { files: 1, dirs: 0, size: selected.node.size } });
      }
      if (command === "delete_items") {
        check(!("path" in args) && !("paths" in args), "Frontend passed destructive paths");
        check(Array.isArray(args.nodeIds) && args.nodeIds.length > 1 && new Set(args.nodeIds).size === args.nodeIds.length
          && !args.nodeIds.includes(0) && !readOnly, "Unsafe mock bulk deletion");
        check(args.revision === revision, "Bulk deletion used a stale revision");
        const size = args.nodeIds.reduce((sum, id) => sum + detail(id).node.size, 0);
        rootChildren = rootChildren.filter(item => !args.nodeIds.includes(item.id));
        revision += args.nodeIds.length;
        return JSON.stringify({ summary: summary(), message: `Deleted ${args.nodeIds.length} items`, removed: { files: args.nodeIds.length, dirs: 0, size } });
      }
      if (command === "export_files") {
        check(!("path" in args) && !("paths" in args) && !("destination" in args) && !("folder" in args), "Frontend passed an export path");
        check(Array.isArray(args.nodeIds) && args.nodeIds.length > 1 && new Set(args.nodeIds).size === args.nodeIds.length
          && args.revision === revision && !readOnly && typeof args.exportId === "string", "Unsafe mock bulk export");
        const files = args.nodeIds.map(id => detail(id).node);
        const size = files.reduce((sum, file) => sum + file.size, 0);
        let index = 0;
        const send = message => registeredCallbacks.get(args.onProgress.id)({ index: index++, message });
        send({ export_id: "someone-else", stage: "transferring", bytes_copied: 1, total_bytes: 1, item: 2, items: 2 });
        send({ export_id: args.exportId, stage: "transferring", bytes_copied: files[0].size, total_bytes: size, item: 1, items: files.length });
        await new Promise(resolve => { releaseExport = resolve; });
        return JSON.stringify({ status: "saved", folder: "/Users/fixture/Saved", count: files.length, size, caveat: null,
          files: files.map(file => ({ name: file.name, path: `/Users/fixture/Saved/${file.name}`, size: file.size, sha256: "a".repeat(64) })) });
      }
      if (command === "upload_dropped" || (command === "upload_files" && args.folders === true)) {
        check(!("path" in args) && !("paths" in args) && !("files" in args) && !("folder" in args), "Frontend passed an upload path");
        check(Number.isInteger(args.nodeId) && args.revision === revision && !readOnly && typeof args.uploadId === "string", "Unsafe mock upload");
        check(command === "upload_files" || !("folders" in args), "A drop chose a picker");
        const folder = detail(args.nodeId).path;
        const top = command === "upload_dropped" ? "Dropped" : "Trip";
        return JSON.stringify({ status: "uploaded", folder, count: 2, size: 10, created_folders: 2, skipped: 1,
          folders: [{ name: top, path: `${folder}/${top}` }],
          files: [{ name: "a.jpg", path: `${folder}/${top}/a.jpg`, size: 3 }, { name: "b.jpg", path: `${folder}/${top}/day/b.jpg`, size: 7 }] });
      }
      if (command === "upload_files") {
        check(args.folders === false, "A files upload asked for folders");
        check(!("path" in args) && !("paths" in args) && !("files" in args) && !("folder" in args), "Frontend passed an upload path");
        check(Number.isInteger(args.nodeId) && args.revision === revision && !readOnly && typeof args.uploadId === "string", "Unsafe mock upload");
        const folder = detail(args.nodeId).path;
        let index = 0;
        const send = message => registeredCallbacks.get(args.onProgress.id)({ index: index++, message });
        send({ export_id: args.uploadId, stage: "transferring", bytes_copied: 3, total_bytes: 10, item: 1, items: 2 });
        await new Promise(resolve => { releaseUpload = resolve; });
        releaseUpload = null;
        return JSON.stringify({ status: "uploaded", folder, count: 2, size: 10, files: [
          { name: "a.jpg", path: `${folder}/a.jpg`, size: 3 }, { name: "b (2).jpg", path: `${folder}/b (2).jpg`, size: 7 }] });
      }
      if (command === "archive_files") {
        check(!("path" in args) && !("paths" in args) && !("destination" in args) && !("folder" in args), "Frontend passed an archive path");
        check(Array.isArray(args.nodeIds) && args.nodeIds.length === 3 && new Set(args.nodeIds).size === 3
          && args.revision === revision && !readOnly && typeof args.archiveId === "string", "Unsafe mock archive");
        const files = args.nodeIds.map(id => detail(id));
        let index = 0;
        const send = message => registeredCallbacks.get(args.onProgress.id)({ index: index++, message });
        send({ export_id: args.archiveId, stage: "verifying", bytes_copied: 1, total_bytes: 3, item: 2, items: 3 });
        await new Promise(resolve => { releaseArchive = resolve; });
        releaseArchive = null;
        // The first two copies match the phone; the third changed and stays.
        if (archiveOutcome === "unknown") {
          const archived = files.slice(0, 1);
          return JSON.stringify({ status: "archived", folder: "/Users/fixture/Archive", count: 3,
            archived: archived.map(file => ({ name: file.node.name, path: `/Users/fixture/Archive/${file.node.name}`, size: file.node.size, sha256: "b".repeat(64), source: file.path })),
            unknown: [{ source: files[1].path, size: files[1].node.size, reason: "Deletion could not be confirmed: connection lost", copy: `/Users/fixture/Archive/${files[1].node.name}` }],
            kept: [{ source: files[2].path, size: files[2].node.size, reason: "Copied and checked, but not deleted: connection lost", copy: `/Users/fixture/Archive/${files[2].node.name}` }],
            removed: { files: 1, dirs: 0, size: archived.reduce((sum, file) => sum + file.node.size, 0) },
            summary: null, stopped: "connection lost", cancelled: false, scan_lost: true, caveat: null });
        }
        const archived = files.slice(0, 2);
        rootChildren = rootChildren.filter(item => !archived.some(file => file.node.id === item.id));
        revision += archived.length;
        return JSON.stringify({ status: "archived", folder: "/Users/fixture/Archive", count: 3,
          archived: archived.map(file => ({ name: file.node.name, path: `/Users/fixture/Archive/${file.node.name}`, size: file.node.size, sha256: "b".repeat(64), source: file.path })),
          kept: [{ source: files[2].path, size: files[2].node.size, reason: "Changed on the phone since the scan", copy: `/Users/fixture/Archive/${files[2].node.name}` }],
          unknown: [],
          removed: { files: 2, dirs: 0, size: archived.reduce((sum, file) => sum + file.node.size, 0) },
          summary: summary(), stopped: null, cancelled: false, scan_lost: false, caveat: null });
      }
      if (command === "acknowledge_export_progress") return null;
      if (command === "find_duplicates" || command === "get_duplicates") {
        check(args.serial === activeDevice && args.revision === revision && !readOnly, `Unsafe ${command} request`);
        check(!("path" in args) && !("paths" in args), "Frontend passed paths to the duplicate check");
        if (command === "find_duplicates") {
          check(typeof args.jobId === "string" && args.jobId.length > 0, "Duplicate check has no job ID");
          let index = 0;
          const send = message => registeredCallbacks.get(args.onProgress.id)({ index: index++, message });
          send({ job_id: "someone-else", stage: "comparing", files_done: 9, files_total: 9, bytes_done: 9, bytes_total: 9 });
          send({ job_id: args.jobId, stage: "comparing", files_done: 1, files_total: 4, bytes_done: 25, bytes_total: 100 });
          await new Promise(resolve => { releaseDuplicates = resolve; });
          releaseDuplicates = null;
          if (cancelledDuplicates) { cancelledDuplicates = false; throw "Duplicate check cancelled"; }
          // Ids 10–12 and 20–21 are 1-byte files; the oldest of each set is listed first.
          duplicateSet = [[12, 10, 11], [20, 21]];
        }
        check(command === "find_duplicates" || args.skip === 0, "Unexpected duplicate page");
        const groups = (duplicateSet ?? [])
          .map(ids => ids.filter(id => rootChildren.some(item => item.id === id)))
          .filter(ids => ids.length > 1)
          .map(ids => ({ size: 1, copies: ids.length, reclaimable: ids.length - 1, all_cleanup: ids[0] === 20,
            files: ids.map((id, index) => { const entry = detail(id); return { node: { ...entry.node, modified: 1_600_000_000 + index * 86_400 }, path: entry.path }; }) }));
        return JSON.stringify({ ...scope(), checked: duplicateSet !== null, skip: 0, has_more: false,
          group_count: groups.length, copy_count: groups.reduce((sum, group) => sum + group.copies, 0),
          reclaimable: groups.reduce((sum, group) => sum + group.reclaimable, 0), changed: duplicateSet ? 1 : 0, unavailable: 0, groups });
      }
      throw Error(`Unexpected IPC ${command}`);
    },
  };
  const waitFor = async (predicate, message, timeout = 3000) => {
    const end = Date.now() + timeout;
    while (!predicate()) { if (Date.now() > end) throw Error(typeof message === "function" ? message() : message); await pause(20); }
  };
  const button = text => [...document.querySelectorAll("button:not([hidden] *)")].find(item => item.textContent.trim() === text && !item.disabled);
  const rows = () => [...document.querySelectorAll(".file-row")];
  const saveButtons = items => items.flatMap(item => [...item.querySelectorAll('button[aria-label^="Save "]')]);
  const zoomFolder = () => [...rows().find(item => item.textContent.includes("large-folder")).querySelectorAll("button")]
    .find(item => item.textContent.trim() === "Zoom").click();
  let widePaging;
  const report = (passed, error) => {
    const output = document.createElement("pre");
    output.id = "scan-test-report";
    output.textContent = JSON.stringify({ fixture: "scan-ui", passed, error, ipc_calls: calls.length, wide_paging: widePaging, expanded_tree: expandedTree, checks: passed ? ["offline fonts under CSP", "bounded collapsed discovery diagnostics", "discovery retry recovery", "setup alignment", "result fonts", "file label semantics", "usable file workspace", "keyboard storage map visibility", "file view sort, age filter and dates", "collapsible diagnostics", "complete paging", "directory paging focus and retries", "expanded-tree row growth and keyboard focus", "first-scan comparison", "unchanged comparison after rescan", "deletion delta comparison", "cross-device comparison isolation", "bounded package-folder paging and coverage", "analysis paging keyboard focus", "package query retries and stale replies", "bounded file-type totals", "file-type retry and malformed response", "file-type generation and deletion revision", "file-type coverage and empty scan", "file-type drilldown paging, keyboard and revision", "bounded largest files", "late largest response", "largest query retry", "malformed largest response recovery", "largest ID-only deletion", "largest read-only guards", "largest folder navigation without rescanning", "bounded search results", "scoped search selection", "search page selection", "late search response", "search retry and malformed response", "search ID-only deletion", "bulk search save", "bulk search deletion review", "archive review, progress and partial report", "archive unconfirmed deletion warning and shutdown", "safe-to-clear rules, review and folder links", "duplicate check, keep choice and reviewed deletion", "read-only search deletion disabled", "late zoom", "Other tile", "stale confirmation", "exact confirmation whitespace", "reachable long-path confirmation", "native modal keyboard focus and cancellation", "ID-only deletion", "revision refresh", "partial failure", "read-only", "acknowledged shutdown", "unconfirmed shutdown", "reconnect", "stop action ordering", "duplicate rescan guard", "rescan failure recovery", "rescan cancellation recovery", "toast dismissal integration", "bounded diagnostic integration"] : undefined });
    document.body.append(output);
    void fetch("/report", { method: "POST", body: output.textContent }).then(() => {
      if (passed) location.replace("/tests/toast_lifecycle_fixture.html");
    });
  };
  void (async () => {
    await waitFor(() => document.querySelector("#btn-connect"), "Setup did not render");
    check(!document.querySelector('link[href^="http"]'), "External resource link remains");
    // load() returns actual matching FontFace objects; check() alone can succeed
    // through fallback even when no face exists. Exercise every shipped subset.
    for (const family of ["Inter", "JetBrains Mono"]) {
      const samples = family === "Inter" ? ["SocketSweep → —", "Łódź", "ắ", "Ω", "ἀ", "Я", "Ҁ"] : ["Scan 123 → —", "Łódź", "ắ", "Ω", "Я", "Ҁ"];
      const weights = family === "Inter" ? [300, 400, 500, 600, 700, 800] : [400, 500];
      for (const weight of weights) for (const sample of samples) {
        const faces = await document.fonts.load(`${weight} 16px "${family}"`, sample);
        check(faces.length > 0 && faces.every(face => face.status === "loaded"), `Font missing: ${family} ${weight} ${sample}`);
      }
    }
    const connect = document.querySelector("#btn-connect");
    await waitFor(() => !document.querySelector("#btn-refresh-devices").disabled, "Device discovery did not finish");
    const support = document.querySelector("#btn-support");
    check(!calls.some(call => call.command === "open_project_support"), "Support opened without a click");
    support.click();
    await waitFor(() => document.body.textContent.includes("SocketSweep#support"), "Missing support fallback");
    support.click();
    await waitFor(() => !document.body.textContent.includes("SocketSweep#support")
      && calls.filter(call => call.command === "open_project_support").length === 2, "Support retry failed");
    const picker = () => document.querySelector("#android-device");
    const selectDevice = serial => {
      picker().value = serial;
      picker().dispatchEvent(new Event("change", { bubbles: true }));
    };
    const refreshDevices = async () => {
      document.querySelector("#btn-refresh-devices").click();
      await waitFor(() => document.querySelector("#btn-refresh-devices").disabled && picker().disabled && document.querySelector("#btn-connect").disabled, "Refresh did not block connection/selection");
      await waitFor(() => !document.querySelector("#btn-refresh-devices").disabled, "Refresh did not finish");
    };
    check(picker().value === "" && connect.disabled, "Multiple ready devices were selected implicitly");
    // A cold ADB server answers after about three seconds; the picker says so.
    slowDiscovery = true;
    const deviceStatus = () => document.querySelector("#device-status").textContent;
    document.querySelector("#btn-refresh-devices").click();
    await waitFor(() => deviceStatus() === "Checking connected devices…", "Refresh did not show its checking status");
    await waitFor(() => deviceStatus().startsWith("Still checking"), "Slow discovery did not explain the wait", 3000);
    await waitFor(() => !document.querySelector("#btn-refresh-devices").disabled, "Slow refresh did not finish", 5000);
    check(!deviceStatus().startsWith("Still checking") && deviceStatus() !== "Checking connected devices…", "Slow-check message outlived discovery");
    slowDiscovery = false;
    // ADB device-list changes re-run discovery without pressing Refresh.
    check(deviceWatch !== null, "Picker did not subscribe to device changes");
    const discoveries = () => calls.filter(call => call.command === "list_devices").length;
    const settle = () => pause(700);
    const deviceChange = () => registeredCallbacks.get(deviceWatch)({ index: deviceChangeIndex++, message: null });
    const hasOption = serial => [...picker().options].some(option => option.value === serial);
    const newPhone = { serial: "phone-new", state: "device", model: "Plugged In" };
    let discoveryCount = discoveries();
    listedDevices = [...readyDevices, newPhone];
    deviceChange();
    await waitFor(() => hasOption("phone-new"), "Plugged-in device did not appear without Refresh");
    await settle();
    check(discoveries() === discoveryCount + 1, "One device change did not run exactly one discovery");
    discoveryCount = discoveries();
    deviceChange(); deviceChange(); deviceChange();
    await settle();
    check(discoveries() === discoveryCount + 1, "A burst of device changes was not coalesced");
    // A change during an in-flight discovery must not reuse that older result.
    slowDiscovery = true;
    discoveryCount = discoveries();
    deviceChange();
    await waitFor(() => discoveries() === discoveryCount + 1, "Device change did not start discovery");
    listedDevices = readyDevices;
    deviceChange();
    await waitFor(() => discoveries() === discoveryCount + 2, "Change during discovery was dropped", 5000);
    slowDiscovery = false;
    await waitFor(() => !hasOption("phone-new") && !document.querySelector("#btn-refresh-devices").disabled, "Picker kept a stale in-flight device list", 5000);
    check(document.querySelector('label[for="android-device"]'), "Picker lacks an accessible label");
    for (const serial of ["offline-phone", "locked-phone"]) {
      check([...picker().options].find(option => option.value === serial).disabled, "Unavailable device is selectable");
    }
    check([...picker().options].some(option => option.textContent.includes("Pixel <One>")) && !document.querySelector("One"), "Model label was treated as markup");
    selectDevice("phone-two");
    await waitFor(() => !connect.disabled, "Selected ready device did not enable Connect");
    listedDevices = readyDevices.filter(device => device.serial !== "phone-two");
    await refreshDevices();
    check(picker().value === "phone-two" && connect.disabled && document.querySelector("#device-status").textContent.includes("disconnected"), "Unplugging switched devices");
    for (const state of ["unauthorized", "offline"]) {
      listedDevices = [readyDevices[0], { ...readyDevices[1], state }];
      await refreshDevices();
      check(picker().value === "phone-two" && connect.disabled, "Unavailable selection fell back to another phone");
    }
    discoveryError = true;
    await refreshDevices();
    const status = document.querySelector("#device-status");
    check(picker().value === "phone-two" && connect.disabled && picker().selectedOptions[0].textContent.includes("Status unavailable"), "Discovery failure did not preserve an unknown, blocked selection");
    check(status.textContent.includes("ADB could not start") && status.textContent.length < 120 && !status.textContent.includes("startup log"), "Raw diagnostics leaked into setup status");
    const diagnostics = document.querySelector("#device-error-details");
    check(diagnostics && !diagnostics.open, "Technical details were expanded by default");
    const closedHeight = diagnostics.getBoundingClientRect().height;
    diagnostics.querySelector("summary").click();
    await waitFor(() => diagnostics.open, "Technical details did not expand");
    const detailText = diagnostics.querySelector("pre");
    check(detailText.textContent.includes("ADB server didn't ACK") && detailText.textContent.includes("… [truncated]") && detailText.textContent.length <= 4096, "Diagnostics were lost or unbounded");
    check(!diagnostics.querySelector("img") && detailText.textContent.includes("<img"), "Diagnostic text became markup");
    check(detailText.getBoundingClientRect().height <= 161 && document.documentElement.scrollWidth <= innerWidth, "Expanded diagnostics broke setup layout");
    diagnostics.querySelector("summary").click();
    check(!diagnostics.open && diagnostics.getBoundingClientRect().height <= closedHeight + 1, "Collapsed diagnostics still occupied the screen");
    discoveryError = false;
    listedDevices = [null];
    await refreshDevices();
    check(picker().value === "phone-two" && connect.disabled && status.textContent.includes("Couldn't check connected devices"),
      "Malformed device discovery did not preserve the selection and disable Connect");
    listedDevices = [...readyDevices].reverse();
    await refreshDevices();
    check(picker().value === "phone-two" && !connect.disabled, "Reordered/reconnected devices lost selection");
    await waitFor(() => /Discovery \(refresh, 2 ready of 4\): response \d+ ms, picker effect \d+ ms/.test(document.querySelector("#terminal-log").textContent),
      "Discovery diagnostics did not include timings and readiness");
    // The display is only a snapshot. Native startup must reject a selected
    // device that vanished after this refresh, without choosing the first one.
    listedDevices = [readyDevices[0]];
    connect.click();
    connect.click();
    await waitFor(() => document.querySelector("#btn-connect") && !document.querySelector("#btn-refresh-devices").disabled && document.querySelector("#device-status").textContent.includes("disconnected"), "Stale selected device did not return to setup");
    check(calls.filter(call => call.command === "init_daemon").length === 1 && !calls.some(call => call.command === "run_scan"), "Failed/duplicate connect started a scan or silently chose another device");
    check(!document.querySelector("#toast-container").textContent.includes("Selected device disconnected"), "Duplicate disconnect toast obscured Setup");
    check(document.querySelector("#terminal-log").textContent.includes("fixture startup details <stderr>") && !document.querySelector("#terminal-log stderr"), "Startup diagnostics were lost or treated as markup");
    check(picker().value === "phone-two" && document.querySelector("#btn-connect").disabled, "Failed startup replaced selected serial");
    check(document.querySelector("#last-scan-error")?.textContent.includes("Could not connect to Tablet Two"), "Lost the startup error while the selected device was missing");
    listedDevices = [readyDevices[0], { ...readyDevices[1], state: "offline" }];
    await refreshDevices();
    check(connect.disabled && document.querySelector("#last-scan-error"), "An offline phone or another ready phone cleared the error");
    listedDevices = readyDevices;
    await refreshDevices();
    check(!connect.disabled && picker().value === "phone-two", "Reconnected phone required dismissing the startup error");
    check(!document.querySelector("#last-scan-error"), "Reconnected phone still showed the previous disconnect error");
    check(getComputedStyle(connect).fontFamily.includes("Inter"), "Setup does not use Inter");
    const bounds = connect.getBoundingClientRect();
    check(Math.abs((bounds.left + bounds.right) / 2 - innerWidth / 2) < 2, `Connect button is not centered: ${bounds.left}..${bounds.right}, viewport ${innerWidth}`);
    check(bounds.top >= 0 && bounds.bottom <= innerHeight, "Connect button is outside the viewport");
    document.querySelector("#btn-connect").click();
    await waitFor(() => rows().length === 129, "Initial page did not render 128 children");
    check(activeDevice === "phone-two" && document.querySelector("#connected-device").textContent.includes("phone-two"), "Results do not identify the selected device");
    await waitFor(() => document.querySelector("#scan-history")?.textContent.includes("No previous comparable scan"), "First-scan comparison missing");
    const logRows = [...document.querySelectorAll("#terminal-log .log-entry")];
    check(logRows.some(row => row.textContent.includes("[ADB] Found:") && row.textContent.includes("… [truncated]")), "App did not bound oversized diagnostics");
    check(logRows.every(row => row.textContent.length < 4200), "App retained oversized log text");
    const mono = document.querySelector(".font-mono");
    check(mono && getComputedStyle(mono).fontFamily.includes("JetBrains Mono"), "Result does not use JetBrains Mono");
    check(document.documentElement.scrollWidth <= innerWidth, "Results overflow horizontally");
    check(document.body.textContent.includes("128 entries on this page of 537"), "Missing full entry count");
    check(!rows().find(item => item.textContent.includes("file-0")).querySelector("button:disabled"), "File label became an unavailable control");
    const fileLabel = name => [...document.querySelectorAll(".file-row .file-name")].find(span => span.textContent === name);
    for (const name of spacedNames) {
      check(fileLabel(name)?.innerText === name, `File tree collapsed whitespace in "${name}"`);
    }
    const longLabel = fileLabel(longName);
    const lineHeight = fileLabel(spacedNames[0]).clientHeight;
    check(longLabel.scrollWidth > longLabel.clientWidth && getComputedStyle(longLabel).textOverflow === "ellipsis"
      && longLabel.clientHeight === lineHeight, "Long file label did not truncate to one line");
    const deletesBeforeWhitespace = calls.filter(call => call.command === "delete_item").length;
    const whitespaceDelete = [...document.querySelectorAll('button[aria-label^="Delete "]')]
      .find(item => item.getAttribute("aria-label") === `Delete ${whitespaceName}`);
    check(whitespaceDelete, "Whitespace filename missing from the initial page");
    const detailDelayBeforeWhitespace = delayedDetail;
    whitespaceDelete.click();
    await waitFor(() => button("NUKE IT"), "Whitespace confirmation missing");
    const exactPath = `/fixture/${whitespaceName}`;
    const confirmationPath = [...document.querySelectorAll("p")].find(item => item.textContent === exactPath);
    check(confirmationPath?.innerText === exactPath, "Confirmation collapses filename whitespace");
    for (let index = 0; index < exactPath.length; index++) {
      if (exactPath[index] !== " " && exactPath[index] !== "\t") continue;
      const range = document.createRange();
      range.setStart(confirmationPath.firstChild, index);
      range.setEnd(confirmationPath.firstChild, index + 1);
      check(range.getBoundingClientRect().width > 0, `Confirmation whitespace at ${index} has no rendered width`);
    }
    button("Cancel").click();
    await waitFor(() => !button("NUKE IT"), "Whitespace confirmation did not cancel");
    check(calls.filter(call => call.command === "delete_item").length === deletesBeforeWhitespace, "Cancelled whitespace confirmation issued a delete");
    delayedDetail = detailDelayBeforeWhitespace;
    const fileViewport = document.querySelector('[aria-label="Files and folders"]');
    const fileBounds = fileViewport.getBoundingClientRect();
    check(fileBounds.height >= innerHeight * 0.55, `File browser too short: ${fileBounds.height}px of ${innerHeight}px`);
    check(fileViewport.scrollHeight > fileViewport.clientHeight, "File browser cannot scroll its entries");
    const logDisclosure = document.querySelector("#terminal-log");
    check(logDisclosure.tagName === "DETAILS" && !logDisclosure.open, "Diagnostics did not start collapsed");
    logDisclosure.querySelector("summary").click();
    await waitFor(() => logDisclosure.open, "Diagnostics did not open");
    check(logDisclosure.getBoundingClientRect().height > 100 && logRows[0].getBoundingClientRect().height > 0, "Expanded diagnostics are not readable");
    check(fileViewport.clientHeight >= innerHeight * 0.3, "Expanded diagnostics made files unusable");
    logDisclosure.querySelector("summary").click();
    await waitFor(() => !logDisclosure.open, "Diagnostics did not close");
    check(Math.abs(fileViewport.getBoundingClientRect().height - fileBounds.height) < 2, "Closing diagnostics did not restore browsing space");
    const scrollBefore = fileViewport.scrollTop;
    fileViewport.scrollTop = 200;
    check(fileViewport.scrollTop > scrollBefore, "File list does not scroll independently");
    fileViewport.scrollTop = 0;
    const appsPanel = () => document.querySelector('section[aria-label="Package-folder usage"]');
    const appRows = () => [...document.querySelectorAll(".app-usage-row")];
    const appId = (row = 0) => appRows()[row]?.querySelector("th")?.textContent;
    const appQuery = () => calls.filter(call => call.command === "get_app_usage").at(-1).args;
    holdApps = true;
    button("Package folders").click();
    await waitFor(() => resolveApps, "Pending package query missing");
    const oldApps = resolveApps;
    button("Storage map").click();
    await waitFor(() => rows().length === 129, "Map missing after package query");
    button("Package folders").click();
    await waitFor(() => appRows().length === 100, "Package first page missing");
    oldApps();
    await pause(30);
    check(!appsPanel().textContent.includes("Old"), "Late package response replaced the current page");
    check(document.documentElement.scrollWidth <= innerWidth, "Package view overflowed horizontally");
    check(appsPanel().textContent.includes("Full app totals remain unknown") && appsPanel().textContent.includes("Missing and unreadable"),
      "Package coverage was presented as complete");
    const appTotals = appsPanel().querySelector('[role="status"]').textContent;
    check(appId() === "com.fixture204" && appId(1) === "com.fixture001" && appId(2) === "com.fixture002"
      && appQuery().sort === "scanned_size" && appsPanel().querySelector('th[aria-sort="descending"]'),
    "Package size default missed a large package or sorted ties incorrectly");
    button("Next").click();
    await waitFor(() => appId() === "com.fixture100", "Second size-sorted package page missing");
    holdApps = true;
    resolveApps = undefined;
    button("Next").click();
    await waitFor(() => resolveApps && appQuery().skip === 200, "Pending size-sorted page missing");
    const sortSelect = appsPanel().querySelector("select");
    sortSelect.value = "package_id";
    sortSelect.dispatchEvent(new Event("change", { bubbles: true }));
    await waitFor(() => appId() === "com.fixture000", "Switching package sort did not show the first page by ID");
    resolveApps();
    await pause(30);
    check(appQuery().sort === "package_id" && appQuery().skip === 0 && appId() === "com.fixture000"
      && appsPanel().querySelector('th[aria-sort="ascending"]')
      && appsPanel().querySelector('[role="status"]').textContent === appTotals,
    "Changing package sort kept an old page, order, or altered totals");
    check(appRows()[0].textContent.includes("0.0 B") || appRows()[0].textContent.includes("0 B"), "Zero scanned bytes were lost");
    holdApps = true;
    resolveApps = undefined;
    button("Next").focus();
    await pressKey("Enter");
    await waitFor(() => resolveApps && appRows().length === 0, "Package page did not enter its loading state");
    resolveApps();
    await waitFor(() => appRows()[0]?.textContent.includes("com.fixture100"), "Second package page missing");
    check(document.activeElement === button("Next"), "Next package page lost keyboard focus");
    failApps = true;
    await pressKey("Enter");
    await waitFor(() => button("Retry") && document.activeElement === button("Retry"), "Failed package page did not focus Retry");
    await pressKey("Enter");
    await waitFor(() => appRows().length === 5, "Last package page missing after retry");
    check(document.activeElement === button("Previous"), "Last package page did not focus Previous");
    await pressKey("Enter");
    await waitFor(() => appRows()[0]?.textContent.includes("com.fixture100"), "Previous package page missing");
    check(document.activeElement === button("Previous"), "Previous package page lost keyboard focus");
    holdApps = true;
    resolveApps = undefined;
    button("Next").focus();
    await pressKey("Enter");
    await waitFor(() => resolveApps, "Pending last package page missing");
    const packageTab = button("Package folders");
    packageTab.focus();
    resolveApps();
    await waitFor(() => appRows().length === 5, "Pending last package page did not load");
    check(document.activeElement === packageTab, "Loaded package page stole focus from the tab");
    check(!appsPanel().querySelector('[aria-label^="Delete "]'), "Package summary exposed a deletion target");
    for (const failure of ["error", "malformed"]) {
      button("Storage map").click();
      await waitFor(() => rows().length === 129, "Map missing before package retry");
      if (failure === "error") failApps = true; else invalidApps = true;
      button("Package folders").click();
      await waitFor(() => appsPanel()?.querySelector('[role="alert"]'), "Bad package response was not reported");
      check(appRows().length === 0, "Bad package response retained rows");
      button("Retry").click();
      await waitFor(() => appRows().length === 100, "Package retry failed");
    }
    button("Storage map").click();
    await waitFor(() => rows().length === 129, "Map missing after package folders");
    const scanCount = calls.filter(item => item.command === "run_scan").length;
    const typesPanel = () => document.querySelector('section[aria-label="File types"]');
    const typesReady = () => typesPanel()?.querySelector('table[aria-busy="false"]') && !typesPanel().querySelector('[role="alert"]');
    const checkTypes = count => {
      const panel = typesPanel();
      check(panel.querySelectorAll(".file-type-row").length === 8, "File-type rows are unbounded");
      check(panel.querySelector('[data-kind="no_extension"]').cells[1].textContent === String(count), "File-type count did not match scan");
      check(panel.querySelector("tfoot").textContent.includes(String(count)), "File-type total missing");
      check(document.documentElement.scrollWidth <= innerWidth, "File-type view overflows horizontally");
      check(!panel.querySelector('button[aria-label^="Delete "]'), "File type became a deletion target");
    };
    holdTypes = true;
    button("File types").click();
    await waitFor(() => resolveTypes && typesPanel()?.querySelector('table[aria-busy="true"]'), "Pending file-type query missing");
    const oldTypes = resolveTypes;
    const rescan = document.querySelector("#btn-rescan");
    rescan.click();
    rescan.click();
    await waitFor(() => rows().length === 129, "Rescan during file-type query failed");
    check(calls.filter(item => item.command === "run_scan").length === scanCount + 1, "Duplicate rescan queued a second scan");
    button("File types").click();
    await waitFor(typesReady, "File-type summary missing after rescan");
    oldTypes();
    await pause(30);
    checkTypes(736);
    check(!typesPanel().querySelector('[role="alert"]'), "Late file-type response crossed generations");
    const typeScanCount = calls.filter(item => item.command === "run_scan").length;
    for (const invalid of [false, true]) {
      button("Storage map").click();
      await waitFor(() => rows().length === 129, "Map missing before file-type retry");
      if (invalid) invalidTypes = true; else failTypes = true;
      button("File types").click();
      await waitFor(() => typesPanel()?.querySelector('[role="alert"]'), "Invalid file-type summary did not fail");
      check(!typesPanel().textContent.includes("736 scanned files"), "File-type failure retained old totals");
      button("Retry").click();
      await waitFor(typesReady, "File-type retry failed");
      checkTypes(736);
    }
    check(calls.filter(item => item.command === "run_scan").length === typeScanCount, "File-type browsing rescanned the phone");
    button("Storage map").click();
    await waitFor(() => rows().length === 129, "Map missing after file types");
    const largestRows = () => [...document.querySelectorAll(".largest-file-row")];
    button("Largest files").click();
    await waitFor(() => document.querySelector("#largest-limit"), "Largest-files controls missing");
    const chooseLimit = count => {
      const select = document.querySelector("#largest-limit");
      select.value = String(count);
      select.dispatchEvent(new Event("change", { bubbles: true }));
    };
    // The first response is delayed; switching limits must win permanently.
    chooseLimit(10);
    await waitFor(() => largestRows().length === 10, "Largest-files limit not applied");
    await pause(350);
    check(largestRows().length === 10, "Late largest-files response replaced the current limit");
    check(largestRows()[0].textContent.includes("/fixture/ file-0 "), "Exact largest-file path missing");
    check(!largestRows().some(row => row.textContent.includes("large-folder")), "Directory ranked as a file");
    check(document.documentElement.scrollWidth <= innerWidth, "Largest files overflow horizontally");
    failLargest = true;
    chooseLimit(50);
    await waitFor(() => button("Retry"), "Largest-files failure not shown");
    button("Retry").click();
    await waitFor(() => largestRows().length === 50, "Largest-files retry failed");
    chooseLimit(100);
    await waitFor(() => largestRows().length === 100, "Maximum largest-files page missing");
    malformedLargest = true;
    chooseLimit(25);
    await waitFor(() => button("Retry") || !document.querySelector("#btn-rescan"), "Malformed largest-files response did not offer retry");
    check(button("Retry") && largestRows().length === 0 && document.querySelector("#btn-rescan"), "Malformed largest-files response retained rows or crashed results");
    button("Retry").click();
    await waitFor(() => largestRows().length === 25, "Malformed largest-files response did not recover");
    button("Show folder").click();
    await waitFor(() => rows().length === 129, "Show folder did not restore map");
    check(calls.filter(item => item.command === "run_scan").length === scanCount + 1, "Largest-files browsing rescanned the phone");
    const visibleNames = () => rows().slice(1).map(row =>
      row.querySelector('[aria-label^="Delete "]')?.getAttribute("aria-label").slice("Delete ".length));
    const expectedNames = rootChildren.map(child => child.name);
    const expectedPages = [];
    for (let offset = 0; offset < expectedNames.length; offset += 128) {
      expectedPages.push(expectedNames.slice(offset, offset + 128));
    }
    const pageMatches = expected => JSON.stringify(visibleNames()) === JSON.stringify(expected);
    check(pageMatches(expectedPages[0]), "First page changed entry order");
    const focusTarget = rows()[1].querySelector('[aria-label^="Delete "]');
    const rowActions = focusTarget.closest(".row-actions");
    if (document.activeElement && rows()[1].contains(document.activeElement)) document.activeElement.blur();
    check(rowActions.getBoundingClientRect().width === 0, "Hidden row actions took width from the name");
    focusTarget.focus();
    check(rowActions.getBoundingClientRect().width > 0, "Focused row action stayed hidden");
    const pagingViewport = focusTarget.closest("section");
    pagingViewport.scrollTop = pagingViewport.scrollHeight;
    check(pagingViewport.scrollTop > 0, "Wide page could not scroll");
    check(document.activeElement === focusTarget, "Scrolling dropped keyboard focus");
    const pageTimes = [];
    const visitPage = async (direction, expected) => {
      const started = performance.now();
      button(direction).focus();
      await pressKey("Enter");
      await waitFor(() => pageMatches(expected), `${direction} page omitted, duplicated or reordered entries`);
      const expectedFocus = button(direction) ?? button(direction === "Next" ? "Previous" : "Next");
      check(document.activeElement === expectedFocus, `${direction} directory paging lost keyboard focus`);
      pageTimes.push(performance.now() - started);
      check(rows().length <= 129, "Page exceeded the rendered-row bound");
    };
    for (const page of expectedPages.slice(1)) await visitPage("Next", page);
    check(!button("Next"), "Final page had an unexpected continuation");
    for (const page of expectedPages.slice(0, -1).reverse()) await visitPage("Previous", page);
    check(!button("Previous"), "First page had an unexpected previous cursor");
    widePaging = { entries: expectedNames.length, max_rows: 129, transition_ms: pageTimes.map(ms => Math.round(ms)) };

    const activate = async target => { target.focus(); await pressKey("Enter"); };
    const holdPage = async target => {
      holdView = true;
      await activate(target);
      await waitFor(() => releaseView, "Held directory query missing");
      const release = releaseView;
      releaseView = null;
      return release;
    };
    const outside = document.querySelector("#btn-rescan");
    const releaseMovedFocus = await holdPage(button("Next"));
    outside.focus();
    releaseMovedFocus();
    await waitFor(() => pageMatches(expectedPages[1]), "Held page did not finish");
    check(document.activeElement === outside, "Paging stole focus from another control");
    await visitPage("Previous", expectedPages[0]);
    const releaseAbandonedFocus = await holdPage(button("Next"));
    outside.focus();
    outside.blur();
    releaseAbandonedFocus();
    await waitFor(() => pageMatches(expectedPages[1]), "Abandoned page did not finish");
    check(document.activeElement === document.body, "Paging reclaimed focus after the user left it");
    await visitPage("Previous", expectedPages[0]);

    failView = true;
    await activate(button("Next"));
    await waitFor(() => button("Retry") && document.activeElement === button("Retry"), "Failed page did not focus Retry");
    await activate(button("Retry"));
    await waitFor(() => pageMatches(expectedPages[1]), "Directory retry did not recover");
    check(document.activeElement === button("Previous"), "Directory retry lost paging focus");
    await visitPage("Previous", expectedPages[0]);

    const releaseSwitchedView = await holdPage(button("Next"));
    await activate(button("File types"));
    await waitFor(() => document.querySelector('section[aria-label="File types"]'), "Types view missing during held page");
    releaseSwitchedView();
    await pause(30);
    check(document.activeElement === button("File types"), "Late directory page stole focus after switching views");
    await activate(button("Storage map"));
    await waitFor(() => pageMatches(expectedPages[1]), "Returning to directory lost its cursor");
    check(document.activeElement === button("Storage map"), "Returning directory query stole tab focus");
    await visitPage("Previous", expectedPages[0]);

    const folderToggle = () => rows().find(row => row.textContent.includes("large-folder"))?.querySelector("button[aria-expanded]");
    const nestedPager = () => document.querySelector('nav[aria-label="Pages in large-folder"]');
    const nestedAction = action => nestedPager()?.querySelector(`button[data-page-action="${action}"]:enabled`);
    const nestedRows = () => rows().filter(row => row.textContent.includes("nested-"));
    await activate(folderToggle());
    await waitFor(() => nestedRows().length === 128, "Nested directory first page missing");
    await activate(nestedAction("next"));
    await waitFor(() => nestedRows().length === 72, "Nested directory last page missing");
    check(document.activeElement === nestedAction("previous"), "Nested last page lost Previous focus");
    await activate(nestedAction("previous"));
    await waitFor(() => nestedRows().length === 128, "Nested directory previous page missing");
    check(document.activeElement === nestedAction("next"), "Nested first page lost Next focus");
    failView = true;
    await activate(nestedAction("next"));
    await waitFor(() => button("Retry") && document.activeElement === button("Retry"), "Nested page error lost Retry focus");
    await activate(button("Retry"));
    await waitFor(() => nestedRows().length === 72, "Nested retry did not recover");
    check(document.activeElement === nestedAction("previous"), "Nested retry lost paging focus");
    await activate(nestedAction("previous"));
    await waitFor(() => nestedRows().length === 128, "Nested first page did not recover");
    const releaseCollapsedPage = await holdPage(nestedAction("next"));
    const collapseTrigger = folderToggle();
    await activate(collapseTrigger);
    releaseCollapsedPage();
    await pause(30);
    check(nestedRows().length === 0 && document.activeElement === collapseTrigger, "Late nested page restored collapsed focus");

    zoomFolder();
    await waitFor(() => button("← Back to Root") && rows()[0]?.textContent.includes("large-folder"), "Zoom during held page failed");
    const releaseZoomedPage = await holdPage(button("Next"));
    const backToRoot = button("← Back to Root");
    await activate(backToRoot);
    await waitFor(() => rows()[0]?.textContent.includes("fixture") && !button("← Back to Root"), "Root did not recover during held-page zoom");
    if (folderToggle()?.getAttribute("aria-expanded") === "true") await activate(folderToggle());
    const zoomFocus = document.querySelector("#btn-rescan");
    zoomFocus.focus();
    releaseZoomedPage();
    await pause(30);
    check(document.activeElement === zoomFocus && pageMatches(expectedPages[0]), "Late page stole zoom focus or replaced the root");

    // Search: bounded pages, a superseded held response, retry, malformed
    // recovery, and ID-only deletion. No rescan is ever allowed here.
    const searchRows = () => [...document.querySelectorAll(".search-result-row:not([hidden] *)")];
    const searchCheckbox = (row = searchRows()[0]) => row?.querySelector('input[type="checkbox"]');
    const selectionCount = () => document.querySelector("#search-selection-count:not([hidden] *)")?.textContent ?? "";
    const searchField = () => document.querySelector("#search-input:not([hidden] *)");
    const searchSubmit = () => document.querySelector("#search-submit");
    const setSearchText = (text, inputType = "insertText") => {
      const input = searchField();
      const set = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value").set;
      set.call(input, text);
      input.dispatchEvent(new InputEvent("input", { bubbles: true, inputType, data: text }));
    };
    const searchFor = text => {
      setSearchText(text);
      searchSubmit().click();
    };
    const searchNext = () => button("Next");
    const searchBackButton = () => button("Back to search results");
    const showResultFolder = async row => {
      const opener = row.querySelector("[data-search-result]");
      opener.focus();
      await pressKey("Enter");
      await waitFor(() => searchBackButton() && rows().length > 0 && !searchField(), "Search result did not open the storage map");
      check(document.activeElement === searchBackButton(), "Inspecting a search result did not focus the return button");
      return opener;
    };
    zoomFolder();
    await waitFor(() => button("Search this folder"), "Folder search entry point missing");
    button("Search this folder").click();
    await waitFor(() => document.querySelector("#search-input"), "Folder search controls missing");
    searchFor("nested");
    await waitFor(() => searchRows().length === 37, "First folder search page missing");
    check(calls.filter(call => call.command === "get_search_results").at(-1).args.folderId === 1, "Search lost the folder ID");
    searchNext().focus();
    await pressKey("Tab");
    check(document.activeElement === searchCheckbox(), "First search checkbox is missing from the tab order");
    await pressKey("Space");
    check(searchCheckbox().checked && selectionCount() === "1 file selected", "Space did not select a search result");
    check(searchField().getAttribute("aria-label") === "Search file and folder names", "Search field has no persistent name");
    holdSearch = true;
    searchNext().click();
    await waitFor(() => resolveSearch, "Folder page to clear did not start");
    setSearchText("", "deleteContentBackward");
    button("Clear search").focus();
    await pressKey("Enter");
    await waitFor(() => !selectionCount() && document.activeElement === searchField(), "Clear search did not reset selection and focus");
    resolveSearch();
    resolveSearch = undefined;
    await pause(30);
    check(searchField().value === "" && searchRows().length === 0 && !searchNext() && !button("Clear search")
      && button("Search entire scan"), "Cleared search restored a stale page or changed scope");

    const searchCalls = () => calls.filter(call => call.command === "get_search_results");
    const queriesBeforePaste = searchCalls().length;
    const atLimit = " " + "\u00e9".repeat(126) + "x ";
    setSearchText(atLimit + " ", "insertFromPaste");
    check(searchSubmit().disabled && searchField().getAttribute("aria-invalid") === "true"
      && document.getElementById(searchField().getAttribute("aria-describedby"))?.textContent.includes("255 UTF-8 bytes"),
    "Oversized multibyte paste was not described or blocked");
    await pressKey("Enter");
    check(searchCalls().length === queriesBeforePaste, "Oversized search reached IPC");
    setSearchText(atLimit, "insertFromPaste");
    check(!searchSubmit().disabled && searchField().getAttribute("aria-invalid") === "false", "255-byte multibyte search was blocked");
    await pressKey("Enter");
    await waitFor(() => searchCalls().length === queriesBeforePaste + 1, "255-byte search did not reach IPC");
    check(searchCalls().at(-1).args.query === atLimit && searchCalls().at(-1).args.folderId === 1
      && searchCalls().at(-1).args.skip === 0, "Search altered whitespace, scope, or offset after clearing");
    searchFor("nested");
    await waitFor(() => searchRows().length === 37, "Cleared query could not be entered again");
    check(!searchCheckbox().checked && !selectionCount(), "Cleared query restored its selection");
    searchCheckbox().click();
    searchNext().click();
    await waitFor(() => searchRows()[0]?.textContent.includes("nested-37"), "Second folder-scoped page missing before inspecting");
    searchCheckbox().click();
    const folderSearchCalls = searchCalls().length;
    const folderOpener = await showResultFolder(searchRows()[0]);
    check(rows()[0].textContent.includes("large-folder"), "Folder-scoped result opened a different folder");
    await pressKey("Enter");
    await waitFor(() => document.activeElement === folderOpener, "Returning to folder-scoped search did not focus the original result");
    check(searchField().value === "nested" && button("Search entire scan") && searchCheckbox().checked
      && selectionCount() === "2 files selected" && searchRows()[0].textContent.includes("nested-37")
      && searchCalls().length === folderSearchCalls, "Returning from a folder lost the scoped page or selection");
    button("Previous").click();
    await waitFor(() => searchRows()[0]?.textContent.includes("nested-0"), "Returning from a folder lost the previous page");
    check(searchCheckbox().checked, "Returning from a folder lost an earlier page's selection");

    holdSearch = true;
    searchNext().focus();
    await pressKey("Enter");
    await waitFor(() => typeof resolveSearch === "function", "Second folder page did not start");
    const entireScanButton = button("Search entire scan");
    entireScanButton.focus();
    entireScanButton.click();
    await waitFor(() => searchRows()[0]?.textContent.includes("nested-0"), "Scope switch retained the page offset");
    resolveSearch();
    resolveSearch = undefined;
    await pause(30);
    check(searchRows()[0]?.textContent.includes("nested-0"), "Late folder page replaced whole-scan results");
    check(document.activeElement === entireScanButton, "Late folder page took focus from the scope control");
    check(!searchCheckbox().checked && !selectionCount(), "Folder selection leaked into the whole scan");
    searchFor("file");
    await waitFor(() => searchRows().length === 100, "Whole-scan results missing");
    button("Search this folder").click();
    await waitFor(() => document.body.textContent.includes("No matching names in this folder"), "Folder search included outside filenames");
    button("← Back to Root").click();
    await waitFor(() => rows()[0]?.textContent.includes("fixture") && folderToggle(), "Root map missing after folder search");
    if (folderToggle().getAttribute("aria-expanded") === "true") await activate(folderToggle());
    await waitFor(() => rows().length === 129, "Root entries did not settle after folder search");
    button("Search").click();
    await waitFor(() => document.querySelector("#search-input"), "Search controls missing");
    searchFor("large-folder");
    await waitFor(() => searchRows().length === 1, "Folder-only search result missing");
    check(!searchCheckbox() && !button("Select this page"), "Folder-only results offered file selection");
    searchFor("l");
    await waitFor(() => searchRows().length === 100 && searchRows()[0]?.textContent.includes("large-folder"), "Mixed search page missing");
    button("Select this page").click();
    await waitFor(() => button("Deselect this page"), "Select this page did not finish updating the mixed page");
    check(!searchCheckbox() && searchRows().slice(1).every(row => searchCheckbox(row)?.checked)
      && selectionCount() === "99 files selected", "Page selection included a folder or missed a file");
    // The first response is held; an empty superseding query must win and
    // the held response must never replace it.
    holdSearch = true;
    searchFor("file");
    await waitFor(() => document.querySelector("#search-input").value === "file", "Search query not submitted");
    searchFor("zzz-no-match");
    await waitFor(() => document.body.textContent.includes("No matching names"), "Superseding search state missing");
    resolveSearch();
    await pause(60);
    check(searchRows().length === 0 && document.body.textContent.includes("No matching names"), "Held search response replaced the current results");
    searchFor("file");
    await waitFor(() => searchRows().length === 100, "Bounded search page missing");
    check(searchNext(), "Search continuation missing");
    searchNext().click();
    await waitFor(() => searchRows().length > 0, "Second search page missing");
    searchFor("nested");
    await waitFor(() => searchRows().length === 37, "Byte-bounded search page missing");
    const nestedCount = searchRows().length;
    searchCheckbox().click();
    const firstNestedNames = searchRows().map(row => row.textContent);
    failSearch = true;
    searchNext().focus();
    await pressKey("Enter");
    await waitFor(() => button("Retry") && document.activeElement === button("Retry"), "Failed search page did not focus Retry");
    await pressKey("Enter");
    await waitFor(() => searchRows()[0]?.textContent.includes("nested-37"), "Short-page continuation skipped matches");
    check(document.activeElement === searchNext(), "Retried search page did not restore paging focus");
    check(calls.filter(call => call.command === "get_search_results").at(-1).args.skip === 37, "Short-page continuation used a fixed offset");
    check(!searchCheckbox().checked && selectionCount() === "1 file selected", "Paging lost or applied selection to the wrong row");
    searchCheckbox().click();
    const selectPage = button("Select this page");
    selectPage.focus();
    await pressKey("Enter");
    await waitFor(() => button("Deselect this page") === selectPage, "Keyboard page selection did not finish updating");
    check(document.activeElement === selectPage
      && searchRows().every(row => searchCheckbox(row)?.checked) && selectionCount() === "38 files selected",
    "Keyboard page selection did not handle the short page or preserve the earlier selection");
    await pressKey("Enter");
    await waitFor(() => button("Select this page") === selectPage, "Keyboard page deselection did not finish updating");
    check(document.activeElement === selectPage && searchRows().every(row => !searchCheckbox(row)?.checked)
      && selectionCount() === "1 file selected", "Deselecting the page changed the selection on another page");
    searchCheckbox().click();
    check(selectionCount() === "2 files selected", "Selection count did not include both pages");
    button("Previous").focus();
    await pressKey("Enter");
    await waitFor(() => searchRows()[0]?.textContent.includes("nested-0"), "Short-page Previous failed");
    check(document.activeElement === searchNext(), "First search page did not focus Next");
    check(JSON.stringify(searchRows().map(row => row.textContent)) === JSON.stringify(firstNestedNames), "Previous changed short-page boundaries");
    check(searchCheckbox().checked && selectionCount() === "2 files selected", "Previous lost cross-page selection");
    button("Clear selection").focus();
    await pressKey("Enter");
    check(!searchCheckbox().checked && !selectionCount() && document.activeElement.id === "search-input",
      "Keyboard clearing did not reset selection and restore focus");
    searchCheckbox().click();
    searchFor("zzz-no-match");
    await waitFor(() => document.body.textContent.includes("No matching names"), "Empty search state missing");
    failSearch = true;
    searchFor("file");
    await waitFor(() => button("Retry"), "Search failure not shown");
    button("Retry").click();
    await waitFor(() => searchRows().length === 100, "Search retry failed");
    malformedSearch = true;
    searchFor("nested");
    await waitFor(() => button("Retry"), "Malformed search response did not offer retry");
    check(searchRows().length === 0, "Malformed search response retained rows");
    button("Retry").click();
    await waitFor(() => searchRows().length === nestedCount, "Malformed search response did not recover");
    check(!searchCheckbox().checked && !selectionCount(), "Returning to an old query restored its selection");
    searchFor("zzz-no-match");
    await waitFor(() => document.body.textContent.includes("No matching names"), "Pre-delete empty state missing");
    searchFor("file");
    await waitFor(() => searchRows().length === 100, "Search results missing before delete");
    searchNext().click();
    await waitFor(() => searchRows()[0]?.textContent.includes(" file-100 "), "Second page missing before delete");
    // Keep " file-0 "/" file-1 " for the later confirmation and
    // partial-failure phases; delete another root file so the search row
    // disappears on the revision refresh.
    const target = searchRows().find(row => !row.textContent.includes("/large-folder/")
      && !row.textContent.includes(" file-0 ") && !row.textContent.includes(" file-1 "));
    searchCheckbox(target).click();
    check(selectionCount() === "1 file selected", "Search target could not be selected before deletion");
    const wholeSearchCalls = searchCalls().length;
    const wholeOpener = await showResultFolder(target);
    check(rows()[0].textContent.includes("fixture"), "Whole-scan result opened a different folder");
    button("Search").focus();
    await pressKey("Enter");
    await waitFor(() => document.activeElement === wholeOpener, "Returning via Search did not focus the original result");
    check(searchField().value === "file" && searchRows()[0].textContent.includes(" file-100 ")
      && searchCheckbox(target).checked && selectionCount() === "1 file selected"
      && searchCalls().length === wholeSearchCalls, "Returning from a whole-scan result lost its page or selection");
    const targetLabel = target.querySelector('[aria-label^="Delete "]').getAttribute("aria-label");
    const deletesBeforeSearch = calls.filter(call => call.command === "delete_item").length;
    const trigger = target.querySelector('[aria-label^="Delete "]');
    trigger.focus();
    check(document.activeElement === trigger, "Search delete trigger cannot receive focus");
    releaseDetail = null;
    holdDetail = true;
    const pendingConfirmation = pressKey("Enter");
    await waitFor(() => releaseDetail, "Delete detail request did not start");
    await waitFor(() => [...document.querySelectorAll('section[aria-label="Search"] input[type="checkbox"]')].every(input => input.disabled),
      "Search checkboxes stayed editable while confirmation loaded");
    const rescanTrigger = document.querySelector("#btn-rescan");
    rescanTrigger.focus();
    check(document.activeElement === rescanTrigger, "Focus did not move during the detail request");
    releaseDetail();
    await pendingConfirmation;
    await waitFor(() => button("NUKE IT"), "Keyboard did not open search confirmation");
    const dialog = document.querySelector("dialog");
    check(dialog?.matches(":modal"), "Confirmation is not a native modal dialog");
    check(document.getElementById(dialog.getAttribute("aria-labelledby"))?.textContent === "Delete Item?", "Dialog has no accessible name");
    check(document.activeElement === button("Cancel"), "Confirmation did not focus the safe Cancel action");
    document.querySelector("#btn-rescan").focus();
    check(dialog.contains(document.activeElement), "Background stole modal focus");
    for (const key of ["Tab", "Shift+Tab"]) {
      for (let index = 0; index < 4; index++) {
        const previousFocus = document.activeElement;
        await pressKey(key);
        check(dialog.contains(document.activeElement) && document.activeElement !== previousFocus,
          `${key} did not move focus within the confirmation`);
      }
    }
    await pressKey("Escape");
    await waitFor(() => !document.querySelector("dialog") && document.activeElement === trigger, "Escape did not cancel and restore trigger focus");
    check(calls.filter(call => call.command === "delete_item").length === deletesBeforeSearch, "Escape issued a delete");
    await pressKey("Enter");
    await waitFor(() => document.activeElement === button("Cancel"), "Reopened confirmation lost safe focus");
    await pressKey("Enter");
    await waitFor(() => !document.querySelector("dialog") && document.activeElement === trigger, "Cancel did not restore trigger focus");
    check(calls.filter(call => call.command === "delete_item").length === deletesBeforeSearch, "Default Enter issued a delete");
    trigger.click();
    await waitFor(() => button("NUKE IT"), "Search confirmation missing");
    button("NUKE IT").click();
    await waitFor(() => !document.querySelector(`[aria-label="${targetLabel}"]`), "Deleted search row survived revision refresh");
    await waitFor(() => searchRows()[0]?.textContent.includes(" file-0 "), "Deletion did not restart search pagination");
    check(calls.filter(call => call.command === "get_search_results").at(-1).args.skip === 0, "Revision refresh retained the old offset");
    check(!button("Previous"), "Previous remained enabled after revision reset");
    check(!searchCheckbox().checked && !selectionCount(), "Selection survived a deletion revision");
    check(calls.filter(call => call.command === "delete_item").length === deletesBeforeSearch + 1, "Search deletion count wrong");
    check(calls.filter(item => item.command === "run_scan").length === scanCount + 1, "Search browsing rescanned the phone");

    // Bulk save: the selection goes out as IDs only; the backend picks the folder.
    searchFor("file-21");
    await waitFor(() => searchRows().length === 11, "Bulk-save search results missing");
    check(!button("Save selected"), "Save selected offered with nothing selected");
    check(saveButtons(searchRows()).length === 11 && saveButtons(searchRows()).every(item => !item.disabled), "Normal search results lost their Save actions");
    searchRows().slice(2, 4).forEach(row => searchCheckbox(row).click());
    await waitFor(() => selectionCount() === "2 files selected" && button("Save selected"), "Save selected missing");
    button("Save selected").click();
    await waitFor(() => releaseExport && document.querySelector("dialog[open]")?.textContent.includes("File 1 of 2"), "Bulk save progress missing");
    const saveDialog = document.querySelector("dialog[open]");
    check(document.getElementById(saveDialog.getAttribute("aria-labelledby"))?.textContent.trim() === "Saving 2 files…",
      "Bulk save dialog has the wrong title");
    check(!button("Save selected") && !button("Delete selected"), "Selection actions stayed enabled during a save");
    releaseExport();
    releaseExport = null;
    await waitFor(() => !document.querySelector("dialog[open]")
      && document.querySelector("#toast-container").textContent.includes("Saved 2 files"), "Bulk save result missing");
    const saveCalls = calls.filter(call => call.command === "export_files");
    check(saveCalls.length === 1 && saveCalls[0].args.nodeIds.length === 2 && !calls.some(call => call.command === "export_file"),
      "Bulk save was not one ID-only request");
    check(selectionCount() === "2 files selected", "A save changed the selection");
    button("Clear selection").click();
    await waitFor(() => !selectionCount(), "Selection did not clear after the save");

    // Bulk delete: the selection is reviewed in one dialog and sent as IDs only.
    searchFor("file-21");
    await waitFor(() => searchRows().length === 11, "Bulk-delete search results missing");
    check(!button("Delete selected"), "Delete selected offered with nothing selected");
    const bulkRows = searchRows().slice(0, 2);
    const bulkLabels = bulkRows.map(row => row.querySelector('[aria-label^="Delete "]').getAttribute("aria-label"));
    bulkRows.forEach(row => searchCheckbox(row).click());
    await waitFor(() => selectionCount() === "2 files selected" && button("Delete selected"), "Delete selected missing");
    const bulkTrigger = button("Delete selected");
    bulkTrigger.click();
    await waitFor(() => button("NUKE 2 ITEMS"), "Bulk review dialog missing");
    const bulkDialog = document.querySelector("dialog[open]");
    check(document.getElementById(bulkDialog.getAttribute("aria-labelledby"))?.textContent.trim() === "Delete 2 items?",
      "Bulk review has the wrong title");
    check(bulkDialog.querySelectorAll('ul[aria-label="Items to delete"] li').length === 2, "Bulk review does not list every item");
    button("Cancel").click();
    await waitFor(() => !document.querySelector("dialog[open]") && document.activeElement === bulkTrigger, "Bulk review cancel did not restore focus");
    check(!calls.some(call => call.command === "delete_items"), "Cancelled bulk review issued a delete");
    const singleDeletes = calls.filter(call => call.command === "delete_item").length;
    bulkTrigger.click();
    await waitFor(() => button("NUKE 2 ITEMS"), "Bulk review did not reopen");
    button("NUKE 2 ITEMS").click();
    await waitFor(() => bulkLabels.every(label => !document.querySelector(`[aria-label="${label}"]`)), "Bulk-deleted rows survived the refresh");
    const bulkCall = calls.filter(call => call.command === "delete_items");
    check(bulkCall.length === 1 && bulkCall[0].args.nodeIds.length === 2
      && calls.filter(call => call.command === "delete_item").length === singleDeletes, "Bulk delete was not one ID-only request");
    await waitFor(() => !selectionCount() && !button("Delete selected"), "Selection survived the bulk deletion");

    // Archive: one review, then the backend copies, checks and deletes. Only
    // the files it reports as archived leave the results.
    await waitFor(() => searchRows().length >= 3, "Archive search results missing");
    const archiveRows = searchRows().slice(0, 3);
    const archiveLabels = archiveRows.map(row => row.querySelector('[aria-label^="Delete "]').getAttribute("aria-label"));
    archiveRows.forEach(row => searchCheckbox(row).click());
    await waitFor(() => selectionCount() === "3 files selected" && button("Archive selected"), "Archive selected missing");
    const deletesBeforeArchive = calls.filter(call => call.command === "delete_items" || call.command === "delete_item").length;
    button("Archive selected").click();
    await waitFor(() => button("ARCHIVE 3 FILES"), "Archive review dialog missing");
    const archiveDialog = document.querySelector("dialog[open]");
    check(document.getElementById(archiveDialog.getAttribute("aria-labelledby"))?.textContent.trim() === "Archive 3 files?"
      && archiveDialog.querySelectorAll('ul[aria-label="Files to archive"] li').length === 3, "Archive review is wrong");
    check(!calls.some(call => call.command === "archive_files"), "Archive started before it was confirmed");
    button("ARCHIVE 3 FILES").click();
    await waitFor(() => releaseArchive && document.querySelector("dialog[open]")?.textContent.includes("Archiving 3 files")
      && document.querySelector("dialog[open]").textContent.includes("Checking copies against the phone"), "Archive progress missing");
    check(!button("Archive selected") && !button("Storage map"), "Actions stayed enabled during the archive");
    releaseArchive();
    await waitFor(() => !document.querySelector("dialog[open]")
      && document.querySelector("#toast-container").textContent.includes("Archived 2 of 3 files")
      && document.querySelector("#toast-container").textContent.includes("1 kept on the phone"), "Archive report missing");
    await waitFor(() => archiveLabels.slice(0, 2).every(label => !document.querySelector(`[aria-label="${label}"]`))
      && document.querySelector(`[aria-label="${archiveLabels[2]}"]`), "Archived rows did not refresh");
    check(calls.filter(call => call.command === "delete_items" || call.command === "delete_item").length === deletesBeforeArchive,
      "The frontend deleted archived files itself");
    button("Storage map").click();
    await waitFor(() => rows().length === 129, "Map missing after search");

    // Safe to clear: matches are listed per rule with a reason, and a
    // selection goes through the same reviewed bulk delete as IDs only.
    button("Safe to clear").click();
    const cleanupGroups = () => [...document.querySelectorAll("[data-cleanup-rule]")];
    await waitFor(() => cleanupGroups().length === 2, "Clearable groups missing");
    check(cleanupGroups().map(group => group.dataset.cleanupRule).join() === "whatsapp_sent,trashed", "Empty rules were shown");
    check(cleanupGroups()[1].textContent.includes("Fixture reason for trashed") && cleanupGroups()[1].textContent.includes("2 items"),
      "Rule reason or count missing");
    check(!calls.some(call => call.command === "delete_items" && call.args.nodeIds.includes(1)), "Opening the view deleted something");
    const trashLabels = [...cleanupGroups()[1].querySelectorAll('[aria-label^="Delete "]')].map(item => item.getAttribute("aria-label"));
    [...cleanupGroups()[1].querySelectorAll("button")].find(item => item.textContent === "Select these").click();
    await waitFor(() => document.querySelector("#cleanup-selection-count")?.textContent === "2 items selected", "Rule selection missing");
    const deletesBeforeCleanup = calls.filter(call => call.command === "delete_items").length;
    button("Delete selected").click();
    await waitFor(() => button("NUKE 2 ITEMS"), "Cleanup review dialog missing");
    check(calls.filter(call => call.command === "delete_items").length === deletesBeforeCleanup, "Cleanup deleted before review");
    button("NUKE 2 ITEMS").click();
    await waitFor(() => trashLabels.every(label => !document.querySelector(`[aria-label="${label}"]`))
      && cleanupGroups().length === 2 && !document.querySelector("#cleanup-selection-count")?.textContent, "Cleanup list did not refresh after the delete");
    const cleanupDelete = calls.filter(call => call.command === "delete_items").at(-1);
    check(calls.filter(call => call.command === "delete_items").length === deletesBeforeCleanup + 1
      && cleanupDelete.args.nodeIds.length === 2, "Cleanup delete was not one ID-only request");
    // A matched file's link opens its folder (here the scan root) in the map.
    [...cleanupGroups()[1].querySelectorAll("button")].find(item => item.textContent === "Show folder").click();
    await waitFor(() => !cleanupGroups().length && rows().length === 129, "Show folder did not open the file's folder");

    // Duplicates: the phone compares, the list offers a copy to keep per set,
    // and the extra copies go through the same reviewed bulk delete as IDs.
    button("Duplicates").click();
    await waitFor(() => button("Find duplicates"), "Duplicate check intro missing");
    check(!calls.some(call => call.command === "find_duplicates"), "Opening the tab started a duplicate check");
    button("Find duplicates").click();
    await waitFor(() => document.querySelector("#duplicates-cancel")
      && document.body.textContent.includes("1 of 4 files · 25 B of 100 B read on the phone"), "Duplicate progress missing");
    check(!button("Storage map") && !button("↻ Rescan"), "Other actions stayed enabled during the duplicate check");
    document.querySelector("#duplicates-cancel").click();
    await waitFor(() => button("Find duplicates") && !document.querySelector("#duplicates-cancel"), "Cancelled check did not return to the intro");
    button("Find duplicates").click();
    await waitFor(() => releaseDuplicates, "Second duplicate check did not start");
    releaseDuplicates();
    const duplicateGroups = () => [...document.querySelectorAll(".duplicate-group")];
    await waitFor(() => duplicateGroups().length === 2, "Duplicate groups missing");
    check(document.body.textContent.includes("2 sets of identical files · 5 copies") && document.body.textContent.includes("1 changed since the scan"),
      "Duplicate summary is wrong");
    const keepRadios = group => [...group.querySelectorAll('input[type="radio"]')];
    check(keepRadios(duplicateGroups()[0])[0].checked && keepRadios(duplicateGroups()[0])[0].getAttribute("aria-label").includes("file-10"),
      "The oldest copy is not kept by default");
    const cleanupGroup = duplicateGroups()[1];
    check(cleanupGroup.textContent.includes("Every copy is in a Safe to clear location. Choose which copy to keep before deleting."),
      "All-cleanup warning missing");
    check(keepRadios(cleanupGroup).every(radio => !radio.checked) && cleanupGroup.querySelector('input[type="checkbox"]').disabled,
      "All-cleanup group was selectable without an explicit Keep choice");
    button("Select this page").click();
    await waitFor(() => duplicateGroups()[0].querySelector('input[type="checkbox"]').checked, "Select this page did not select the safe group");
    check(!cleanupGroup.querySelector('input[type="checkbox"]').checked
      && document.querySelector("#duplicates-selection").textContent.startsWith("2 extra copies selected"),
      "Select this page selected an all-cleanup group without a Keep choice");
    button("Deselect this page").click();
    await waitFor(() => !document.querySelector("#duplicates-delete"), "Deselect did not clear selection");
    check(!document.querySelector("#duplicates-delete"), "Delete offered before any set was chosen");
    keepRadios(duplicateGroups()[0])[2].click();
    duplicateGroups()[0].querySelector('input[type="checkbox"]').click();
    await waitFor(() => document.querySelector("#duplicates-delete")
      && document.querySelector("#duplicates-selection").textContent.startsWith("2 extra copies selected"), "Duplicate selection missing");
    releaseDetail = null;
    holdDetail = true;
    document.querySelector("#duplicates-delete").click();
    await waitFor(() => releaseDetail, "Duplicate detail request did not start");
    await waitFor(() => keepRadios(duplicateGroups()[0]).every(radio => radio.disabled),
      "Duplicate Keep radios stayed editable while confirmation loaded");
    check(duplicateGroups()[0].querySelector('input[type="checkbox"]').disabled,
      "Duplicate group checkbox stayed editable while confirmation loaded");
    keepRadios(duplicateGroups()[0])[1].click();
    check(keepRadios(duplicateGroups()[0])[2].checked, "Disabled Keep radio changed while confirmation loaded");
    releaseDetail();
    await waitFor(() => button("NUKE 2 ITEMS"), "Duplicate review dialog missing");
    const reviewed = [...document.querySelectorAll('dialog[open] ul[aria-label="Items to delete"] li')].map(item => item.textContent);
    check(reviewed.length === 2 && reviewed.some(text => text.includes("file-10")) && reviewed.some(text => text.includes("file-8"))
      && !reviewed.some(text => text.includes("file-9")), "Review lists the wrong copies");
    button("NUKE 2 ITEMS").click();
    await waitFor(() => duplicateGroups().length === 1 && document.body.textContent.includes("1 set of identical files"), "Deleted set survived the refresh");
    const duplicateDelete = calls.filter(call => call.command === "delete_items").at(-1).args.nodeIds;
    check(duplicateDelete.length === 2 && duplicateDelete.includes(10) && duplicateDelete.includes(12), "Duplicate delete sent the wrong IDs");
    // Show folder keeps the list, so coming back restores it as it was.
    [...duplicateGroups()[0].querySelectorAll("button")].find(item => item.textContent === "Show folder").click();
    await waitFor(() => rows().length === 129, "Show folder did not open the map");
    button("Duplicates").click();
    await waitFor(() => duplicateGroups().length === 1, "Duplicate list did not survive a trip to the map");
    const remainingCleanup = duplicateGroups()[0];
    const selectPageButton = () => [...document.querySelectorAll("button")].find(item => item.textContent.trim() === "Select this page");
    check(selectPageButton()?.disabled && remainingCleanup.querySelector('input[type="checkbox"]').disabled,
      "All-cleanup group became selectable with no explicit Keep choice");
    keepRadios(remainingCleanup)[0].click();
    await waitFor(() => !remainingCleanup.querySelector('input[type="checkbox"]').disabled && !selectPageButton()?.disabled,
      "Explicit Keep choice did not unlock the all-cleanup group");
    check(remainingCleanup.textContent.includes("Safe to clear may remove your selected copy later."),
      "All-cleanup reminder missing after choosing Keep");
    button("Storage map").click();
    await waitFor(() => rows().length === 129, "Map missing after duplicates");

    zoomFolder();
    await waitFor(() => button("← Back to Root"), "Zoom navigation missing");
    button("← Back to Root").click();
    await waitFor(() => rows()[0]?.textContent.includes("fixture") && !button("← Back to Root"), "Root did not reload");
    // Folder expansion persists across zoom. Close it to isolate the late
    // root-view response from an independent, valid child-directory query.
    const folder = rows().find(item => item.textContent.includes("large-folder"));
    if (folder.querySelector('[aria-expanded="true"]')) folder.querySelector('[aria-expanded]').click();
    await pause(350);
    check(rows().length === 129 && !button("← Back to Root"), "Late zoom replaced root view");
    await waitFor(() => [...document.querySelectorAll("svg text")].some(item => item.textContent === "Other"), "Other tile missing");
    const before = calls.filter(item => item.command === "get_scan_view").length;
    const other = [...document.querySelectorAll("svg text")].find(item => item.textContent === "Other");
    other.dispatchEvent(new MouseEvent("click", { bubbles: true }));
    await pause(30);
    check(calls.filter(item => item.command === "get_scan_view").length === before, "Other tile zoomed");

    const mapFolder = document.querySelector('svg [role="button"][aria-label^="large-folder"]');
    check(mapFolder, "Storage map folder is not keyboard accessible");
    mapFolder.focus();
    check(document.activeElement === mapFolder, "Storage map folder did not receive focus");
    await pressKey("Enter");
    await waitFor(() => button("← Back to Root") && rows().length === 129, "Keyboard map zoom failed");
    await waitFor(() => document.querySelector('svg [role="button"]'), "Zoomed map did not render");
    const mapToggle = button("Hide map");
    const mapPanel = document.getElementById(mapToggle.getAttribute("aria-controls"));
    check(mapPanel && !mapPanel.hidden && mapToggle.getAttribute("aria-expanded") === "true",
      "Toggle does not announce the visible map");
    const zoomedViewport = document.querySelector('[aria-label="Files and folders"]');
    const shownBounds = zoomedViewport.getBoundingClientRect();
    const zoomedRoot = zoomedViewport.querySelector('[role="treeitem"][aria-level="1"]');
    const zoomQueries = calls.filter(call => call.command === "get_scan_view").length;
    button("Duplicates").focus();
    await pressKey("Tab");
    check(document.activeElement === mapToggle, "Map toggle is missing from the keyboard tab order");
    await pressKey("Enter");
    await waitFor(() => mapPanel.hidden && button("Show map") === mapToggle, "Keyboard did not hide the map");
    const hiddenBounds = zoomedViewport.getBoundingClientRect();
    check(mapToggle.getAttribute("aria-expanded") === "false" && !mapPanel.querySelector("svg"),
      "Hidden map did not clear its tiles or announce its state");
    check(document.activeElement === mapToggle, "Hiding the map lost toggle focus");
    check(hiddenBounds.width > shownBounds.width || hiddenBounds.height > shownBounds.height,
      `Hiding the map did not grow the file pane: ${shownBounds.width}×${shownBounds.height} to ${hiddenBounds.width}×${hiddenBounds.height}`);
    await pressKey("Enter");
    await waitFor(() => !mapPanel.hidden && mapPanel.querySelector('svg [role="button"]'), "Keyboard did not restore the map");
    check(document.activeElement === mapToggle && mapToggle.getAttribute("aria-expanded") === "true",
      "Restoring the map lost focus or did not announce the visible state");
    check(zoomedViewport.querySelector('[role="treeitem"][aria-level="1"]') === zoomedRoot
      && zoomedRoot.getAttribute("aria-expanded") === "true" && rows().length === 129
      && calls.filter(call => call.command === "get_scan_view").length === zoomQueries,
    "Toggling the map reset the current folder or its expanded rows");
    // On slow runners large-folder's rows arrive after the root's (#300); make that happen here too.
    delayedZoom = true;
    button("← Back to Root").click();
    await waitFor(() => !button("← Back to Root") && rows().some(row => row.textContent.includes("large-folder")), "Map zoom did not return to root");

    // Sort and age filter: sent as options, saved, and an empty match is explained.
    const fileViewControl = text => document.getElementById([...document.querySelectorAll("label")].find(label => label.textContent === text)?.htmlFor);
    const chooseFileView = (select, value) => {
      Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value").set.call(select, value);
      select.dispatchEvent(new Event("change", { bubbles: true }));
    };
    const fileSortSelect = fileViewControl("Sort files by");
    const fileAgeSelect = fileViewControl("Show files by age");
    check(fileSortSelect?.value === "size" && fileAgeSelect?.value === "", "File view controls missing or not at their defaults");
    check(/large-folder · .* · newest change Nov 1[45], 2023$/.test(document.querySelector('[data-tree-node="1"]')?.getAttribute("aria-label") ?? ""),
      "Folder row does not announce its newest change");
    check([...document.querySelectorAll('[data-tree-node="1"] span')].some(span => /^Nov 1[45], 2023$/.test(span.textContent)),
      "Folder row does not show its newest change");
    const fileViewCalls = () => calls.filter(call => call.command === "get_scan_view");
    // large-folder stays expanded after the zoom; count once its rows arrived.
    await waitFor(() => document.querySelector('[data-tree-node="1"]')?.getAttribute("aria-expanded") === "true"
      && !document.querySelector('[aria-busy="true"]') && rows().length === 257, () => `Root rows did not settle: ${rows().length}`);
    const rowsBeforeFileView = rows().length;
    check(fileViewCalls().at(-1).args.options === null, "The default view sent options");
    chooseFileView(fileSortSelect, "name");
    await waitFor(() => fileViewCalls().at(-1).args.options?.sort === "name", "Sorting by name was not requested");
    chooseFileView(fileAgeSelect, "365");
    await waitFor(() => document.body.textContent.includes("Nothing in this folder matches the age filter."), "Empty age filter is not explained");
    check(JSON.stringify(fileViewCalls().at(-1).args.options) === JSON.stringify({ sort: "name", older_than_days: 365 }), "Age filter options wrong");
    check(localStorage.getItem("socketsweep.fileView.v1") === JSON.stringify({ sort: "name", olderThanDays: 365 }), "File view choice was not saved");
    chooseFileView(fileAgeSelect, "");
    await waitFor(() => !document.body.textContent.includes("Nothing in this folder matches the age filter.")
      && JSON.stringify(fileViewCalls().at(-1).args.options) === JSON.stringify({ sort: "name", older_than_days: null }), "Clearing the age filter was not requested");
    chooseFileView(fileSortSelect, "size");
    await waitFor(() => rows().length === rowsBeforeFileView && fileViewCalls().at(-1).args.options === null,
      () => `Default file view did not come back: ${rows().length} of ${rowsBeforeFileView} rows, last options ${JSON.stringify(fileViewCalls().at(-1).args.options)}`, 8000);
    // Two quick changes: the filtered reply arrives last, but the latest choice wins.
    delayedFilteredView = true;
    chooseFileView(fileAgeSelect, "365");
    chooseFileView(fileAgeSelect, "");
    await pause(600);
    check(!delayedFilteredView, "The filtered view was never requested");
    check(rows().length === rowsBeforeFileView && !document.body.textContent.includes("Nothing in this folder matches the age filter."),
      "A late reply for an earlier file view replaced the current one");
    check(localStorage.getItem("socketsweep.fileView.v1") === JSON.stringify({ sort: "size", olderThanDays: null }), "Default choice was not saved");

    for (const invalidPath of ["object", "outside"]) {
      badDetail = invalidPath;
      const toastsBeforeBadDetail = new Set(document.querySelectorAll("#toast-container > div"));
      const deletesBeforeBadDetail = calls.filter(call => call.command === "delete_item").length;
      document.querySelector('[aria-label="Delete  file-0 "]').click();
      await waitFor(() => !document.querySelector("#btn-rescan") || button("NUKE IT") || [...document.querySelectorAll('#toast-container [role="alert"]')].some(toast =>
        !toastsBeforeBadDetail.has(toast) && toast.textContent.includes("Scan node response does not match this scan")), "Malformed confirmation was not reported");
      check(document.querySelector("#btn-rescan") && !button("NUKE IT"), "Malformed confirmation crashed results or opened a delete dialog");
      check(calls.filter(call => call.command === "delete_item").length === deletesBeforeBadDetail, "Malformed confirmation issued a delete");
    }

    document.querySelector('[aria-label="Delete  file-0 "]').click();
    document.querySelector("#btn-rescan").click();
    await waitFor(() => rows().length === 129, "Rescan did not reload");
    await waitFor(() => document.querySelector("#scan-history")?.textContent.includes("No change since"), "Unchanged comparison missing after rescan");
    await pause(350);
    check(!button("NUKE IT"), "Old confirmation survived rescan");
    button("Largest files").click();
    await waitFor(() => largestRows().length === 25, "Largest files missing before delete");
    check(saveButtons(largestRows()).length === 25 && saveButtons(largestRows()).every(item => !item.disabled), "Normal largest files lost their Save actions");
    document.querySelector('[aria-label="Delete  file-0 "]').click();
    await waitFor(() => button("NUKE IT"), "Confirmation missing");
    check(document.body.textContent.includes("/fixture/ file-0 "), "Exact confirmation path missing");
    button("NUKE IT").click();
    await waitFor(() => largestRows().length === 25 && !document.querySelector('[aria-label="Delete  file-0 "]'), "Deleted largest row survived revision refresh");
    const historyLine = () => document.querySelector("#scan-history")?.textContent ?? "";
    await waitFor(() => historyLine().includes("Since the previous scan"), "Deletion delta comparison missing");
    check(historyLine().includes("-1 files"), "Deletion did not change the comparison delta");
    button("Storage map").click();
    await waitFor(() => rows().length === 129 && !document.querySelector('[aria-label="Delete  file-0 "]'), "Deleted map row survived revision refresh");
    check(calls.some(item => item.command === "delete_item" && item.args.nodeId === 2 && !("path" in item.args)), "ID-only delete was not invoked");

    button("Largest files").click();
    await waitFor(() => largestRows().length === 25, "Largest files did not refresh after deletion");
    check(!largestRows().some(row => row.textContent.includes("/fixture/ file-0 ")), "Deleted largest file survived revision");
    button("File types").click();
    await waitFor(typesReady, "File types did not refresh after deletion");
    checkTypes(735);
    const filteredPanel = () => document.querySelector('section[aria-label="Files by type"]');
    const typeButton = kind => typesPanel()?.querySelector(`[data-kind="${kind}"] button`);
    const categoryQuery = () => calls.filter(call => call.command === "get_search_results" && call.args.fileType).at(-1).args;
    typeButton("no_extension").focus();
    await pressKey("Enter");
    await waitFor(() => searchRows().length === 37, "File-type drilldown did not open from the keyboard");
    check(filteredPanel().querySelector("h2").textContent === "No extension" && document.activeElement === button("Clear filter"),
      "File-type filter or keyboard focus missing");
    check(categoryQuery().skip === 0 && categoryQuery().fileType === "no_extension" && categoryQuery().folderId === null,
      "File-type drilldown sent the wrong first-page filter");
    holdSearch = true;
    resolveSearch = undefined;
    button("Next").focus();
    await pressKey("Enter");
    await waitFor(() => resolveSearch && categoryQuery().skip === 37, "File-type continuation skipped the short first page");
    button("Clear filter").focus();
    await pressKey("Enter");
    await waitFor(typesReady, "Keyboard did not clear the file-type filter");
    check(document.activeElement === typeButton("no_extension"), "Clearing the filter did not restore category focus");
    typeButton("images").click();
    await waitFor(() => filteredPanel()?.textContent.includes("No files of this type"), "Empty category did not render");
    resolveSearch();
    resolveSearch = undefined;
    await pause(30);
    check(searchRows().length === 0 && categoryQuery().fileType === "images" && categoryQuery().skip === 0,
      "A late category page crossed filters");
    check(document.activeElement === button("Clear filter"), "A late category page took focus from the new filter");
    button("Clear filter").click();
    await waitFor(typesReady, "File-type summary did not return");
    typeButton("no_extension").click();
    await waitFor(() => searchRows().length === 37 && categoryQuery().skip === 0, "Reopened category retained an old offset");
    failSearch = true;
    button("Next").focus();
    await pressKey("Enter");
    await waitFor(() => button("Retry") && document.activeElement === button("Retry"), "Failed category page did not focus Retry");
    await pressKey("Enter");
    await waitFor(() => searchRows()[0]?.textContent.includes(" file-38 ") && categoryQuery().skip === 37, "Second category page lost its first match");
    check(document.activeElement === button("Next"), "Retried category page did not restore paging focus");
    const revisionBeforeCategoryDelete = revision;
    filteredPanel().querySelector('[aria-label="Delete  file-38 "]').click();
    await waitFor(() => button("NUKE IT"), "Category file did not open the existing confirmation");
    button("NUKE IT").click();
    await waitFor(() => searchRows()[0]?.textContent.includes(" file-1 ")
      && categoryQuery().revision === revisionBeforeCategoryDelete + 1 && categoryQuery().skip === 0,
    "Category deletion did not refresh the filter at the new revision");
    check(calls.filter(call => call.command === "delete_item").at(-1).args.nodeId === 40,
      "Category deletion did not use the selected node ID");
    button("Clear filter").click();
    await waitFor(typesReady, "File type totals did not refresh after category deletion");
    checkTypes(734);
    button("Package folders").click();
    await waitFor(() => appRows().length === 100, "Package view missing after deletion");
    check(appQuery().revision === revision && appId() === "com.fixture001",
      "Package query used a stale revision or ordering after deletion");
    button("Largest files").click();
    await waitFor(() => largestRows().length === 25, "Largest files missing after type refresh");
    const nested = largestRows().find(row => row.textContent.includes("/large-folder/"));
    if (nested) nested.querySelector("button").click(); else button("Storage map").click();
    await waitFor(() => rows().length > 0, "Map missing after largest-files navigation");
    if (button("← Back to Root")) { button("← Back to Root").click(); await waitFor(() => rows()[0]?.textContent.includes("fixture"), "Root missing"); }
    zoomFolder();
    await waitFor(() => rows().some(item => item.textContent.includes("nested-0")), "Nested directory missing");
    button("Next").click();
    await waitFor(() => rows().length === 73, "Nested final page missing");
    button("← Back to Root").click();
    await waitFor(() => document.querySelector('[aria-label="Delete  file-1 "]'), "Root after zoom missing");
    failDelete = true;
    document.querySelector('[aria-label="Delete  file-1 "]').click();
    await waitFor(() => button("NUKE IT"), "Second confirmation missing");
    button("NUKE IT").click();
    await waitFor(() => document.querySelector("#btn-connect") && !document.querySelector("#btn-connect").disabled, "Partial failure did not clear results");
    check(rows().length === 0, "Invalid snapshot remained visible");
    // Setup refreshes discovery after stopping; it must not replace the stop
    // as the final operation with device-side/session authority.
    check(calls.filter(call => call.command !== "list_devices").at(-1).command === "stop_daemon", "Partial failure did not stop session");

    failDelete = false;
    readOnly = true;
    coverageErrors = 2;
    coverageSkipped = 3;
    unreadableDirectories = { paths: [`${scanRoot}/large-folder`], omitted: 0 };
    document.querySelector("#btn-connect").click();
    await waitFor(() => rows().length === 129, "Read-only page missing");
    check(fileLabel("file\\r\\nbreak")?.clientHeight === lineHeight, "Line breaks split a file label across rows");
    check(document.body.textContent.includes("Deletion disabled"), "Read-only banner missing");
    const unreadablePaths = document.querySelector('[aria-label="Unreadable folder paths"]');
    const unreadableDetails = unreadablePaths?.closest("details");
    check(unreadableDetails && !unreadableDetails.open, "Unreadable paths should start collapsed");
    const unreadableSummary = unreadableDetails.querySelector("summary");
    check(unreadableSummary.textContent.includes("1 folder could not be read"), "Unreadable folder count missing");
    unreadableSummary.click();
    await waitFor(() => unreadableDetails.open, "Unreadable paths did not expand");
    check(unreadablePaths.textContent === unreadableDirectories.paths[0]
      && !unreadablePaths.querySelector("a, button"), "Unreadable paths or actions are incorrect");
    unreadableSummary.click();
    await waitFor(() => document.querySelector("#scan-history")?.textContent.includes("comparison unavailable"), "Partial scan claimed a history comparison");
    check(!document.querySelector('[aria-label^="Delete "]'), "Read-only deletion enabled");
    check(saveButtons(rows()).length === 0, "Read-only file tree offered Save");
    // A file row has no actions left here, so Tab leaves it and hovering must
    // not swap its date and size bar for an empty space (App.css).
    const readOnlyItem = fileLabel(whitespaceName).closest('[role="treeitem"]');
    readOnlyItem.focus();
    await waitFor(() => readOnlyItem.tabIndex === 0, "Read-only file row did not become the tab stop");
    check(!readOnlyItem.querySelector(".has-actions") && rows()[0].matches(".has-actions"), "Rows are marked wrongly as having actions");
    await pressKey("Tab");
    await waitFor(() => !readOnlyItem.contains(document.activeElement), "Tab stopped inside a read-only file row");
    button("Package folders").click();
    await waitFor(() => appRows().length === 100, "Read-only package view missing");
    check(appsPanel().textContent.includes("2 access errors") && !appsPanel().querySelector('[aria-label^="Delete "]'),
      "Read-only package coverage or controls are incorrect");
    button("Largest files").click();
    await waitFor(() => largestRows().length === 25, "Read-only largest files missing");
    check([...document.querySelectorAll('.largest-file-row button[aria-label^="Delete "]')].every(item => item.disabled), "Read-only largest deletion enabled");
    check(saveButtons(largestRows()).length === 0, "Read-only largest files offered Save");
    button("Search").click();
    await waitFor(() => document.querySelector("#search-input"), "Read-only search controls missing");
    searchFor("file");
    await waitFor(() => searchRows().length > 0, "Read-only search results missing");
    check(searchRows().length > 0 && [...document.querySelectorAll('.search-result-row button[aria-label^="Delete "]')].every(item => item.disabled), "Read-only search deletion enabled");
    check(saveButtons(searchRows()).length === 0, "Read-only search results offered Save");
    button("Storage map").click();
    await waitFor(() => rows().length === 129, "Read-only map missing after search");
    button("File types").click();
    await waitFor(typesReady, "Read-only file types missing");
    checkTypes(736);
    check(typesPanel().textContent.includes("2 access errors") && typesPanel().textContent.includes("3 excluded or duplicate entries") && typesPanel().textContent.includes("/fixture"), "File-type coverage context missing");
    typeButton("no_extension").click();
    await waitFor(() => searchRows().length === 37, "Read-only category results missing");
    check(searchRows().every(row => row.querySelector('[aria-label^="Delete "]').disabled), "Read-only category deletion enabled");
    check(saveButtons(searchRows()).length === 0, "Read-only category results offered Save");
    button("Storage map").click();
    await waitFor(() => rows().length === 129, "Read-only map missing");
    const previousAcknowledgements = () => (document.body.textContent.match(/Daemon acknowledged shutdown\./g) ?? []).length;
    document.querySelector("#btn-disconnect").click();
    await waitFor(() => document.querySelector("#btn-connect") && !document.querySelector("#btn-connect").disabled, "Acknowledged stop did not release the UI");
    check(previousAcknowledgements() === 1, "Acknowledged stop was not reported accurately");
    for (const outcome of ["unreachable", "invalid", "error-status", "wrong-ack"]) {
      stopOutcome = outcome;
      document.querySelector("#btn-connect").click();
      await waitFor(() => rows().length === 129, "Reconnect after stop failed");
      const warnings = (document.body.textContent.match(/daemon shutdown could not be confirmed:/g) ?? []).length;
      const priorStops = calls.filter(item => item.command === "stop_daemon").length;
      const disconnect = document.querySelector("#btn-disconnect");
      disconnect.click();
      disconnect.click();
      await waitFor(() => disconnect.disabled && document.querySelector("#btn-rescan").disabled, "Stop allowed overlapping actions");
      await waitFor(() => document.querySelector("#btn-connect") && !document.querySelector("#btn-connect").disabled, "Unconfirmed stop did not release the UI");
      check(previousAcknowledgements() === 1, "Unconfirmed stop was reported as acknowledged");
      check((document.body.textContent.match(/daemon shutdown could not be confirmed:/g) ?? []).length === warnings + 1, "Missing unconfirmed-stop warning");
      check(calls.filter(item => item.command === "stop_daemon").length === priorStops + 1, "Duplicate stop request");
      check(rows().length === 0, "Unconfirmed stop retained scan results");
    }
    check(!document.body.textContent.includes("Daemon successfully shut down.") && !document.body.textContent.includes("Daemon was already stopped."), "Unsupported shutdown claim survived");
    await waitFor(() => !document.querySelector("#btn-refresh-devices").disabled, "Post-stop device refresh did not finish");
    check(picker().value === "phone-two", "Stop forgot the selected phone");
    const previousGeneration = scope().generation;
    readOnly = false;
    coverageErrors = 0;
    coverageSkipped = 0;
    unreadableDirectories = undefined;
    stopOutcome = "acknowledged";
    selectDevice("phone-one");
    await waitFor(() => picker().value === "phone-one" && document.querySelector("#btn-connect:enabled"),
      "Connect did not become ready for phone-one");
    document.querySelector("#btn-connect").click();
    await waitFor(() => rows().length === 129, "Explicit device switch did not scan");
    check(saveButtons(rows()).length === rows().filter(row => row.textContent.includes("file")).length, "Normal file tree lost its Save actions");
    check(activeDevice === "phone-one" && scope().generation !== previousGeneration && document.querySelector("#connected-device").textContent.includes("phone-one"), "Device switch reused old results/identity");
    await waitFor(() => document.querySelector("#scan-history")?.textContent.includes("No previous comparable scan"), "Cross-device comparison reused another device's baseline");
    check(!button("NUKE IT"), "Device switch retained a destructive confirmation");
    check(!document.querySelector('[aria-label="Unreadable folder paths"]'), "Device switch retained prior scan diagnostics");
    const deleteCallsBeforeSwitch = calls.filter(call => call.command === "delete_item").length;
    document.querySelector('[aria-label="Delete  file-0 "]').click();
    await waitFor(() => button("NUKE IT"), "Cross-device confirmation fixture did not open");
    document.querySelector("#btn-disconnect").click();
    await waitFor(() => document.querySelector("#btn-connect") && !document.querySelector("#btn-connect").disabled, "Stop with a pending confirmation did not finish");
    check(!button("NUKE IT") && picker().value === "phone-one", "Stop retained confirmation or forgot selection");
    selectDevice("phone-two");
    await waitFor(() => picker().value === "phone-two" && document.querySelector("#btn-connect:enabled"),
      "Connect did not become ready for phone-two");
    document.querySelector("#btn-connect").click();
    await waitFor(() => rows().length === 129, "Switch back to the second phone failed");
    check(activeDevice === "phone-two" && !button("NUKE IT") && calls.filter(call => call.command === "delete_item").length === deleteCallsBeforeSwitch, "An old confirmation crossed device sessions");
    const toast = document.querySelector("#toast-container > div:last-child");
    check(toast, "No toast for dismissal integration");
    toast.click();
    await waitFor(() => !toast.isConnected, "App did not remove the dismissed toast");

    button("Search").click();
    await waitFor(searchField, "Search unavailable before testing a deletion while browsing");
    searchFor("file");
    await waitFor(() => searchNext(), "Search paging unavailable before testing a deletion while browsing");
    searchNext().click();
    await waitFor(() => searchRows()[0]?.textContent.includes(" file-100 "), "Second search page missing before map deletion");
    searchCheckbox().click();
    const searchesBeforeMapDelete = searchCalls().length;
    await showResultFolder(searchRows()[0]);
    const mapDelete = document.querySelector('section[aria-label="Files and folders"] [aria-label="Delete  file-0 "]');
    check(mapDelete, "Map deletion target missing");
    mapDelete.click();
    await waitFor(() => button("NUKE IT"), "Map deletion confirmation missing");
    const beforeMapDelete = revision;
    button("NUKE IT").click();
    await waitFor(() => revision === beforeMapDelete + 1 && !document.querySelector("dialog") && searchBackButton(),
      "Map deletion did not finish");
    check(searchCalls().length === searchesBeforeMapDelete, "A hidden search fetched results during map deletion");
    searchBackButton().focus();
    await pressKey("Enter");
    await waitFor(() => searchRows()[0]?.textContent.includes(" file-1 "), "Returning after a deletion did not refresh search page one");
    check(searchField().value === "file" && !selectionCount() && !button("Previous") && searchCalls().at(-1).args.skip === 0
      && searchCalls().at(-1).args.revision === revision && document.activeElement === searchField(),
    "Returning after a deletion retained a stale selection, page, or focus");
    await showResultFolder(searchRows()[0]);
    emptyScan = true;
    document.querySelector("#btn-rescan").click();
    await waitFor(() => rows().length === 1, "Empty scan missing");
    check(!searchBackButton() && !searchField(), "A fresh scan kept the prior search");
    button("File types").click();
    await waitFor(typesReady, "Empty file-type summary missing");
    checkTypes(0);
    check(typesPanel().textContent.includes("No counted files") && !typesPanel().textContent.includes("NaN") && !typesPanel().textContent.includes("Infinity"), "Empty file-type view is misleading");
    failView = true;
    await activate(button("Storage map"));
    await waitFor(() => button("Retry"), "Empty-directory query error missing");
    await activate(button("Retry"));
    await waitFor(() => rows().length === 1 && document.activeElement?.dataset.treeNode === "0",
      "Empty-directory retry did not focus its row without paging controls");
    button("Package folders").click();
    await waitFor(() => appsPanel()?.textContent.includes("No package folders were recognized"),
      "Empty package view did not retain unknown-coverage wording");
    check(appRows().length === 0 && appsPanel().textContent.includes("Full app totals remain unknown"),
      "Empty package view claimed complete app usage");
    // Exercise the actual App callbacks: duplicate/sibling actions must not
    // queue behind a rescan, and its guard must release on every outcome.
    for (const outcome of ["failure", "cancel"]) {
      const scansBefore = calls.filter(call => call.command === "run_scan").length;
      const stopsBefore = calls.filter(call => call.command === "stop_daemon").length;
      const discoveriesBefore = calls.filter(call => call.command === "list_devices").length;
      const rescanButton = document.querySelector("#btn-rescan");
      const stopButton = document.querySelector("#btn-disconnect");
      if (outcome === "failure") failScan = true; else holdScan = true;
      rescanButton.click();
      rescanButton.click();
      stopButton.click();
      check(calls.filter(call => call.command === "run_scan").length === scansBefore + 1, "Duplicate failed/pending rescan queued another scan");
      check(calls.filter(call => call.command === "stop_daemon").length === stopsBefore, "Disconnect competed with a pending rescan");
      if (outcome === "cancel") {
        await waitFor(() => heldScan && button("Cancel scan"), "Pending rescan cannot be cancelled");
        const pendingId = heldScan.scanId;
        button("Cancel scan").click();
        check(calls.some(call => call.command === "cancel_scan" && call.args.scanId === pendingId), "Rescan cancellation was not sent");
      }
      await waitFor(() => document.querySelector("#btn-connect") && !document.querySelector("#btn-connect").disabled, "Failed/cancelled rescan did not return to ready setup");
      check(rows().length === 0, "Failed/cancelled rescan retained old results");
      const failurePanel = document.querySelector("#last-scan-error");
      if (outcome === "failure") {
        check(failurePanel?.getAttribute("role") === "alert" && failurePanel.textContent.includes("Fixture rescan failure"),
          "Failed rescan reason did not stay visible on setup");
        document.querySelector("#btn-dismiss-error").click();
        await waitFor(() => !document.querySelector("#last-scan-error"), "Failed-scan reason could not be dismissed");
      } else {
        check(!failurePanel, "Cancelled rescan was reported as a failure");
      }
      check(calls.filter(call => call.command === "stop_daemon").length === stopsBefore + 1, "Rescan failure did not clean up exactly once");
      // Returning to setup starts device discovery, which disables Connect until
      // it settles. The first setup frame can still show the old enabled state,
      // so wait for that discovery itself before clicking.
      await waitFor(() => calls.filter(call => call.command === "list_devices").length > discoveriesBefore &&
        !document.querySelector("#btn-refresh-devices").disabled && !document.querySelector("#btn-connect").disabled,
        "Setup did not finish device discovery after the failed/cancelled rescan", 10000);
      document.querySelector("#btn-connect").click();
      await waitFor(() => rows().length === 1, "Rescan guard remained held after failure/cancellation", 10000);
      check(calls.filter(call => call.command === "run_scan").length === scansBefore + 2, "Recovery did not start exactly one fresh scan");
    }
    // A deep scan root keeps the catalog consistent without inventing parent IDs.
    emptyScan = false;
    scanRoot = "/" + Array.from({ length: 29 }, (_, index) => `directory-${index}-${"d".repeat(60)}`).join("/") + "/fixture";
    document.querySelector("#btn-rescan").click();
    await waitFor(() => rows().length === 129, "Deep-root scan did not render");
    const deletesBeforeLongPath = calls.filter(call => call.command === "delete_item").length;
    document.querySelector('[aria-label="Delete  file-0 "]').click();
    await waitFor(() => button("NUKE IT"), "Long-path confirmation missing");
    const fullPath = `${scanRoot}/ file-0 `;
    const longPath = [...document.querySelectorAll("p")].find(item => item.textContent === fullPath);
    check(longPath, "Confirmation truncated or changed the long path");
    for (const action of [button("Cancel"), button("NUKE IT")]) {
      const bounds = action.getBoundingClientRect();
      check(bounds.top >= 0 && bounds.bottom <= innerHeight && bounds.left >= 0 && bounds.right <= innerWidth,
        `Long-path action outside viewport: ${bounds.top}..${bounds.bottom} of ${innerHeight}`);
      const hit = document.elementFromPoint((bounds.left + bounds.right) / 2, (bounds.top + bounds.bottom) / 2);
      check(action === hit || action.contains(hit), "Long-path action is obscured");
    }
    check(longPath.scrollHeight > longPath.clientHeight, "Long path has no scrollable area");
    check(longPath.tabIndex === 0, "Long path cannot be reached by keyboard");
    longPath.focus();
    check(document.activeElement === longPath, "Long path cannot receive keyboard focus");
    longPath.scrollTop = longPath.scrollHeight;
    check(longPath.scrollTop > 0, "Long path cannot be scrolled");
    const lastCharacter = document.createRange();
    lastCharacter.setStart(longPath.firstChild, fullPath.length - 1);
    lastCharacter.setEnd(longPath.firstChild, fullPath.length);
    const lastBounds = lastCharacter.getBoundingClientRect();
    const pathBounds = longPath.getBoundingClientRect();
    check(lastBounds.top >= pathBounds.top && lastBounds.bottom <= pathBounds.bottom, "End of long path is unreachable");
    button("Cancel").click();
    await waitFor(() => !button("NUKE IT"), "Long-path confirmation did not cancel");
    check(calls.filter(call => call.command === "delete_item").length === deletesBeforeLongPath, "Long-path cancellation issued a delete");
    // Paging bounds each directory, while expanded siblings can accumulate.
    wideFolders = true;
    scanRoot = "/fixture";
    const viewportSettled = () => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    document.querySelector("#btn-rescan").click();
    await waitFor(() => rows().length === 129 && document.querySelector('[aria-label="Delete wide-128"]'),
      "Wide-folder baseline did not load");
    const expanders = () => [...document.querySelectorAll('.file-row button[aria-expanded]')].slice(1);
    check(expanders().length === 128, "Wide-folder baseline lost directory entries");
    const expansionStarted = performance.now();
    for (const toggle of expanders()) toggle.click();
    const logicalRows = () => Number(document.querySelector('[role="tree"]').dataset.logicalRows);
    await waitFor(() => logicalRows() === 1 + 128 + 128 * 128, "Expanded folders omitted logical entries", 10000);
    await viewportSettled();
    const expansionMs = performance.now() - expansionStarted;
    const mountedRows = rows().length;
    check(mountedRows < 100, `Expanded tree mounted ${mountedRows} rows`);
    const focused = document.querySelector('[aria-label="Delete entry-1-0"]');
    focused.focus();
    check(document.activeElement === focused, "Expanded file action could not receive keyboard focus");
    const viewport = focused.closest("section");
    const scrollStarted = performance.now();
    viewport.scrollTop = viewport.scrollHeight;
    await viewportSettled();
    const scrollMs = performance.now() - scrollStarted;
    check(viewport.scrollTop > 0 && document.activeElement === focused, "Expanded-tree scrolling dropped keyboard focus");
    await waitFor(() => document.querySelector('[aria-label="Delete entry-128-127"]'), "Final virtual entry missing");
    check(rows().length < 100, "Scrolling grew the mounted-row bound");
    const last = document.querySelector('[aria-label="Delete entry-128-127"]');
    last.focus();
    await viewportSettled();
    check(document.activeElement === last, "Final expanded entry could not receive keyboard focus");
    const finalRowBounds = last.getBoundingClientRect();
    const viewportBounds = viewport.getBoundingClientRect();
    check(finalRowBounds.top >= viewportBounds.top && finalRowBounds.bottom <= viewportBounds.bottom,
      "Final expanded entry could not be scrolled into view");
    const wideMapToggle = button("Hide map");
    wideMapToggle.focus({ preventScroll: true });
    for (const visible of [false, true]) {
      await pressKey("Enter");
      await viewportSettled();
      check(document.activeElement === wideMapToggle && wideMapToggle.getAttribute("aria-expanded") === String(visible),
        "Toggling the map beside a virtualized tree lost toggle focus");
      check(logicalRows() === 1 + 128 + 128 * 128 && rows().length < 100,
        "Toggling the map reset expansion or broke the virtual row bound");
      check(viewport.querySelector('[data-tree-node="17383"][tabindex="0"] button[aria-label="Delete entry-128-127"]') === last,
        "Toggling the map discarded the active virtual row");
    }
    last.focus({ preventScroll: true });
    await pressKey("Home");
    await waitFor(() => document.activeElement?.dataset.treeNode === "0", "Home did not focus the first tree entry");
    await pressKey("ArrowDown");
    await waitFor(() => document.activeElement?.dataset.treeNode === "1", "ArrowDown did not focus the folder");
    await pressKey("ArrowLeft");
    await waitFor(() => logicalRows() === 1 + 128 + 127 * 128, "ArrowLeft did not collapse the focused folder");
    await pressKey("ArrowRight");
    await waitFor(() => logicalRows() === 1 + 128 + 128 * 128, "ArrowRight did not restore the focused folder");
    await pressKey("End");
    await waitFor(() => document.activeElement?.dataset.treeNode === "17383", "End did not reach the last logical entry");
    await pressKey("Tab");
    const saveTrigger = document.querySelector('[aria-label="Save entry-128-127"]');
    check(document.activeElement === saveTrigger, "Last virtual entry Save action was unreachable by Tab");
    await pressKey("Tab");
    const deleteTrigger = document.querySelector('[aria-label="Delete entry-128-127"]');
    check(document.activeElement === deleteTrigger, "Last virtual entry Delete action was unreachable by Tab");
    await pressKey("Enter");
    await waitFor(() => document.querySelector("dialog")?.matches(":modal"), "Virtual entry did not open confirmation");
    await pressKey("Escape");
    await waitFor(() => !document.querySelector("dialog") && document.activeElement === deleteTrigger,
      "Virtualized confirmation did not restore its trigger");
    await pressKey("Home");
    await waitFor(() => document.activeElement?.dataset.treeNode === "0", "Home did not restore root focus");
    const collapseStarted = performance.now();
    await pressKey("ArrowLeft");
    await waitFor(() => logicalRows() === 1 && rows().length === 1, "Root collapse retained virtual descendants");
    await viewportSettled();
    check(document.activeElement?.dataset.treeNode === "0", "Root collapse dropped keyboard focus");
    expandedTree = {
      directories: 128, entries_per_directory: 128, logical_rows: 1 + 128 + 128 * 128,
      mounted_rows: mountedRows, collapsed_rows: rows().length,
      expansion_ms: Math.round(expansionMs), scroll_ms: Math.round(scrollMs),
      root_collapse_ms: Math.round(performance.now() - collapseStarted),
    };
    wideFolders = false;
    button("↻ Rescan").click();
    await waitFor(() => rows().length === 129, "Ordinary tree missing before focus rescan check");
    const releaseRescannedPage = await holdPage(button("Next"));
    const oldGeneration = generation;
    await activate(document.querySelector("#btn-rescan"));
    await waitFor(() => generation > oldGeneration && rows().length === 129, "Rescan during held page did not finish");
    const freshFocus = document.querySelector("#btn-rescan");
    freshFocus.focus();
    releaseRescannedPage();
    await pause(30);
    check(document.activeElement === freshFocus && visibleNames()[0] === "large-folder",
      "Superseded generation restored old directory focus or entries");
    // Upload: the folder goes out as an ID only; the backend picks the files.
    const uploadTrigger = document.querySelector('[aria-label="Upload files into large-folder"]');
    check(uploadTrigger, "Folder rows offer no Upload action");
    check(!document.querySelector('[aria-label^="Upload files into  file-"]'), "A file row offered Upload");
    uploadTrigger.click();
    await waitFor(() => releaseUpload && document.querySelector("dialog[open]")?.textContent.includes("File 1 of 2"), "Upload progress missing");
    const uploadDialog = document.querySelector("dialog[open]");
    check(document.getElementById(uploadDialog.getAttribute("aria-labelledby"))?.textContent.trim() === "Uploading to large-folder…",
      "Upload dialog has the wrong title");
    releaseUpload();
    await waitFor(() => !document.querySelector("dialog[open]")
      && document.querySelector("#toast-container").textContent.includes("Uploaded 2 files (10 B) to large-folder. Rescan to see them here."),
      "Upload result missing");
    check(calls.filter(call => call.command === "upload_files").length === 1, "Upload was not one request");
    // Upload folder: the same request, asking the backend for a folder picker.
    const folderTrigger = document.querySelector('[aria-label="Upload a folder into large-folder"]');
    check(folderTrigger, "Folder rows offer no Upload folder action");
    // With all four actions showing, the date and size bar step aside and the
    // folder's name keeps readable room.
    folderTrigger.focus();
    const actionRow = folderTrigger.closest(".file-row");
    check([...actionRow.querySelectorAll(".row-detail")].every(detail => getComputedStyle(detail).display === "none"),
      "Row details stayed beside the actions");
    check(actionRow.querySelector(".file-name").getBoundingClientRect().width >= 60, "Row actions squeezed the folder name");
    folderTrigger.click();
    await waitFor(() => document.querySelector("#toast-container").textContent.includes(
      "Uploaded Trip with 2 files (10 B) to large-folder. Rescan to see them here."), "Folder upload result missing");
    await waitFor(() => document.querySelector("#toast-container").textContent.includes(
      "1 link or special file inside the folder was not copied."), "Skipped links were not reported");
    // Drag and drop: hovering a folder marks it; dropping uploads into it.
    const dropFolder = document.querySelector('[data-upload-name="large-folder"]');
    check(dropFolder, "The upload folder row is not a drop target");
    // The pointer can only be over a row on screen, so bring it there first.
    const at = element => {
      element.scrollIntoView({ block: "center" });
      const box = element.getBoundingClientRect();
      return { x: box.left + box.width / 2, y: box.top + box.height / 2 };
    };
    await waitFor(() => eventListeners.some(entry => entry.event === "socketsweep://drag"), "Nothing listens for drops");
    dragEvent("enter", at(dropFolder));
    check(dropFolder.classList.contains("drop-target"), "Dragging over a folder does not mark it");
    dragEvent("leave");
    check(!document.querySelector(".drop-target"), "Leaving does not clear the mark");
    // macOS counts from the top of the window, a 28 px title bar above the page.
    const macPoint = at(dropFolder);
    dragEvent("over", { x: macPoint.x, y: macPoint.y + 28 }, innerHeight + 28);
    check(dropFolder.classList.contains("drop-target"), "A macOS drag point missed its folder");
    dragEvent("leave");
    const fileRow = document.querySelector('section[aria-label="Files and folders"] .file-row:not([data-upload-folder])');
    check(fileRow, "No file row to miss on");
    dragEvent("over", at(fileRow));
    check(!document.querySelector(".drop-target"), "A file row was marked as a drop target");
    dragEvent("drop", at(fileRow));
    await waitFor(() => document.querySelector("#toast-container").textContent.includes(
      "Drop onto a folder in shared storage to upload into it."), "A missed drop was not explained");
    check(!calls.some(call => call.command === "upload_dropped"), "A missed drop uploaded");
    dragEvent("drop", at(dropFolder));
    await waitFor(() => document.querySelector("#toast-container").textContent.includes(
      "Uploaded Dropped with 2 files (10 B) to large-folder."), "Drop upload result missing");
    const dropped = calls.filter(call => call.command === "upload_dropped");
    check(dropped.length === 1 && dropped[0].args.nodeId === Number(dropFolder.dataset.uploadFolder), "The drop did not upload into its folder");
    // Unconfirmed archive deletion: alert toast, copy path logged, and session ends.
    archiveOutcome = "unknown";
    button("Search").click();
    await waitFor(searchField, "Search unavailable before unconfirmed archive check");
    searchFor("file");
    await waitFor(() => searchRows().length >= 3, "Search results missing before unconfirmed archive check");
    searchRows().slice(0, 3).forEach(row => searchCheckbox(row).click());
    await waitFor(() => selectionCount() === "3 files selected" && button("Archive selected"), "Archive selected missing for unconfirmed check");
    const stopsBeforeUnknownArchive = calls.filter(call => call.command === "stop_daemon").length;
    button("Archive selected").click();
    await waitFor(() => button("ARCHIVE 3 FILES"), "Archive review dialog missing for unconfirmed check");
    button("ARCHIVE 3 FILES").click();
    await waitFor(() => releaseArchive, "Unconfirmed archive request did not start");
    releaseArchive();
    await waitFor(() => document.querySelector("#btn-connect") && !document.querySelector("#btn-connect").disabled,
      "Unconfirmed archive deletion did not end the session");
    check(calls.filter(call => call.command === "stop_daemon").length === stopsBeforeUnknownArchive + 1,
      "Unconfirmed archive deletion did not stop the daemon session");
    check(rows().length === 0, "Unconfirmed archive deletion retained scan rows");
    const unknownAlert = [...document.querySelectorAll('#toast-container [role="alert"]')]
      .find(item => item.textContent.includes("1 unconfirmed (rescan the phone)"));
    check(unknownAlert && unknownAlert.textContent.includes("Archived 1 of 3 files")
      && unknownAlert.textContent.includes("1 kept on the phone")
      && unknownAlert.textContent.includes("connection lost"),
      "Unconfirmed archive warning toast missing or inaccurate");
    check(document.body.textContent.includes("[ARCHIVE] Unconfirmed")
      && document.body.textContent.includes("Rescan before relying on the phone copy.")
      && document.body.textContent.includes("/Users/fixture/Archive/"),
      "Unconfirmed archive diagnostic log missing copy path or rescan advice");
    archiveOutcome = "partial";
    check(violations.length === 0, `CSP blocked resources: ${violations.join(", ")}`);
    const fonts = performance.getEntriesByType("resource").filter(entry => entry.name.includes(".woff2"));
    check(fonts.length === 13 && fonts.every(entry => new URL(entry.name).origin === location.origin), "Fonts are missing or fetched off-site");
    report(true);
  })().catch(error => report(false, error.stack ?? String(error)));
})();
