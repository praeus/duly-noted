import { useEffect, useState } from "react";
import { useCommitOnLeave } from "../../hooks/useCommitOnLeave";

/**
 * A number setting, saved on Enter, when it loses focus or when its panel
 * closes. A value out of range goes back to the saved one. With `emptyLabel`,
 * the field may be left empty (saved as null) and shows that label as its
 * placeholder.
 */
export function NumberField({
  id,
  label,
  value,
  min,
  max,
  step = 1,
  emptyLabel,
  onChange,
}: {
  id: string;
  label: string;
  value: number | null;
  min: number;
  max: number;
  step?: number;
  emptyLabel?: string;
  onChange: (value: number | null) => void;
}) {
  const [draft, setDraft] = useState(value === null ? "" : String(value));

  useEffect(() => setDraft(value === null ? "" : String(value)), [value]);

  const commit = () => {
    const text = draft.trim();
    if (text === "" && emptyLabel !== undefined) {
      if (value !== null) onChange(null);
      return;
    }
    const n = Number(text);
    const whole = step >= 1 ? Number.isInteger(n) : true;
    if (text === "" || !Number.isFinite(n) || n < min || n > max || !whole) {
      setDraft(value === null ? "" : String(value));
      return;
    }
    if (n !== value) onChange(n);
  };
  useCommitOnLeave(commit);

  return (
    <div className="setting">
      <label htmlFor={id}>{label}</label>
      <input
        id={id}
        className="number"
        type="number"
        inputMode={step >= 1 ? "numeric" : "decimal"}
        min={min}
        max={max}
        step={step}
        placeholder={emptyLabel}
        value={draft}
        onChange={(e) => setDraft(e.target.value)}
        onBlur={commit}
        onKeyDown={(e) => {
          if (e.key === "Enter") e.currentTarget.blur();
        }}
      />
    </div>
  );
}
