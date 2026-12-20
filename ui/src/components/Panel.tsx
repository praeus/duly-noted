import type { ReactNode } from "react";
import { BackIcon } from "./Icons";

/** A full-screen panel with a back button. */
export function Panel({ onBack, children }: { onBack: () => void; children: ReactNode }) {
  return (
    <section className="panel">
      <header>
        <button type="button" className="icon" aria-label="Back" onClick={onBack}>
          <BackIcon />
        </button>
      </header>
      {children}
    </section>
  );
}
