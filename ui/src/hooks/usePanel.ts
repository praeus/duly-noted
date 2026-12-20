import { useCallback, useEffect, useState } from "react";

/**
 * The open full-screen panels, top last. Opening one adds a history entry,
 * so the Android back button (and browser back, and Escape) closes the top
 * one and shows the one under it.
 */
export function usePanel<P>() {
  const [stack, setStack] = useState<P[]>([]);
  const panel = stack.length > 0 ? stack[stack.length - 1] : null;

  const open = useCallback((next: P) => {
    setStack((s) => [...s, next]);
    history.pushState({ panel: true }, "");
  }, []);

  const close = useCallback(() => history.back(), []);

  useEffect(() => {
    const onPop = () => setStack((s) => s.slice(0, -1));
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
