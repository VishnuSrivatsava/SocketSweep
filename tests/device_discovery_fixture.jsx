// Development React exercises the real StrictMode effect replay. IPC is mocked.
import { StrictMode, useEffect } from "react";
import { createRoot } from "react-dom/client";
import { useDevices } from "../src/useDevices";

let model;
let effects = 0;
let calls = 0;
const pending = [];
const diagnostics = [];
const addLog = message => diagnostics.push(message);
const check = (condition, message) => { if (!condition) throw Error(message); };
const pause = ms => new Promise(resolve => setTimeout(resolve, ms));
const waitFor = async (predicate, message) => {
  const end = Date.now() + 3000;
  while (!predicate()) { if (Date.now() > end) throw Error(message); await pause(10); }
};
const callbacks = new Map();
const watches = [];
window.__TAURI_INTERNALS__ = {
  transformCallback: callback => { callbacks.set(callbacks.size + 1, callback); return callbacks.size; },
  unregisterCallback: () => {},
  invoke: (command, args) => {
    if (command === "watch_devices") { watches.push(args.onChange.id); return Promise.resolve(null); }
    check(command === "list_devices", "Unexpected device operation");
    calls++;
    return new Promise((resolve, reject) => pending.push({ resolve, reject }));
  },
};
function Probe() {
  model = useDevices("setup", addLog);
  useEffect(() => { effects++; }, []);
  return <p>{model.loading ? "Checking" : "Finished"}</p>;
}
const root = createRoot(document.getElementById("root"));
const report = async (passed, error) => {
  await fetch("/report", { method: "POST", body: JSON.stringify({ fixture: "device-discovery", passed, error, effects, calls,
    checks: passed ? ["development StrictMode replay", "coalesced pending discovery", "latest device-change subscription", "refresh after success/error", "unmount invalidation"] : undefined }) });
  if (passed) location.replace("/tests/folder_expansion_fixture.html");
};
void (async () => {
  root.render(<StrictMode><Probe /></StrictMode>);
  await waitFor(() => effects === 2, "Fixture did not exercise development StrictMode");
  check(calls === 1, `StrictMode launched ${calls} simultaneous discovery commands`);
  const a = model.refresh();
  const b = model.refresh();
  check(calls === 1, "Repeated refresh launched another pending command");
  pending.shift().resolve([{ serial: "chosen", state: "device", model: null }]);
  await Promise.all([a, b]);
  await waitFor(() => model.ready && diagnostics.length === 1, "Latest subscriber did not report discovery");
  // StrictMode subscribed twice; only the latest subscription may discover.
  check(watches.length === 2, `Expected a replayed device subscription, got ${watches.length}`);
  callbacks.get(watches[0])({ index: 0, message: null });
  await pause(400);
  check(calls === 1, "A replaced device subscription still triggered discovery");
  callbacks.get(watches[1])({ index: 0, message: null });
  await waitFor(() => calls === 2, "Device change did not trigger discovery");
  pending.shift().resolve([{ serial: "chosen", state: "device", model: null }]);
  await waitFor(() => model.ready && diagnostics.length === 2, "Change discovery did not finish");
  check(diagnostics[1].includes("change, 1 ready of 1"), "Change discovery was not labelled");
  check(diagnostics[0].includes("refresh, 1 ready of 1") && !diagnostics[0].includes("chosen"),
    "Discovery timing lacked readiness or exposed the serial");

  const failed = model.refresh();
  check(calls === 3, "Settled discovery was reused as a cached result");
  pending.shift().reject("ADB server didn't ACK\n<bad diagnostic>");
  await failed;
  await waitFor(() => model.error && !model.loading && diagnostics.length === 3, "Discovery failure did not finish");
  check(diagnostics[2].includes("refresh, failed") && !diagnostics[2].includes("bad diagnostic"), "Failed discovery leaked details");
  check(model.serial === "chosen" && !model.ready, "Failure replaced selection or granted readiness");

  const recovered = model.refresh();
  check(calls === 4, "Failed discovery prevented a fresh retry");
  pending.shift().resolve([{ serial: "chosen", state: "device", model: null }]);
  await recovered;
  await waitFor(() => model.ready && !model.error && diagnostics.length === 4, "Discovery retry did not recover");

  const abandoned = model.refresh();
  check(calls === 5, "Final discovery missing");
  root.unmount();
  pending.shift().reject("late failure");
  await abandoned;
  check(diagnostics.length === 4, "Abandoned discovery logged a result");
  check(!document.querySelector("#root").textContent, "Unmounted discovery changed the UI");
  await report(true);
})().catch(error => report(false, error.stack ?? String(error)));
