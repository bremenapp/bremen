// Who works on a task, drawn three ways that never look alike: Auto on the
// rubbed brass plate, a team as the group glyph and its name, and one role as
// its tile, name and model with no chip fill.
import type { ComponentChildren } from "preact";
import { modelTitle } from "../app/format";
import type { ModelIdentity, RoleSymbol } from "../native/types";
import { Icon, ProviderMark } from "./common";
import { RoleTile, tileRadius } from "./RoleTile";

// Three seats, fixed in size however many roles the team has.
export function TeamGlyph({ size = 15 }: { size?: number }) {
  return (
    <svg class="team-glyph" width={size} height={size} viewBox="0 0 16 16" aria-hidden="true">
      <rect x="1.4" y="1.4" width="5.6" height="5.6" rx="1.6" />
      <rect x="9" y="1.4" width="5.6" height="5.6" rx="1.6" />
      <rect x="5.2" y="9" width="5.6" height="5.6" rx="1.6" />
    </svg>
  );
}

// The group glyph on a role's tile, where team and role marks stand in one
// column, so both have one weight and their names line up.
export function TeamTile({ size }: { size: number }) {
  return (
    <span class="role-tile" style={{ width: size, height: size, borderRadius: tileRadius(size) }} aria-hidden="true">
      <TeamGlyph size={size * 0.64} />
    </span>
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

const caret = <Icon name="chevronDown" size={8} />;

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
      {/* Product decision: a role chip names the model alone, without the provider dot. */}
      {model ? <span class="model-label">{modelTitle(model.model)}</span> : null}
      {menu ? caret : null}
    </span>
  );
}

// A provider dot and the model's name, for a role row.
export function ModelLabel({ model }: { model: ModelIdentity }) {
  return <span class="model-label"><ProviderMark provider={model.provider} size={6} />{modelTitle(model.model)}</span>;
}
