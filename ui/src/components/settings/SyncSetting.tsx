import { useState } from "react";
import { useSyncStatus } from "../../hooks/useSyncStatus";
import { syncNow, unpair, type SyncDevice } from "../../lib/api";
import { formatDate } from "../../lib/format";
import { SyncIcon } from "../Icons";
import { useToast } from "../Toast";

function statusText(device: SyncDevice): string {
  if (device.problem) return device.problem;
  if (device.last_synced_at === null) return "Not synced yet";
  return `Synced ${formatDate(device.last_synced_at)}`;
}

/** The devices this one syncs with: connect another, sync now, or disconnect. */
export function SyncSetting({ onConnect }: { onConnect: (scans: boolean) => void }) {
  const { report } = useToast();
  const status = useSyncStatus();
  const [syncing, setSyncing] = useState(false);
  if (!status) return null;

  const sync = () => {
    setSyncing(true);
    syncNow()
      .catch(report)
      .finally(() => setSyncing(false));
  };

  return (
    <div className="setting stacked">
      <div className="sync-row">
        <span>{syncing ? "Syncing…" : "Sync"}</span>
        <div className="buttons">
          {status.devices.length > 0 && (
            <button type="button" className="icon" aria-label="Sync now" disabled={syncing} onClick={sync}>
              <SyncIcon />
            </button>
          )}
          <button type="button" onClick={() => onConnect(status.scans)}>
            Connect
          </button>
        </div>
      </div>
      {status.devices.map((device) => (
        <div key={device.id} className="sync-row">
          <div className="label">
            <span>{device.name || "New device"}</span>
            <small className="status">{statusText(device)}</small>
          </div>
          <button type="button" onClick={() => unpair(device.id).catch(report)}>
            Disconnect
          </button>
        </div>
      ))}
    </div>
  );
}
