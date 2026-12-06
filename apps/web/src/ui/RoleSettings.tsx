// A role's model and effort as Teams and the team proposal show them.
import { useEffect, useRef } from "preact/hooks";
import { effortForModel, effortLevels } from "../app/effort";
import { effortTitle, modelTitle, sameModel } from "../app/format";
import type { Effort, ModelCapability, ModelIdentity } from "../native/types";
import { Chooser, modelSections, type WaitingModel } from "./Chooser";
import { Icon, ProviderMark, providerTint } from "./common";
import { radioKey, radioStop } from "./focus";

// `plain` drops the platform mark where no list of platforms is shown, as a
// team's rows and a role's record do (E02).
export function ModelName({ model, plain = false }: { model: ModelIdentity | null; plain?: boolean }) {
  if (!model) return <span class="model-name red">Choose a model</span>;
  return (
    <span class="model-name">
      {plain ? null : <ProviderMark provider={model.provider} size={6} />}
      <span class="model-name-title">{modelTitle(model.model)}</span>
    </span>
  );
}

// The effort levels the chosen model offers; none before a model is chosen.
export function effortLevelsFor(capabilities: readonly ModelCapability[], model: ModelIdentity | null | undefined): readonly string[] {
  return effortLevels(capabilities.find((c) => sameModel(c.model, model))?.effort);
}

// Picking a model keeps the effort when the new model supports it.
export function ModelChooser({ capabilities, model, effort, label, choose, problem, waiting, plain = false }: {
  capabilities: readonly ModelCapability[]; model: ModelIdentity | null; effort: Effort | null | undefined;
  label: string; choose: (model: ModelIdentity, effort: Effort | null) => void;
  problem?: (provider: string, account: string) => string | null; waiting?: readonly WaitingModel[]; plain?: boolean;
}) {
  return (
    <Chooser width={260} filterPrompt="Filter models" tactile="ghost" label={label}
      sections={() => modelSections(capabilities, model, (chosen) => choose(chosen.model, effortForModel(chosen, effort)), problem, waiting)}>
      <span class="model-choice">
        <ModelName model={model} plain={plain} />
        <span class="quiet"><Icon name="chevronDown" size={8} /></span>
      </span>
    </Chooser>
  );
}

// Product decision: effort is a segmented control whose segments are the
// levels the model offers, named, so a level is one press (or the arrow keys,
// Home, End) and the current one always shows. The model's highest level is
// charged: its segment fills with the provider's colour while a
// brass-and-provider ring turns around it and light sweeps across, and choosing
// it makes the segment pop. `compact` is the proposal row's smaller size.
// Without `choose` only the current level shows, as one still chip without the
// moving ring and light. Reduce Motion keeps the fill and ring still.
export function EffortControl({ compact = false, label = "Effort", levels, model, value, choose }: {
  compact?: boolean; label?: string; levels: readonly string[]; model: ModelIdentity | null;
  value: string | null; choose?: (value: string) => void;
}) {
  const group = useRef<HTMLDivElement>(null);
  const tint = model ? providerTint(model.provider) : "var(--ink)";
  // -1 while no level is chosen; the first segment still takes Tab.
  const index = levels.indexOf(value ?? "");
  const top = levels.length > 1 && index === levels.length - 1;
  // The pop plays when the value changes into the highest level, also with a
  // new model, but not when the control is first drawn.
  const before = useRef({ value, top });
  useEffect(() => {
    const was = before.current;
    before.current = { value, top };
    if (!top || was.top || was.value === value || matchMedia("(prefers-reduced-motion: reduce)").matches) return;
    group.current?.querySelector(".top")?.animate(POP, { duration: 500, easing: "cubic-bezier(0.3, 1.7, 0.5, 1)" });
  }, [value, top]);
  const size = compact ? " compact" : "";
  if (!choose) {
    return (
      <span class={`effort${size} still`} style={{ "--tint": tint }}>
        <span class={`effort-segment${value ? " on" : ""}${top ? " top" : ""}`}>
          <span class="hidden-label">{label}, </span>{value ? effortTitle(value) : "None"}
        </span>
      </span>
    );
  }
  const pick = (stop: number) => {
    if (levels[stop] !== value) choose(levels[stop]!);
    (group.current?.children[stop] as HTMLElement | undefined)?.focus();
  };
  const tabbable = radioStop(index, levels.length);
  return (
    <div ref={group} class={`effort${size}`} role="radiogroup" aria-label={label} style={{ "--tint": tint }}
      onKeyDown={(event) => {
        // Levels are a scale, so the arrows stop at its ends.
        const to = radioKey(event.key, tabbable, levels.length, false);
        if (to === null) return;
        event.preventDefault();
        pick(to);
      }}>
      {levels.map((name, stop) => {
        const on = stop === index;
        return (
          <button key={name} type="button" role="radio" aria-checked={on} tabIndex={stop === tabbable ? 0 : -1}
            class={`effort-segment${on ? " on" : ""}${on && top ? " top" : ""}`} onClick={() => pick(stop)}>
            {effortTitle(name)}
          </button>
        );
      })}
    </div>
  );
}
// Choosing the highest level: the segment pops.
const POP: Keyframe[] = [{ transform: "scale(0.86)" }, { transform: "scale(1.08)", offset: 0.6 }, { transform: "scale(1)" }];
