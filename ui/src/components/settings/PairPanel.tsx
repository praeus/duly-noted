import { useEffect, useState } from "react";
import { useSyncStatus } from "../../hooks/useSyncStatus";
import { pairingCode } from "../../lib/api";
import { Panel } from "../Panel";
import { useToast } from "../Toast";

/** The code for the phone to scan. Closes once it has. */
export function PairPanel({ onBack }: { onBack: () => void }) {
  const { report } = useToast();
  const paired = useSyncStatus()?.paired ?? false;
  const [code, setCode] = useState<string | null>(null);

  useEffect(() => {
    pairingCode().then(setCode, (err) => {
      report(err);
      onBack();
    });
  }, [onBack, report]);

  useEffect(() => {
    if (paired) onBack();
  }, [paired, onBack]);

  return (
    <Panel onBack={onBack}>
      <div className="pairing">
        {code ? (
          <img src={`data:image/svg+xml,${encodeURIComponent(code)}`} alt="QR code" />
        ) : (
          <p className="status">Connecting…</p>
        )}
        <p>On your phone, open Settings and tap Connect</p>
      </div>
    </Panel>
  );
}
