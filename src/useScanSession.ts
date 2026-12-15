import { useState, useCallback, useEffect, useMemo, useRef } from "react";
import { adoptSessions, checkAdb, startDaemon } from "./daemonIpc";
import type { AndroidDevice } from "./devices";
import { useDevices } from "./useDevices";
import type { DeviceWorkspaceSpec, WorkspaceStatus } from "./useDeviceWorkspace";
import { tabLabels } from "./WorkspaceTabs";

export interface LastFailure {
  connection?: { serial: string; unavailable: boolean };
  device: string;
  message: string;
}

/**
 * Setup and the set of connected phones. Each phone gets its own workspace
 * (see useDeviceWorkspace) that owns its scan and actions; this controller only
 * starts sessions, opens and closes tabs, and keeps setup's own state.
 */
export function useScanSession(addLog: (message: string) => void) {
  const [workspaces, setWorkspaces] = useState<DeviceWorkspaceSpec[]>([]);
  // null is the Setup tab; otherwise the serial of the phone on screen.
  const [activeSerial, setActiveSerial] = useState<string | null>(null);
  const [statuses, setStatuses] = useState<Record<string, WorkspaceStatus>>({});
  const [connecting, setConnecting] = useState(false);
  // Keep the reason visible until dismissed or retried. A failed connection
  // also recovers when discovery sees that same phone go unavailable → ready.
  const [lastError, setLastError] = useState<LastFailure | null>(null);
  const dismissError = useCallback(() => setLastError(null), []);
  const onDiscovered = useCallback((list: AndroidDevice[]) => {
    // An ADB serial appearing again cannot restore the old daemon tunnel.
    // Only a successful discovery can mark a session lost.
    setWorkspaces(current => {
      const lost = (phone: DeviceWorkspaceSpec) => !phone.disconnected &&
        !list.some(device => device.serial === phone.serial && device.state === "device");
      if (!current.some(lost)) return current;
      return current.map(phone => lost(phone) ? { ...phone, disconnected: true } : phone);
    });
    setLastError(error => {
      const connection = error?.connection;
      if (!connection) return error;
      const ready = list.some(device => device.serial === connection.serial && device.state === "device");
      if (ready) return connection.unavailable ? null : error;
      return connection.unavailable ? error : { ...error, connection: { ...connection, unavailable: true } };
    });
  }, []);
  // Keep the ADB change subscription active on results, and refresh on
  // returning to Setup or finishing a connection attempt.
  const monitorResults = workspaces.some(phone => !phone.disconnected && statuses[phone.serial]?.phase === "result");
  const deviceSelection = useDevices(
    connecting ? null : activeSerial === null ? "setup" : "results",
    addLog,
    onDiscovered,
    monitorResults,
  );
  const { serial: selectedSerial, ready: deviceReady, devices } = deviceSelection;
  const [rootMode, setRootMode] = useState(false);
  const [rootPath, setRootPath] = useState("/data");
  // Synchronous guards: one connection attempt at a time, one tab per phone.
  const connectPending = useRef(false);
  const connected = useRef(new Set<string>());
  const nextWorkspace = useRef(0);
  const connectedSerials = useMemo(() => new Set(workspaces.map(workspace => workspace.serial)), [workspaces]);
  // A phone taken over after a reload has no model until discovery lists it.
  const labels = useMemo(() => {
    const titles = tabLabels(workspaces.map(workspace => ({ serial: workspace.serial, label: workspace.model
      ?? (devices.find(device => device.serial === workspace.serial)?.model?.trim() || "Android device") })));
    return new Map(workspaces.map((workspace, index) => [workspace.serial, titles[index]]));
  }, [workspaces, devices]);

  // ── Reload recovery ─────────────────────────────────────────────────────
  // Rust keeps sessions across a window reload. Take them over, so each phone
  // can be used or disconnected again instead of refusing to reconnect.
  const adoptionStarted = useRef(false);
  useEffect(() => {
    if (adoptionStarted.current) return;
    adoptionStarted.current = true;
    void adoptSessions().then(sessions => {
      const fresh = sessions.filter(session => !connected.current.has(session.serial));
      if (!fresh.length) return;
      const specs = fresh.map(session => {
        connected.current.add(session.serial);
        addLog(`[${session.serial}] [SOCKET] Took over the session left by the previous window${session.scan ? "" : `; rescanning ${session.scanRoot}`}.`);
        return { id: ++nextWorkspace.current, serial: session.serial, model: null, scanPath: session.scanRoot,
          rootMode: session.readOnly, adopted: session.scan };
      });
      setWorkspaces(list => [...list, ...specs]);
      setActiveSerial(current => current ?? specs[0].serial);
    }, (err: unknown) => {
      addLog(`[SOCKET] Could not check for sessions left by a previous window: ${err instanceof Error ? err.message : String(err)}`);
    });
  }, [addLog]);

  // ── Connect flow ────────────────────────────────────────────────────────
  const handleConnect = useCallback(async () => {
    const serial = selectedSerial;
    if (connectPending.current || !deviceReady || !serial || connected.current.has(serial)) return;
    connectPending.current = true;
    const model = devices.find(device => device.serial === serial)?.model?.trim() || "Android device";
    const scanPath = rootMode ? rootPath : "/sdcard";
    const log = (message: string) => addLog(`[${serial}] ${message}`);
    setLastError(null);
    setConnecting(true);
    try {
      log("[ADB] Checking version...");
      const adbVersion = await checkAdb();
      log(`[ADB] Found: ${adbVersion}`);
      log(`[ADB] Starting an owned daemon session on ${serial}...`);
      await startDaemon(serial, rootMode);
      log("[SOCKET] Daemon started and connected via TCP tunnel!");
      connected.current.add(serial);
      const id = ++nextWorkspace.current;
      setWorkspaces(list => [...list, { id, serial, model, scanPath, rootMode, adopted: null }]);
      // Open the new tab unless the user has already moved to another one.
      setActiveSerial(current => current === null ? serial : current);
    } catch (err: unknown) {
      const message = err instanceof Error ? err.message : String(err);
      log(`[ERROR] ${message}`);
      setLastError({ device: model, message, connection: { serial, unavailable: false } });
    } finally {
      connectPending.current = false;
      setConnecting(false);
    }
  }, [addLog, rootMode, rootPath, selectedSerial, deviceReady, devices]);

  // A workspace calls this once its session has stopped.
  const handleEnded = useCallback((spec: DeviceWorkspaceSpec, label: string, failure: string | null) => {
    connected.current.delete(spec.serial);
    setWorkspaces(list => list.filter(workspace => workspace.id !== spec.id));
    setStatuses(previous => {
      const next = { ...previous };
      delete next[spec.serial];
      return next;
    });
    setActiveSerial(current => current === spec.serial ? null : current);
    if (failure !== null) setLastError({ device: label, message: failure });
  }, []);

  const handleStatus = useCallback((serial: string, status: WorkspaceStatus) => {
    setStatuses(previous => {
      const old = previous[serial];
      if (old && old.phase === status.phase && old.busy === status.busy && old.locked === status.locked) return previous;
      return { ...previous, [serial]: status };
    });
  }, []);

  const selectTab = useCallback((serial: string | null) => {
    if (serial === null || connected.current.has(serial)) setActiveSerial(serial);
  }, []);

  const locked = activeSerial !== null && statuses[activeSerial]?.locked === true;

  return {
    workspaces, labels, statuses, activeSerial, selectTab, locked, connectedSerials,
    deviceSelection, rootMode, setRootMode, rootPath, setRootPath,
    connecting, lastError, dismissError, handleConnect, handleEnded, handleStatus,
  };
}
