import { useCallback, useEffect, useState } from "react";

/**
 * Which full-screen panel is open. Opening one adds a history entry, so the
 * Android back button (and browser back, and Escape) closes it.
 */
export function usePanel<P>() {
  const [panel, setPanel] = useState<P | null>(null);

  const open = useCallback((next: P) => {
    setPanel(next);
    history.pushState({ panel: true }, "");
  }, []);

  const close = useCallback(() => history.back(), []);

  useEffect(() => {
    const onPop = () => setPanel(null);
    window.addEventListener("popstate", onPop);
    return () => window.removeEventListener("popstate", onPop);
  }, []);

  useEffect(() => {
    if (panel === null) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") history.back();
    };
    document.addEventListener("keydown", onKey);
    return () => document.removeEventListener("keydown", onKey);
  }, [panel]);

  return { panel, open, close };
}
