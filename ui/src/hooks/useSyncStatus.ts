import { useEffect, useState } from "react";
import { onSyncChanged, syncStatus, type SyncStatus } from "../lib/api";
import { useToast } from "../components/Toast";

/** The state of syncing with the other device (null until loaded). */
export function useSyncStatus(): SyncStatus | null {
  const { report } = useToast();
  const [status, setStatus] = useState<SyncStatus | null>(null);

  useEffect(() => {
    const load = () => void syncStatus().then(setStatus, report);
    load();
    return onSyncChanged(load);
  }, [report]);

  return status;
}
