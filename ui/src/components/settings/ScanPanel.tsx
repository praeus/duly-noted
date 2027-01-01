import { useEffect, useState } from "react";
import { cancel, Format, requestPermissions, scan } from "@tauri-apps/plugin-barcode-scanner";
import { pair } from "../../lib/api";
import { Panel } from "../Panel";
import { useToast } from "../Toast";

/** Scans the desktop's code with the camera, which shows behind the page. */
export function ScanPanel({ onBack }: { onBack: () => void }) {
  const { toast, report } = useToast();
  const [scanning, setScanning] = useState(false);

  useEffect(() => {
    let open = true;
    let camera = false;
    const run = async () => {
      if ((await requestPermissions()) !== "granted") {
        toast("Allow Duly Noted to use the camera to scan the code");
        return;
      }
      if (!open) return;
      camera = true;
      setScanning(true);
      const { content } = await scan({ windowed: true, formats: [Format.QRCode] });
      camera = false;
      setScanning(false);
      if (open) await pair(content);
    };
    // Later, so that React's extra mount in development does not start two.
    const start = setTimeout(() => {
      run()
        .catch((err) => open && report(err))
        .finally(() => open && onBack());
    });
    return () => {
      open = false;
      clearTimeout(start);
      if (camera) cancel().catch(report);
    };
  }, [onBack, report, toast]);

  // Everything between the camera and the panel turns transparent.
  useEffect(() => {
    document.documentElement.toggleAttribute("data-scanning", scanning);
    return () => document.documentElement.removeAttribute("data-scanning");
  }, [scanning]);

  return (
    <Panel onBack={onBack}>
      <div className="pairing">
        {scanning ? <p>On your desktop, open Settings and click Connect</p> : <p className="status">Connecting…</p>}
      </div>
    </Panel>
  );
}
