import { useCallback, useState } from "react";
import type { NoteId } from "./lib/api";
import { usePanel } from "./hooks/usePanel";
import { useSettings } from "./hooks/useSettings";
import { Compose } from "./components/Compose";
import { Editor } from "./components/Editor";
import { GearIcon } from "./components/Icons";
import { NoteList } from "./components/NoteList";
import { LlmPanel } from "./components/settings/LlmPanel";
import { PairPanel } from "./components/settings/PairPanel";
import { ScanPanel } from "./components/settings/ScanPanel";
import { SettingsPanel } from "./components/settings/SettingsPanel";

type OpenPanel =
  | { kind: "editor"; id: NoteId }
  | { kind: "settings" | "llm" | "pair" | "scan" };

export function App() {
  const { settings, update } = useSettings();
  const { panel, open, close } = usePanel<OpenPanel>();
  // Bumped to reload the note list after a note is added or edited.
  const [reloadKey, setReloadKey] = useState(0);
  const reloadNotes = useCallback(() => setReloadKey((k) => k + 1), []);

  return (
    <>
      <main inert={panel !== null}>
        <Compose
          suggestEnabled={settings?.llm.enabled ?? false}
          transcriptionEnabled={settings?.transcription.enabled ?? false}
          onCreated={reloadNotes}
        />
        <NoteList reloadKey={reloadKey} onOpen={(id) => open({ kind: "editor", id })} />
      </main>

      {panel === null && (
        <button
          id="open-settings"
          type="button"
          className="icon"
          aria-label="Settings"
          onClick={() => open({ kind: "settings" })}
        >
          <GearIcon />
        </button>
      )}

      {panel?.kind === "editor" && <Editor key={panel.id} id={panel.id} onBack={close} onSaved={reloadNotes} />}
      {panel?.kind === "settings" && settings && (
        <SettingsPanel
          settings={settings}
          update={update}
          onBack={close}
          onOpenLlm={() => open({ kind: "llm" })}
          onConnect={(scans) => open({ kind: scans ? "scan" : "pair" })}
        />
      )}
      {panel?.kind === "llm" && settings && (
        <LlmPanel settings={settings} update={update} onBack={close} />
      )}
      {panel?.kind === "pair" && <PairPanel onBack={close} />}
      {panel?.kind === "scan" && <ScanPanel onBack={close} />}
    </>
  );
}
