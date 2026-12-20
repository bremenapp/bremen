// A role's model and effort wherever they show: one chip where they can be
// changed, one "model · effort" line where they are only read.
import { useState } from "preact/hooks";
import { effortForModel, effortLevel, effortLevels, level } from "../app/effort";
import { effortTitle, modelTitle, sameModel } from "../app/format";
import type { Effort, ModelCapability, ModelIdentity } from "../native/types";
import type { WaitingModel } from "../app/model";
import { modelSections, openNext, openUnder } from "./Chooser";
import { Button, Icon, ProviderMark } from "./common";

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

// Where a model is only read: "Opus 5.5 · high".
export function ModelEffort({ model, effort }: { model: string | null | undefined; effort: Effort | null | undefined }) {
  const value = effortLevel(effort);
  if (!model) return null;
  return (
    <span class="model-effort">
      {value ? `${modelTitle(model)} · ${effortTitle(value)}` : modelTitle(model)}
    </span>
  );
}

// Commit the pair only after a supported effort is known. Closing the second
// list leaves the old role or team override intact.
export function pickModel(chosen: ModelCapability, current: Effort | null | undefined,
  save: (model: ModelIdentity, effort: Effort) => void): void {
  const effort = effortForModel(chosen, current);
  if (effort != null) return save(chosen.model, effort);
  openNext({ emptyMessage: "No effort levels available", sections: [{
    title: `Choose effort for ${modelTitle(chosen.model.model)}`,
    choices: effortLevels(chosen.effort).map(value => ({
      id: value, title: effortTitle(value), pick: () => save(chosen.model, level(value)),
    })),
  }] });
}

// Product decision (E61): where a role's model can be changed, one chip,
// "GPT-6.1 Sol high ⌄", opens one list that picks both. The models come
// first; under a rule, an Effort row holds the levels the role's model
// offers, and picking one keeps the list open. A picked model brings its
// default effort, or keeps the current one when it fits. `note` is one quiet
// line under the Effort row, such as when a change applies.
export function ModelEffortChip({ capabilities, model, effort, label, choose, problem, waiting, note, disabled, why }: {
  capabilities: readonly ModelCapability[]; model: ModelIdentity | null; effort: Effort | null | undefined;
  label: string; choose: (model: ModelIdentity, effort: Effort) => void;
  problem?: (provider: string, account: string) => string | null; waiting?: readonly WaitingModel[];
  note?: string; disabled?: boolean; why?: string;
}) {
  const value = effortLevel(effort);
  const open = (button: HTMLElement) => openUnder(button, {
    width: 300, filterPrompt: "Search models",
    sections: modelSections(capabilities, model, (chosen) => pickModel(chosen, effort, choose), problem, waiting),
    footer: <EffortRow levels={effortLevelsFor(capabilities, model)} value={value} note={note}
      choose={model ? (picked) => choose(model, level(picked)) : undefined} />,
  });
  return (
    <Button class="model-chip" aria-haspopup="listbox" aria-label={label} disabled={disabled} why={why}
      onClick={(event) => open(event.currentTarget)}>
      {model ? <span class="model-chip-name">{modelTitle(model.model)}</span> : <span class="model-chip-name red">Choose a model</span>}
      {value ? <span class="model-chip-effort">{effortTitle(value)}</span> : null}
      <Icon name="chevronDown" size={8} />
    </Button>
  );
}

// The list's last row: "Effort" and the model's levels side by side, the
// chosen one raised. It keeps its own pick so the list shows it at once.
export function EffortRow({ levels, value, choose, note }: {
  levels: readonly string[]; value: string | null; choose?: (value: string) => void; note?: string;
}) {
  const [chosen, setChosen] = useState(value);
  const pick = (name: string) => { if (name === chosen || !choose) return; setChosen(name); choose(name); };
  // A single level still needs a button when the previous effort cannot carry over.
  const selectable = levels.length > 1 || (levels.length === 1 && !levels.includes(chosen ?? ""));
  if (!selectable && !note) return null;
  return (
    <>
      {selectable ? (
        <div class="effort-row">
          <span class="effort-row-label">Effort</span>
          <span class="effort-levels" role="radiogroup" aria-label="Effort" onKeyDown={(event) => {
            // A radio group: ←→ move the choice a step, Home and End to the ends.
            const at = chosen === null ? -1 : levels.indexOf(chosen);
            const next = event.key === "ArrowLeft" ? Math.max(0, at - 1)
              : event.key === "ArrowRight" ? Math.min(levels.length - 1, at + 1)
                : event.key === "Home" ? 0 : event.key === "End" ? levels.length - 1 : null;
            if (next === null) return;
            event.preventDefault();
            event.stopPropagation();
            pick(levels[next]!);
            (event.currentTarget.children[next] as HTMLElement | undefined)?.focus();
          }}>
            {levels.map((name) => (
              <button key={name} type="button" role="radio" aria-checked={name === chosen} disabled={!choose}
                tabIndex={name === chosen || (!levels.includes(chosen ?? "") && name === levels[0]) ? 0 : -1}
                class={`effort-level${name === chosen ? " on" : ""}`}
                onClick={() => pick(name)}>
                {effortTitle(name)}
              </button>
            ))}
          </span>
        </div>
      ) : null}
      {note ? <span class="chooser-foot-note">{note}</span> : null}
    </>
  );
}
