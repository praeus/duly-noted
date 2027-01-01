import type { Settings, SettingsPatch, Theme } from "../../lib/api";
import { ForwardIcon } from "../Icons";
import { Panel } from "../Panel";
import { Segmented } from "../Segmented";
import { modelStatusText, useModelStatus } from "../../hooks/useModelStatus";
import { ModelSetting } from "./ModelSetting";
import { NudgeTimes } from "./NudgeTimes";
import { SyncSetting } from "./SyncSetting";

const THEMES: { value: Theme; label: string }[] = [
  { value: "system", label: "System" },
  { value: "light", label: "Light" },
  { value: "dark", label: "Dark" },
];

const ON_OFF: { value: "on" | "off"; label: string }[] = [
  { value: "on", label: "On" },
  { value: "off", label: "Off" },
];

export function SettingsPanel({
  settings,
  update,
  onBack,
  onOpenLlm,
  onConnect,
}: {
  settings: Settings;
  update: (patch: SettingsPatch) => Promise<void>;
  onBack: () => void;
  onOpenLlm: () => void;
  onConnect: (scans: boolean) => void;
}) {
  const transcription = useModelStatus(
    "transcription_status",
    settings.transcription.enabled,
    1000,
    settings.transcription,
  );
  return (
    <Panel onBack={onBack}>
      <div className="setting">
        <span>Theme</span>
        <Segmented
          label="Theme"
          options={THEMES}
          value={settings.appearance.theme}
          onChange={(theme) => update({ appearance: { theme } })}
        />
      </div>

      <div className="setting stacked">
        <span>Nudges</span>
        <NudgeTimes times={settings.nudge.times} onChange={(times) => update({ nudge: { times } })} />
      </div>

      <div className="setting">
        <span>Reminders from text</span>
        <Segmented
          label="Reminders from text"
          options={ON_OFF}
          value={settings.reminders.from_text ? "on" : "off"}
          onChange={(v) => update({ reminders: { from_text: v === "on" } })}
        />
      </div>

      <SyncSetting onConnect={onConnect} />

      <div className="setting">
        <div className="label">
          <span>Transcription</span>
          {settings.transcription.enabled && (
            <small className="status">{modelStatusText(transcription)}</small>
          )}
        </div>
        {/* Off stops transcription and deletes its model files. */}
        <Segmented
          label="Transcription"
          options={ON_OFF}
          value={settings.transcription.enabled ? "on" : "off"}
          onChange={(v) => update({ transcription: { enabled: v === "on" } })}
        />
      </div>

      <ModelSetting llm={settings.llm} onChange={(llm) => update({ llm })} />

      {settings.llm.enabled && (
        <div className="setting">
          <button type="button" className="link-row" onClick={onOpenLlm}>
            Advanced LLM settings
            <ForwardIcon />
          </button>
        </div>
      )}
    </Panel>
  );
}
