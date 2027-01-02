import type { ComponentChildren } from "preact";
import { tipped } from "./tips";

// Two or three choices with a pill that slides to the selected one. A choice
// drawn as an icon names itself in its third field, for VoiceOver and the tip.
export function Segments<Value extends string>({ options, value, choose, width, disabled }: {
  options: readonly (readonly [Value, ComponentChildren] | readonly [Value, ComponentChildren, string])[];
  value: Value;
  choose: (value: Value) => void;
  width?: number;
  disabled?: boolean;
}) {
  const index = Math.max(0, options.findIndex(([option]) => option === value));
  return (
    <div class="segments" role="tablist" style={{ width, gridTemplateColumns: `repeat(${options.length}, 1fr)` }}>
      <span class="segments-pill" style={{ width: `calc((100% - 4px) / ${options.length})`, transform: `translateX(${index * 100}%)` }} />
      {options.map(([option, title, label]) => (
        <button type="button" key={option} disabled={disabled} role="tab" aria-selected={option === value} aria-label={label} {...tipped(label ?? null)}
          class={`segment${option === value ? " on" : ""}`} onClick={() => choose(option)}>
          {title}
        </button>
      ))}
    </div>
  );
}
