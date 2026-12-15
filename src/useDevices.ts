import { useCallback, useEffect, useRef, useState } from "react";
import { Channel, invoke } from "@tauri-apps/api/core";
import { deviceDiscoveryMessage, parseDeviceList, preserveDeviceSelection } from "./devices";
import { boundDiagnostic } from "./logHistory";
import type { AndroidDevice } from "./devices";

type DiscoverySource = "setup" | "results" | "refresh" | "change" | "results-check";

const CHANGE_SETTLE_MS = 250;
const RESULTS_CHECK_MS = 2000;

export function useDevices(
  mode: "setup" | "results" | null,
  addLog: (message: string) => void,
  onDiscovered?: (devices: AndroidDevice[]) => void,
  monitorResults = false,
) {
  const enabled = mode !== null;
  const [devices, setDevices] = useState<AndroidDevice[]>([]);
  const [serial, select] = useState("");
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<{ message: string; details: string } | null>(null);
  const request = useRef(0);
  const pending = useRef<Promise<AndroidDevice[]> | null>(null);
  const completed = useRef<{ id: number; started: number; finished: number; label: string } | null>(null);
  const enabledRef = useRef(enabled);
  const changeQueued = useRef(false);
  const discoverRef = useRef<(source: DiscoverySource) => Promise<void>>(async () => {});
  const discover = useCallback(async (source: DiscoverySource) => {
    const quiet = source === "results-check";
    if (quiet && pending.current) return;
    const id = ++request.current;
    const started = performance.now();
    let outcome = "failed";
    if (!quiet) {
      setLoading(true);
      setError(null);
    }
    try {
      // StrictMode replays setup effects while their IPC is still pending.
      // Share only that in-flight command; settled lists are never cached.
      const result = await (pending.current ??= invoke<unknown>("list_devices")
        .then(parseDeviceList)
        .finally(() => {
          pending.current = null;
          // A device change during this command may not be in its result.
          if (changeQueued.current) {
            changeQueued.current = false;
            if (enabledRef.current) setTimeout(() => void discoverRef.current("change"), 0);
          }
        }));
      if (id !== request.current) return;
      outcome = `${result.filter(device => device.state === "device").length} ready of ${result.length}`;
      onDiscovered?.(result);
      if (quiet) return;
      setDevices(result);
      select(previous => preserveDeviceSelection(previous, result));
    } catch (error) {
      if (quiet || id !== request.current) return;
      setDevices([]);
      const details = String(error);
      setError({ message: deviceDiscoveryMessage(details), details: boundDiagnostic(details) });
    } finally {
      if (!quiet && id === request.current) {
        completed.current = { id, started, finished: performance.now(), label: `${source}, ${outcome}` };
        setLoading(false);
      }
    }
  }, [onDiscovered]);
  useEffect(() => {
    const timing = completed.current;
    if (!enabled || loading || !timing || timing.id !== request.current) return;
    completed.current = null;
    const requestMs = Math.round(timing.finished - timing.started);
    const pickerMs = Math.round(performance.now() - timing.finished);
    addLog(`[ADB] Discovery (${timing.label}): response ${requestMs} ms, picker effect ${pickerMs} ms.`);
  }, [enabled, loading, devices, addLog]);
  useEffect(() => { discoverRef.current = discover; }, [discover]);
  useEffect(() => { enabledRef.current = enabled; }, [enabled]);
  // ADB reports device-list changes (plug-in, authorization, unplug). Each one
  // re-runs normal discovery; bursts collapse into one follow-up command.
  useEffect(() => {
    let timer: ReturnType<typeof setTimeout> | undefined;
    const channel = new Channel<null>(() => {
      clearTimeout(timer);
      timer = setTimeout(() => {
        if (!enabledRef.current) return;
        if (pending.current) changeQueued.current = true;
        else void discoverRef.current("change");
      }, CHANGE_SETTLE_MS);
    });
    invoke("watch_devices", { onChange: channel }).catch(() => {
      // Refresh still works; automatic updates are a convenience.
    });
    return () => {
      clearTimeout(timer);
      channel.onmessage = () => {};
    };
  }, []);
  useEffect(() => {
    if (!mode) return;
    void discover(mode);
    return () => { request.current += 1; };
  }, [mode, discover]);
  useEffect(() => {
    if (mode !== "results" || !monitorResults) return;
    // The ADB watcher can exit or miss a notification. Recheck open
    // results without updating Setup or recording a log line on every tick.
    const timer = setInterval(() => void discover("results-check"), RESULTS_CHECK_MS);
    return () => clearInterval(timer);
  }, [mode, monitorResults, discover]);
  const refresh = useCallback(() => discover("refresh"), [discover]);
  return {
    devices, serial, select, loading, error, refresh,
    ready: !loading && error === null && devices.some(device => device.serial === serial && device.state === "device"),
  };
}
