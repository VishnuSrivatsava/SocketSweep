import { useState, useCallback } from "react";
import { ToastContainer } from "./ToastContainer";
import { useToasts } from "./useToasts";
import { TerminalLog } from "./TerminalLog";
import { appendLog, emptyLogHistory } from "./logHistory";
import { SetupScreen } from "./SetupScreen";
import { DeviceWorkspace } from "./DeviceWorkspace";
import { WorkspaceTabs, workspacePanelId, workspaceTabId } from "./WorkspaceTabs";
import { useScanSession } from "./useScanSession";
import "./App.css";

function App() {
  const { toasts, pushToast, dismissToast, removeToast } = useToasts();
  const [logs, setLogs] = useState(emptyLogHistory);
  const addLog = useCallback((msg: string) => {
    const entry = `[${new Date().toLocaleTimeString()}] ${msg}`;
    setLogs(prev => appendLog(prev, entry));
  }, []);
  const session = useScanSession(addLog);
  const { workspaces, labels, statuses, activeSerial, lastError } = session;
  const tabbed = workspaces.length > 0;

  return (
    <div className="h-screen flex flex-col bg-surface-0 overflow-hidden">
      <ToastContainer toasts={toasts} onDismiss={dismissToast} onRemove={removeToast} />

      {tabbed && <WorkspaceTabs
        active={activeSerial}
        locked={session.locked}
        onSelect={session.selectTab}
        tabs={[
          { serial: null, id: "setup", label: "Setup", working: session.connecting,
            alert: lastError && activeSerial !== null ? `The last scan on ${lastError.device} did not finish` : null },
          ...workspaces.map(workspace => {
            const status = statuses[workspace.serial];
            return { serial: workspace.serial, id: workspace.id, label: labels.get(workspace.serial) ?? "Android device",
              working: !status || status.phase !== "result" || status.busy,
              alert: workspace.disconnected ? "Connection lost" : null };
          }),
        ]}
      />}

      <div className="relative flex-1 min-h-0">
        {activeSerial === null && (
          <div id={workspacePanelId("setup")} role={tabbed ? "tabpanel" : undefined}
            aria-labelledby={tabbed ? workspaceTabId("setup") : undefined} className="absolute inset-0 flex flex-col">
            <SetupScreen
              onConnect={session.handleConnect}
              loading={session.connecting}
              rootMode={session.rootMode}
              onRootModeChange={session.setRootMode}
              rootPath={session.rootPath}
              onRootPathChange={session.setRootPath}
              deviceSelection={session.deviceSelection}
              connectedSerials={session.connectedSerials}
              lastError={lastError}
              onDismissError={session.dismissError}
            />
          </div>
        )}
        {workspaces.map(workspace => (
          <DeviceWorkspace
            key={workspace.id}
            spec={workspace}
            label={labels.get(workspace.serial) ?? "Android device"}
            active={activeSerial === workspace.serial}
            pushToast={pushToast}
            addLog={addLog}
            onEnded={session.handleEnded}
            onStatus={session.handleStatus}
          />
        ))}
      </div>

      <TerminalLog history={logs} />
    </div>
  );
}

export default App;
