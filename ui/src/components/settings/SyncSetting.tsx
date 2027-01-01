import { useState } from "react";
import { useSyncStatus } from "../../hooks/useSyncStatus";
import { syncNow, unpair, type SyncStatus } from "../../lib/api";
import { formatDate } from "../../lib/format";
import { SyncIcon } from "../Icons";
import { useToast } from "../Toast";

function statusText(status: SyncStatus): string {
  if (status.problem) return status.problem;
  if (status.last_synced_at === null) return "Connected";
  return `Synced ${formatDate(status.last_synced_at)}`;
}

/** Connect to the other device, sync with it now, or disconnect. */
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
    <div className="setting">
      <div className="label">
        <span>{status.scans ? "Sync with desktop" : "Sync with phone"}</span>
        {status.paired && <small className="status">{syncing ? "Syncing…" : statusText(status)}</small>}
      </div>
      {status.paired ? (
        <div className="buttons">
          <button type="button" className="icon" aria-label="Sync now" disabled={syncing} onClick={sync}>
            <SyncIcon />
          </button>
          <button type="button" onClick={() => unpair().catch(report)}>
            Disconnect
          </button>
        </div>
      ) : (
        <button type="button" onClick={() => onConnect(status.scans)}>
          Connect
        </button>
      )}
    </div>
  );
}
