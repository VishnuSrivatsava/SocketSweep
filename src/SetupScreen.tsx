import { useEffect, useState } from "react";
import type { useDevices } from "./useDevices";
import type { LastFailure } from "./useScanSession";
import { deviceSelectionHint, deviceStateLabel } from "./devices";
import { Spinner } from "./Icons";
import { invoke } from "@tauri-apps/api/core";
import mark from "./assets/mark.png";

// ── Icons (inline SVG) ──────────────────────────────────────────────────────

function IconUsb() {
  return (
    <svg width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round">
      <path d="M12 22v-8m0 0V6m0 8l4-2v-2m-4 4l-4-2v-2"/>
      <circle cx="12" cy="4" r="2"/>
      <circle cx="8" cy="10" r="1"/>
      <rect x="15" y="9" width="2" height="2" rx="0.5"/>
    </svg>
  );
}

// ── Setup Screen ────────────────────────────────────────────────────────────

const SLOW_CHECK_MS = 1000;

export function SetupScreen({ onConnect, loading, rootMode, onRootModeChange, rootPath, onRootPathChange, deviceSelection, connectedSerials, lastError, onDismissError }: {
  onConnect: () => void;
  loading: boolean;
  rootMode: boolean;
  onRootModeChange: (enabled: boolean) => void;
  rootPath: string;
  onRootPathChange: (path: string) => void;
  deviceSelection: ReturnType<typeof useDevices>;
  /** Phones that already have a tab. Each phone connects once. */
  connectedSerials: ReadonlySet<string>;
  lastError: LastFailure | null;
  onDismissError: () => void;
}) {
  const { devices, serial, select, loading: refreshing, error, refresh, ready } = deviceSelection;
  const [supportFailed, setSupportFailed] = useState(false);
  const alreadyConnected = connectedSerials.has(serial);
  // A cold ADB server takes about three seconds to answer; say so instead of
  // leaving the picker looking stuck.
  const [slowCheck, setSlowCheck] = useState(false);
  useEffect(() => {
    if (!refreshing) { setSlowCheck(false); return; }
    const timer = setTimeout(() => setSlowCheck(true), SLOW_CHECK_MS);
    return () => clearTimeout(timer);
  }, [refreshing]);
  return (
    <div className="flex-1 min-h-0 overflow-y-auto px-6 py-8" style={{ scrollbarGutter: "stable both-edges" }}>
      <div className="min-h-full flex flex-col items-center justify-center gap-8 animate-fade-in-up">
        {/* Hero */}
        <div className="flex flex-col items-center gap-6">
          {/* The SocketSweep mark: the logo artwork without its lettering,
              since the heading below already names the app. */}
          <img src={mark} alt="" width={96} height={96} draggable={false}
            className={`w-24 h-24 rounded-2xl select-none ${loading ? "animate-pulse-glow" : ""}`} />

          <div className="text-center">
            <h1 className="text-3xl font-bold tracking-tight bg-gradient-to-r from-zinc-100 to-zinc-400 bg-clip-text text-transparent">
              SocketSweep
            </h1>
            <p className="mx-auto mt-2 text-sm text-zinc-500 max-w-xs leading-relaxed">
              High-performance Android storage analyzer.
              <br />
              <span className="text-zinc-600">Bypasses MTP — direct POSIX scanning.</span>
            </p>
          </div>
        </div>

        <div className="w-full max-w-xs flex flex-col items-center gap-5 text-sm">
          <div className="w-full space-y-2">
            <div className="flex items-center justify-between gap-3">
              <label htmlFor="android-device" className="text-xs text-zinc-400">Android device</label>
              <button type="button" id="btn-refresh-devices" disabled={loading || refreshing}
                onClick={() => void refresh()} className="text-xs text-accent-400 disabled:text-zinc-600">
                {refreshing ? "Refreshing…" : "Refresh"}
              </button>
            </div>
            <select id="android-device" aria-describedby="device-status" value={serial}
              disabled={loading || refreshing} onChange={event => select(event.target.value)}
              className="w-full min-w-0 truncate rounded-lg border border-zinc-700 bg-zinc-900 px-3 py-2 text-zinc-200 disabled:opacity-60">
              <option value="" disabled>Choose a device</option>
              {serial && !devices.some(device => device.serial === serial) &&
                <option value={serial} disabled>{serial} · {refreshing ? "Checking…" : error ? "Status unavailable" : "Disconnected"}</option>}
              {devices.map(device => <option key={device.serial} value={device.serial}
                disabled={device.state !== "device" || connectedSerials.has(device.serial)}>
                {device.model ? `${device.model} · ` : ""}{device.serial} · {connectedSerials.has(device.serial) ? "Connected" : deviceStateLabel(device.state)}
              </option>)}
            </select>
            <p id="device-status" role={error ? "alert" : "status"} className="text-xs leading-relaxed text-zinc-400">
              {refreshing ? (slowCheck ? "Still checking… ADB can take a few seconds to start after a restart." : "Checking connected devices…") : error?.message ?? (alreadyConnected
                ? "This phone already has a tab. Open it above, or choose another phone."
                : deviceSelectionHint(devices, serial))}
            </p>
            {error && <details id="device-error-details" className="text-xs text-zinc-500">
              <summary className="cursor-pointer hover:text-zinc-300">Technical details</summary>
              <pre className="mt-2 max-h-40 overflow-auto whitespace-pre-wrap break-all rounded-lg border border-zinc-800 bg-zinc-900 p-3 font-mono">{error.details}</pre>
            </details>}
          </div>
          <label className="flex items-center justify-center gap-2.5 text-zinc-300 cursor-pointer">
            <input
              id="scan-as-root"
              type="checkbox"
              checked={rootMode}
              disabled={loading}
              onChange={(event) => onRootModeChange(event.target.checked)}
              className="size-4 shrink-0 accent-accent-500 cursor-pointer"
            />
            <span>Scan with root access (read-only)</span>
          </label>
          {rootMode && (
            <div className="w-full space-y-3 rounded-xl border border-zinc-800 bg-zinc-900/50 p-4">
              <label className="block text-xs text-zinc-400" htmlFor="root-scan-path">Scan location</label>
              <select
                id="root-scan-path"
                value={rootPath}
                disabled={loading}
                onChange={(event) => onRootPathChange(event.target.value)}
                className="w-full rounded-lg border border-zinc-700 bg-zinc-900 px-3 py-2 text-zinc-200"
              >
                <option value="/data">App and user data (/data)</option>
                <option value="/">Internal data and system (/)</option>
                <option value="/sdcard">Shared storage (/sdcard)</option>
              </select>
              <p className="text-xs leading-relaxed text-zinc-400">
                Requires a rooted device. Approve shell access on your phone if prompted.
                Internal scans exclude virtual filesystems and duplicate storage views;
                removable storage is excluded from the whole-device scan.
              </p>
            </div>
          )}
          {lastError && !loading && (
            <div id="last-scan-error" role="alert" className="w-full rounded-xl border border-red-500/30 bg-red-500/10 p-4 text-xs leading-relaxed">
              <div className="flex items-start justify-between gap-3">
                <p className="font-semibold text-red-300">
                  {lastError.connection ? `Could not connect to ${lastError.device}` : `The last scan on ${lastError.device} did not finish`}
                </p>
                <button type="button" id="btn-dismiss-error" onClick={onDismissError}
                  className="shrink-0 text-zinc-400 hover:text-zinc-200">Dismiss</button>
              </div>
              <p className="mt-1 break-words text-zinc-300">{lastError.message.split("\n", 1)[0]}</p>
              {lastError.message.includes("\n") && <details className="mt-2 text-zinc-500">
                <summary className="cursor-pointer hover:text-zinc-300">Technical details</summary>
                <pre className="mt-2 max-h-40 overflow-auto whitespace-pre-wrap break-all rounded-lg border border-zinc-800 bg-zinc-900 p-3 font-mono">{lastError.message}</pre>
              </details>}
            </div>
          )}
          {/* Connect Button */}
          <button
            id="btn-connect"
            onClick={onConnect}
            disabled={loading || !ready || alreadyConnected}
            className={`
              group relative w-full flex justify-center px-8 py-3 rounded-xl font-semibold text-sm
              transition-all duration-300 cursor-pointer
              ${loading || !ready || alreadyConnected
                ? "bg-zinc-800 text-zinc-500 cursor-wait"
                : "bg-gradient-to-r from-accent-600 to-accent-500 text-white hover:from-accent-500 hover:to-accent-400 hover:shadow-lg hover:shadow-accent-500/20 hover:-translate-y-0.5"
              }
            `}
          >
            {loading ? (
              <span className="flex items-center gap-2">
                <Spinner size={16} />
                Connecting…
              </span>
            ) : (
              <span className="flex items-center gap-2">
                <IconUsb />
                Connect Device
              </span>
            )}
          </button>
        </div>

        {/* Requirements hint */}
        <div className="max-w-xs text-center text-xs leading-relaxed text-zinc-500">
          <p>Connect your phone via USB with USB debugging enabled.</p>
          <button
            type="button"
            id="btn-support"
            className="mt-3 inline-flex items-center gap-1.5 rounded px-2 py-1 text-zinc-400 hover:text-accent-400 focus-visible:outline-accent-400"
            title="Open support options on GitHub in your browser"
            onClick={() => {
              setSupportFailed(false);
              void invoke<void>("open_project_support").catch(() => setSupportFailed(true));
            }}
          >
            <span aria-hidden="true" className="text-base leading-none">♡</span>
            Support development
            <span aria-hidden="true">↗</span>
          </button>
          {supportFailed && (
            <p role="status" className="select-text text-zinc-400">
              Couldn’t open your browser. Visit github.com/VishnuSrivatsava/SocketSweep#support
            </p>
          )}
        </div>
      </div>
    </div>
  );
}

