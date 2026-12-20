import { useCallback, useState } from "react";
import type { StatusCommand } from "../lib/api";
import { downloadPercent, useModelStatus } from "./useModelStatus";

/**
 * Run work that needs a model (Suggest, Transcribe). While it runs, `busy` is
 * true and `progress` is the label for its button: the download percentage
 * while the model downloads, else "…".
 */
export function useModelTask(command: StatusCommand) {
  const [busy, setBusy] = useState(false);
  const status = useModelStatus(command, busy, 500);

  const run = useCallback(async <T,>(work: () => Promise<T>): Promise<T> => {
    setBusy(true);
    try {
      return await work();
    } finally {
      setBusy(false);
    }
  }, []);

  const percent = downloadPercent(status);
  const progress = !busy ? null : percent === null ? "…" : `${percent}%`;
  return { busy, progress, run };
}
