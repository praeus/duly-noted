import { useEffect, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { listModels, type LlmSettings, type ModelPreset, type ModelStatus } from "../../lib/api";
import { formatSize } from "../../lib/format";
import { downloadPercent, useModelStatus } from "../../hooks/useModelStatus";
import { useToast } from "../Toast";

// Android's file picker gives content URIs, not paths: there, use a URL.
const canBrowse = !/Android/i.test(navigator.userAgent);

function statusText(status: ModelStatus | null): string {
  switch (status?.state) {
    case "downloading": {
      const percent = downloadPercent(status);
      return percent === null ? "Downloading" : `Downloading ${percent}%`;
    }
    case "loading":
      return "Loading";
    case "failed":
      return status.error;
    default:
      return "";
  }
}

/**
 * Pick the model behind Suggest: none (stops it and deletes its files), a
 * preset, or a custom GGUF by URL or file.
 */
export function ModelSetting({
  llm,
  onChange,
}: {
  llm: LlmSettings;
  onChange: (patch: Partial<LlmSettings>) => void;
}) {
  const { report } = useToast();
  const [presets, setPresets] = useState<ModelPreset[]>([]);
  // Choosing "Custom GGUF…" waits for a URL or file before switching.
  const [choosingCustom, setChoosingCustom] = useState(false);
  const [customModel, setCustomModel] = useState(llm.custom_model ?? "");
  const status = useModelStatus("llm_status", llm.enabled, 1000, llm);

  useEffect(() => {
    listModels().then(setPresets).catch(report);
  }, [report]);

  useEffect(() => {
    setChoosingCustom(false);
    setCustomModel(llm.custom_model ?? "");
  }, [llm]);

  const applyCustom = (path: string) => onChange({ enabled: true, model: "custom", custom_model: path });

  const browse = async () => {
    try {
      const path = await open({
        multiple: false,
        directory: false,
        filters: [{ name: "GGUF", extensions: ["gguf"] }],
      });
      if (path) {
        setCustomModel(path);
        applyCustom(path);
      }
    } catch (err) {
      report(err);
    }
  };

  const selected = choosingCustom ? "custom" : llm.enabled ? llm.model : "none";
  const showCustom = selected === "custom";

  return (
    <div className="setting stacked">
      <label htmlFor="model">Model</label>
      <select
        id="model"
        value={selected}
        onChange={(e) => {
          const value = e.target.value;
          if (value === "none") onChange({ enabled: false });
          else if (value === "custom") setChoosingCustom(true);
          else onChange({ enabled: true, model: value });
        }}
      >
        <option value="none">No model</option>
        {presets.map((p) => (
          <option key={p.id} value={p.id}>
            {`${p.name} · ${formatSize(p.size_mb)} · ${p.note}`}
          </option>
        ))}
        <option value="custom">Custom GGUF…</option>
      </select>
      {showCustom && (
        <form
          className="inline-form"
          onSubmit={(e) => {
            e.preventDefault();
            applyCustom(customModel.trim());
          }}
        >
          <input
            type="text"
            placeholder="GGUF URL or file path"
            spellCheck={false}
            aria-label="GGUF URL or file path"
            autoFocus={choosingCustom}
            value={customModel}
            onChange={(e) => setCustomModel(e.target.value)}
          />
          {canBrowse && (
            <button type="button" onClick={browse}>
              Browse
            </button>
          )}
          <button type="submit">Use</button>
        </form>
      )}
      {llm.enabled && <small className="status">{statusText(status)}</small>}
    </div>
  );
}
