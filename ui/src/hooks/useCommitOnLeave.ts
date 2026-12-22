import { useEffect, useRef } from "react";

/**
 * Call `commit` when the component goes away or the app is hidden. Fields that
 * save on blur need this: closing a panel with Android's back gesture removes
 * a focused field without a blur event, and so does closing the app.
 */
export function useCommitOnLeave(commit: () => void) {
  const latest = useRef(commit);
  latest.current = commit;

  useEffect(() => {
    const onVisibility = () => {
      if (document.visibilityState === "hidden") latest.current();
    };
    document.addEventListener("visibilitychange", onVisibility);
    return () => {
      document.removeEventListener("visibilitychange", onVisibility);
      latest.current();
    };
  }, []);
}
