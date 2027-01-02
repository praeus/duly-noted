import { useEffect, useRef, useState } from "react";
import { useSyncStatus } from "../../hooks/useSyncStatus";
import { pairingCode } from "../../lib/api";
import { Panel } from "../Panel";
import { useToast } from "../Toast";

/** The code for the phone to scan. Closes once it has, or the code expires. */
export function PairPanel({ onBack }: { onBack: () => void }) {
  const { report } = useToast();
  const pairing = useSyncStatus()?.pairing ?? false;
  const wasPairing = useRef(false);
  const [code, setCode] = useState<string | null>(null);

  useEffect(() => {
    pairingCode().then(setCode, (err) => {
      report(err);
      onBack();
    });
  }, [onBack, report]);

  useEffect(() => {
    if (wasPairing.current && !pairing) onBack();
    wasPairing.current = pairing;
  }, [pairing, onBack]);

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
