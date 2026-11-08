// A role's model and effort as Teams and the team proposal show them.
import { useState } from "preact/hooks";
import { capitalized, modelTitle } from "../app/format";
import type { ModelIdentity } from "../native/types";
import { ProviderMark } from "./common";

export function ModelName({ model }: { model: ModelIdentity | null }) {
  if (!model) return <span class="model-name red">Choose a model</span>;
  return (
    <span class="model-name">
      <ProviderMark provider={model.provider} size={6} />
      <span class="model-name-title">{modelTitle(model.model)}</span>
    </span>
  );
}

// Product decision: effort is a rail with a stop per level, 240pt on a role's
// page and 72pt on a proposal row. Names show only while it is being changed;
// at rest it stays still and unlabeled. Without `choose` it only shows.
// Narrower rails get a thin line and a small knob, as on a proposal row.
const COMPACT = 120;
export function EffortRail({ width, levels, tint, value, choose }: {
  width: number; levels: readonly string[]; tint: string; value: string | null; choose?: (value: string) => void;
}) {
  const [dragging, setDragging] = useState(false);
  const index = Math.max(0, levels.indexOf(value ?? ""));
  const step = width / Math.max(1, levels.length - 1);
  const x = (stop: number) => step * stop;
  const pick = (stop: number) => {
    const bounded = Math.min(levels.length - 1, Math.max(0, stop));
    if (choose && levels[bounded] !== value) choose(levels[bounded]!);
  };
  const track = (event: PointerEvent) => {
    const box = (event.currentTarget as HTMLElement).getBoundingClientRect();
    pick(Math.round((event.clientX - box.left) / step));
  };
  const still = !choose;
  return (
    <div class={`effort-rail${dragging ? " dragging" : ""}${still ? " still" : ""}${width < COMPACT ? " compact" : ""}`} role="slider" tabIndex={still ? -1 : 0}
      aria-label="Effort" aria-readonly={still} aria-valuemin={0} aria-valuemax={levels.length - 1} aria-valuenow={index}
      aria-valuetext={capitalized(value ?? "")}
      style={{ width }}
      onPointerDown={still ? undefined : (event) => { event.currentTarget.setPointerCapture(event.pointerId); setDragging(true); track(event); }}
      onPointerMove={(event) => { if (dragging) track(event); }}
      onPointerUp={() => setDragging(false)}
      onPointerCancel={() => setDragging(false)}
      onKeyDown={(event) => {
        if (!still && (event.key === "ArrowLeft" || event.key === "ArrowRight")) {
          event.preventDefault();
          pick(index + (event.key === "ArrowRight" ? 1 : -1));
        }
      }}>
      <span class="effort-track" />
      <span class="effort-fill" style={{ width: Math.max(4, x(index)), background: tint }} />
      {levels.map((_, stop) => (
        <span key={stop} class={`effort-stop${stop < index ? " passed" : ""}`} style={{ left: x(stop) - 2, opacity: stop === index ? 0 : 1 }} />
      ))}
      <span class="effort-thumb" style={{ transform: `translateX(${x(index)}px)` }} />
      {dragging ? levels.map((name, stop) => (
        <span key={name} class={`effort-name${stop === index ? " on" : ""}`} style={{ left: Math.min(Math.max(x(stop), 18), width - 18) }}>
          {capitalized(name)}
        </span>
      )) : null}
    </div>
  );
}
