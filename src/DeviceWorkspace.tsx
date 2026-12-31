import { useEffect } from "react";
import { DeleteConfirmation } from "./DeleteConfirmation";
import { ExportDialog } from "./ExportDialog";
import { ResultScreen } from "./ResultScreen";
import { ScanningScreen } from "./ScanningScreen";
import { Spinner } from "./Icons";
import { useDeviceWorkspace } from "./useDeviceWorkspace";
import type { DeviceWorkspaceSpec, PushToast, WorkspaceStatus } from "./useDeviceWorkspace";
import { workspacePanelId, workspaceTabId } from "./WorkspaceTabs";

/**
 * A phone's tab. Inactive workspaces stay mounted, so view, zoom, paging and
 * scroll positions survive tab switches. They keep their layout but are
 * invisible and inert: nothing in them can be focused, clicked or read aloud.
 */
export function DeviceWorkspace({ spec, label, active, pushToast, addLog, onEnded, onStatus }: {
  spec: DeviceWorkspaceSpec;
  label: string;
  active: boolean;
  pushToast: PushToast;
  addLog: (message: string) => void;
  onEnded: (spec: DeviceWorkspaceSpec, label: string, failure: string | null) => void;
  onStatus: (serial: string, status: WorkspaceStatus) => void;
}) {
  const workspace = useDeviceWorkspace(spec, label, active && !spec.disconnected, pushToast, addLog, onEnded);
  const { phase, busy, locked } = workspace.status;
  useEffect(() => {
    onStatus(spec.serial, { phase, busy, locked });
  }, [onStatus, spec.serial, phase, busy, locked]);
  const { scanData, confirmDelete, exportState } = workspace;

  return (
    <div id={workspacePanelId(spec.id)} data-workspace={spec.serial}
      role="tabpanel" aria-labelledby={workspaceTabId(spec.id)}
      inert={!active} className={`absolute inset-0 flex flex-col ${active ? "" : "invisible"}`}>
      {phase === "scanning" && <ScanningScreen statusText={workspace.statusText} progress={workspace.scanProgress}
        onCancel={workspace.cancelScan} cancelling={workspace.cancelling} />}
      {phase === "result" && scanData && (
        <ResultScreen
          key={scanData.generation}
          data={scanData}
          deviceSerial={spec.serial}
          deviceLabel={label}
          disconnected={spec.disconnected}
          busy={workspace.busy}
          reviewing={workspace.reviewing}
          onRescan={workspace.handleRescan}
          onDisconnect={workspace.handleDisconnect}
          onNuke={workspace.handleNuke}
          onExport={workspace.handleExport}
          onExportMany={workspace.handleExportMany}
          onUpload={workspace.handleUpload}
          onDropMiss={workspace.handleDropMiss}
          onArchive={workspace.handleArchive}
          duplicateCheck={workspace.duplicateCheck}
          onFindDuplicates={workspace.handleFindDuplicates}
          onCancelDuplicates={workspace.handleCancelDuplicates}
        />
      )}
      {phase === "ending" && (
        <p role="status" className="m-auto flex items-center gap-2 text-sm text-zinc-400">
          <Spinner size={16} /> Disconnecting {label}…
        </p>
      )}
      {confirmDelete && <DeleteConfirmation
        items={confirmDelete.items.map(item => ({ path: item.path, size: item.node.size }))}
        trigger={confirmDelete.trigger}
        archive={confirmDelete.archive}
        onCancel={workspace.cancelDelete}
        onConfirm={confirmDelete.archive ? workspace.executeArchive : workspace.executeDelete}
      />}
      {exportState && <ExportDialog
        name={exportState.name}
        size={exportState.size}
        count={exportState.count}
        item={exportState.item}
        stage={exportState.stage}
        bytesCopied={exportState.bytesCopied}
        totalBytes={exportState.totalBytes}
        archive={exportState.archive}
        upload={exportState.upload}
        cancelling={workspace.exportCancelling}
        onCancel={workspace.handleCancelExport}
      />}
    </div>
  );
}
