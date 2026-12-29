import { useSyncStatus } from "../../hooks/useSyncStatus";
import { unpair, type SyncStatus } from "../../lib/api";
import { formatDate } from "../../lib/format";
import { useToast } from "../Toast";

function statusText(status: SyncStatus): string {
  if (status.problem) return status.problem;
  if (status.last_synced_at === null) return "Connected";
  return `Synced ${formatDate(status.last_synced_at)}`;
}

/** Connect to the other device, or disconnect. */
export function SyncSetting({ onConnect }: { onConnect: (scans: boolean) => void }) {
  const { report } = useToast();
  const status = useSyncStatus();
  if (!status) return null;
  return (
    <div className="setting">
      <div className="label">
        <span>{status.scans ? "Sync with desktop" : "Sync with phone"}</span>
        {status.paired && <small className="status">{statusText(status)}</small>}
      </div>
      {status.paired ? (
        <button type="button" onClick={() => unpair().catch(report)}>
          Disconnect
        </button>
      ) : (
        <button type="button" onClick={() => onConnect(status.scans)}>
          Connect
        </button>
      )}
    </div>
  );
}
