import { useEffect, useState } from "react";
import { useCommitOnLeave } from "../../hooks/useCommitOnLeave";
import type { LlmSettings, Settings, SettingsPatch } from "../../lib/api";
import { Panel } from "../Panel";
import { NumberField } from "./NumberField";

/** Fields of `llm` this panel sets; Reset puts them back to their defaults. */
const ADVANCED: (keyof LlmSettings)[] = [
  "sample_size",
  "sample_window",
  "temperature",
  "top_k",
  "top_p",
  "max_tokens",
  "seed",
  "context_size",
  "threads",
];

/** The Suggest prompt and every setting of the language model. */
export function LlmPanel({
  settings: { llm, suggest },
  update,
  onBack,
}: {
  settings: Settings;
  update: (patch: SettingsPatch) => void;
  onBack: () => void;
}) {
  const [prompt, setPrompt] = useState(suggest.prompt);

  useEffect(() => setPrompt(suggest.prompt), [suggest.prompt]);

  const savePrompt = () => {
    const text = prompt.trim();
    if (text === "") setPrompt(suggest.prompt);
    else if (text !== suggest.prompt) update({ suggest: { prompt: text } });
  };
  useCommitOnLeave(savePrompt);

  const number = (field: keyof LlmSettings) => (value: number | null) => 
    update({ llm: { [field]: value } });

  return (
    <Panel onBack={onBack}>
      <div className="setting stacked">
        <label htmlFor="suggest-prompt">Suggest prompt</label>
        <textarea
          id="suggest-prompt"
          className="prompt"
          rows={6}
          value={prompt}
          onChange={(e) => setPrompt(e.target.value)}
          onBlur={savePrompt}
        />
      </div>

      <NumberField
        id="sample-size"
        label="Notes shown"
        value={llm.sample_size}
        min={1}
        max={Math.min(100, llm.sample_window)}
        onChange={number("sample_size")}
      />
      <NumberField
        id="sample-window"
        label="From the latest"
        value={llm.sample_window}
        min={llm.sample_size}
        max={1000}
        onChange={number("sample_window")}
      />
      <NumberField
        id="temperature"
        label="Temperature"
        value={llm.temperature}
        min={0}
        max={2}
        step={0.1}
        onChange={number("temperature")}
      />
      <NumberField id="top-k" label="Top K" value={llm.top_k} min={1} max={1000} onChange={number("top_k")} />
      <NumberField
        id="top-p"
        label="Top P"
        value={llm.top_p}
        min={0.01}
        max={1}
        step={0.05}
        onChange={number("top_p")}
      />
      <NumberField
        id="max-tokens"
        label="Max tokens"
        value={llm.max_tokens}
        min={1}
        max={4096}
        onChange={number("max_tokens")}
      />
      <NumberField
        id="seed"
        label="Seed"
        value={llm.seed}
        min={0}
        max={4294967295}
        emptyLabel="Random"
        onChange={number("seed")}
      />
      <NumberField
        id="context-size"
        label="Context size"
        value={llm.context_size}
        min={256}
        max={32768}
        onChange={number("context_size")}
      />
      <NumberField
        id="threads"
        label="Threads"
        value={llm.threads}
        min={1}
        max={64}
        emptyLabel="Auto"
        onChange={number("threads")}
      />

      <div className="setting">
        <button
          type="button"
          onClick={() =>
            update({
              llm: Object.fromEntries(ADVANCED.map((f) => [f, null])),
              suggest: { prompt: null },
            })
          }
        >
          Reset to defaults
        </button>
      </div>
    </Panel>
  );
}
