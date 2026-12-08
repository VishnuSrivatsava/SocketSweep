import { useState, useCallback, useEffect, useMemo, useRef } from "react";
import { adoptSessions, checkAdb, startDaemon } from "./daemonIpc";
import { useDevices } from "./useDevices";
import type { DeviceWorkspaceSpec, PushToast, WorkspaceStatus } from "./useDeviceWorkspace";
import { tabLabels } from "./WorkspaceTabs";

export interface LastFailure {
  device: string;
  message: string;
}

/**
 * Setup and the set of connected phones. Each phone gets its own workspace
 * (see useDeviceWorkspace) that owns its scan and actions; this controller only
 * starts sessions, opens and closes tabs, and keeps setup's own state.
 */
export function useScanSession(pushToast: PushToast, addLog: (message: string) => void) {
  const [workspaces, setWorkspaces] = useState<DeviceWorkspaceSpec[]>([]);
  // null is the Setup tab; otherwise the serial of the phone on screen.
  const [activeSerial, setActiveSerial] = useState<string | null>(null);
  const [statuses, setStatuses] = useState<Record<string, WorkspaceStatus>>({});
  const [connecting, setConnecting] = useState(false);
  // Discovery runs while Setup is shown, and also until it has answered once:
  // a reload that reopens a phone's tab still needs its model for the title.
  const [discovered, setDiscovered] = useState(false);
  const deviceSelection = useDevices((activeSerial === null || !discovered) && !connecting, addLog);
  const { serial: selectedSerial, ready: deviceReady, devices, loading: discovering } = deviceSelection;
  useEffect(() => {
    if (!discovering) setDiscovered(true);
  }, [discovering]);
  const [rootMode, setRootMode] = useState(false);
  const [rootPath, setRootPath] = useState("/data");
  // The last failure that closed a phone's tab or stopped a connection. Toasts
  // disappear after a few seconds; a long scan that fails needs its reason to
  // stay on screen.
  const [lastError, setLastError] = useState<LastFailure | null>(null);
  const dismissError = useCallback(() => setLastError(null), []);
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
      pushToast(`${model}: ${message.split("\n", 1)[0]}`, "error");
      log(`[ERROR] ${message}`);
      setLastError({ device: model, message });
    } finally {
      connectPending.current = false;
      setConnecting(false);
    }
  }, [pushToast, addLog, rootMode, rootPath, selectedSerial, deviceReady, devices]);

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
