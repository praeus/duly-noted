import { useEffect, useState } from "react";
import { modelStatus, type ModelStatus, type StatusCommand } from "../lib/api";

/**
 * Poll a model's status every `intervalMs` while `active`, stopping once it
 * is ready (using a model that failed tries again, so that can change). `restartKey` starts polling again (after a change
 * of model, say).
 */
export function useModelStatus(
  command: StatusCommand,
  active: boolean,
  intervalMs = 1000,
  restartKey?: unknown,
): ModelStatus | null {
  const [status, setStatus] = useState<ModelStatus | null>(null);

  useEffect(() => {
    setStatus(null);
    if (!active) return;
    let stopped = false;
    let timer: number | undefined;
    const poll = async () => {
      let s: ModelStatus;
      try {
        s = await modelStatus(command);
      } catch {
        return;
      }
      if (stopped) return;
      setStatus(s);
      if (s.state !== "ready") timer = window.setTimeout(poll, intervalMs);
    };
    poll();
    return () => {
      stopped = true;
      clearTimeout(timer);
    };
  }, [command, active, intervalMs, restartKey]);

  return status;
}

/** Download percentage, or null when unknown or not downloading. */
export function downloadPercent(status: ModelStatus | null): number | null {
  if (status?.state !== "downloading" || !status.total) return null;
  return Math.floor((100 * status.downloaded) / status.total);
}

/** A model's state for Settings: whether it is downloaded, the download, or its error. */
export function modelStatusText(status: ModelStatus | null): string {
  switch (status?.state) {
    case undefined:
      return "";
    case "not_downloaded":
      return "Not downloaded";
    case "downloading": {
      const percent = downloadPercent(status);
      return percent === null ? "Downloading" : `Downloading ${percent}%`;
    }
    case "failed":
      return status.error;
    default:
      return "Downloaded";
  }
}
