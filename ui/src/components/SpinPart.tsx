import { useEffect, useRef, type KeyboardEvent, type PointerEvent, type ReactNode, type RefObject } from "react";
import { ChevronDownIcon, ChevronUpIcon } from "./Icons";

/** Handles the up and down arrow keys; true if it did. */
export function arrows(e: KeyboardEvent, step: (dir: 1 | -1) => void): boolean {
  if (e.key !== "ArrowUp" && e.key !== "ArrowDown") return false;
  e.preventDefault();
  step(e.key === "ArrowUp" ? 1 : -1);
  return true;
}

/** One part of a picker: its value between an up and a down arrow. */
export function SpinPart({
  partRef,
  label,
  text,
  valueNow,
  range,
  width,
  onStep,
  onKeyDown,
  onBlur,
}: {
  partRef?: RefObject<HTMLSpanElement | null>;
  label: string;
  text: string;
  valueNow?: number;
  range?: [number, number];
  /** Width in characters, so the picker does not jump as the text changes. */
  width?: number;
  onStep: (dir: 1 | -1) => void;
  onKeyDown: (e: KeyboardEvent) => void;
  onBlur?: () => void;
}) {
  return (
    <div className="time-part">
      <StepButton label={`${label} up`} onStep={() => onStep(1)}>
        <ChevronUpIcon />
      </StepButton>
      <span
        ref={partRef}
        className="time-value"
        style={width ? { minWidth: `${width}ch` } : undefined}
        role="spinbutton"
        tabIndex={0}
        aria-label={label}
        aria-valuenow={valueNow}
        aria-valuemin={range?.[0]}
        aria-valuemax={range?.[1]}
        aria-valuetext={text}
        onKeyDown={onKeyDown}
        onBlur={onBlur}
      >
        {text}
      </span>
      <StepButton label={`${label} down`} onStep={() => onStep(-1)}>
        <ChevronDownIcon />
      </StepButton>
    </div>
  );
}

/** An arrow button that steps once on press, then repeats while held. */
function StepButton({ label, onStep, children }: { label: string; onStep: () => void; children: ReactNode }) {
  const step = useRef(onStep);
  step.current = onStep;
  const timer = useRef<number | undefined>(undefined);

  const stop = () => {
    window.clearTimeout(timer.current);
    window.clearInterval(timer.current);
  };
  useEffect(() => stop, []);

  const start = (e: PointerEvent) => {
    if (e.button !== 0) return;
    e.preventDefault(); // keep focus where it is
    step.current();
    timer.current = window.setTimeout(() => {
      timer.current = window.setInterval(() => step.current(), 90);
    }, 400);
  };

  return (
    <button
      type="button"
      className="icon time-step"
      tabIndex={-1}
      aria-label={label}
      onPointerDown={start}
      onPointerUp={stop}
      onPointerLeave={stop}
      onPointerCancel={stop}
    >
      {children}
    </button>
  );
}
