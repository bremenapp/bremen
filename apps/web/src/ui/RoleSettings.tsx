// A role's model and effort as Teams and the team proposal show them.
import { useState } from "preact/hooks";
import { effortForModel, effortLevels } from "../app/effort";
import { capitalized, modelTitle, sameModel } from "../app/format";
import type { Effort, ModelCapability, ModelIdentity } from "../native/types";
import { Chooser, modelSections } from "./Chooser";
import { Icon, ProviderMark, providerColors } from "./common";

export function ModelName({ model }: { model: ModelIdentity | null }) {
  if (!model) return <span class="model-name red">Choose a model</span>;
  return (
    <span class="model-name">
      <ProviderMark provider={model.provider} size={6} />
      <span class="model-name-title">{modelTitle(model.model)}</span>
    </span>
  );
}

// The effort levels the chosen model offers; none before a model is chosen.
export function effortLevelsFor(capabilities: readonly ModelCapability[], model: ModelIdentity | null | undefined): readonly string[] {
  return effortLevels(capabilities.find((c) => sameModel(c.model, model))?.effort);
}

// Picking a model keeps the effort when the new model supports it.
export function ModelChooser({ capabilities, model, effort, label, choose }: {
  capabilities: readonly ModelCapability[]; model: ModelIdentity | null; effort: Effort | null | undefined;
  label: string; choose: (model: ModelIdentity, effort: Effort | null) => void;
}) {
  return (
    <Chooser width={260} filterPrompt="Filter models" tactile="ghost" label={label}
      sections={() => modelSections(capabilities, model, (chosen) => choose(chosen.model, effortForModel(chosen, effort)))}>
      <span class="model-choice">
        <ModelName model={model} />
        <span class="quiet"><Icon name="chevronDown" size={8} /></span>
      </span>
    </Chooser>
  );
}

// Product decision: effort is a rail with a stop per level, 240pt on a role's
// page and 72pt with a thin line and small knob (`compact`) on a proposal row.
// It takes the model's provider color; the fill stands for the stops it passed,
// so only the stops ahead show. Names show only while it is being
// changed; at rest it stays still and unlabeled. Without `choose` it only shows.
export function EffortRail({ width, compact = false, levels, model, value, choose }: {
  width: number; compact?: boolean; levels: readonly string[]; model: ModelIdentity | null;
  value: string | null; choose?: (value: string) => void;
}) {
  const [dragging, setDragging] = useState(false);
  const tint = (model && providerColors(model.provider)[0]) ?? "var(--ink)";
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
    <div class={`effort-rail${dragging ? " dragging" : ""}${still ? " still" : ""}${compact ? " compact" : ""}`} role="slider" tabIndex={still ? -1 : 0}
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
      {levels.map((_, stop) => stop > index && (
        <span key={stop} class="effort-stop" style={{ left: x(stop) - 2 }} />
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
