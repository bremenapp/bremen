// Who works on a task, drawn three ways that never look alike: Auto on the
// rubbed brass plate, a team as the group glyph and its name, and one role as
// its tile, name and model with no chip fill.
import type { ComponentChildren } from "preact";
import { modelTitle } from "../app/format";
import type { ModelIdentity, RoleSymbol } from "../native/types";
import { Icon, ProviderMark } from "./common";
import { RoleTile } from "./RoleTile";

// Three seats, fixed in size however many roles the team has.
export function TeamGlyph() {
  return (
    <svg class="team-glyph" width="15" height="15" viewBox="0 0 16 16" aria-hidden="true">
      <rect x="1.4" y="1.4" width="5.6" height="5.6" rx="1.6" />
      <rect x="9" y="1.4" width="5.6" height="5.6" rx="1.6" />
      <rect x="5.2" y="9" width="5.6" height="5.6" rx="1.6" />
    </svg>
  );
}

// Product decision: Auto is a plate of rubbed brass, ivory in light and
// blackened in dark, with the letters cut in. A glint passes once when the
// plate appears with glint set; it never loops.
export function BrassPlate({ glint = false, class: extra, children, ...rest }: {
  glint?: boolean; class?: string; children: ComponentChildren; [attribute: `data-${string}`]: string | boolean;
}) {
  return <span class={`brass-plate${glint ? " glint" : ""}${extra ? ` ${extra}` : ""}`} {...rest}>{children}</span>;
}

const caret = <Icon name="chevronDown" size={8} weight={1.2} />;

// approved: Auto's team is set, so the plate names the team it made.
export function AutoChip({ approved = false, glint = false, menu = true }: { approved?: boolean; glint?: boolean; menu?: boolean }) {
  return (
    <BrassPlate class="chip" glint={glint} data-who-chip="auto">
      {approved ? <TeamGlyph /> : null}
      <span class="plate-word">{approved ? "Auto team" : "Auto"}</span>
      {menu ? caret : null}
    </BrassPlate>
  );
}

export function TeamChip({ name, menu = true }: { name: string; menu?: boolean }) {
  return (
    <span class="chip team-chip" data-who-chip="team">
      <TeamGlyph />
      <span class="chip-title">{name}</span>
      {menu ? caret : null}
    </span>
  );
}

export function RoleChip({ symbol, name, model, menu = true }: {
  symbol: RoleSymbol; name: string; model: ModelIdentity | null; menu?: boolean;
}) {
  return (
    <span class="chip role-chip" data-who-chip="role">
      <RoleTile symbol={symbol} size={22} />
      <span class="chip-title">{name}</span>
      {model ? <ModelLabel model={model} /> : null}
      {menu ? caret : null}
    </span>
  );
}

// A provider dot and the model's name, for a role chip or a role row.
export function ModelLabel({ model }: { model: ModelIdentity }) {
  return <span class="model-label"><ProviderMark provider={model.provider} size={6} />{modelTitle(model.model)}</span>;
}
