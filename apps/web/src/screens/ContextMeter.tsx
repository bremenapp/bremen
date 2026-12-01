// The half-moon in the Lead's message box: how full the Lead's context is,
// as a pie. Pressing it opens a popover with every role's context grouped by
// platform: the latest call's last reported prompt over the model's window,
// or "not started". Each role keeps its own conversation, so the numbers do
// not add up.
//
// It reads only the usage report the task view already keeps.
import { useEffect, useMemo, useRef, useState } from "preact/hooks";
import { modelTitle, tokenCount } from "../app/format";
import { providers } from "../app/model";
import { useStore } from "../app/store";
import type { TaskView } from "../app/taskView";
import { teamRoles, type TeamRole } from "../app/teamRoles";
import { RoleTile } from "../ui/RoleTile";
import { Button, providerLetter } from "../ui/common";

export function ContextMeter({ task }: { task: TaskView }) {
  const report = useStore(task.store, (s) => s.report);
  const crew = useStore(task.store, (s) => s.taskCrew);
  const roles = useMemo(() => teamRoles(report, crew, [], (id) => task.roleLabel(id)), [report, crew]);
  const [open, setOpen] = useState(false);
  const host = useRef<HTMLSpanElement>(null);
  const lead = roles.find((role) => role.lead) ?? roles[0];
  if (!lead) return null;
  const fill = share(lead);
  return (
    <span class="context-meter" ref={host}>
      <Button tactile="ghost" class={`context-button${open ? " open" : ""}`} aria-expanded={open}
        aria-label={fill === null ? "Context" : `Context, Lead ${Math.round(fill * 100)}% full`} tip={open ? undefined : "Context"}
        onClick={() => setOpen(!open)}>
        <Pie fill={fill} size={14} />
      </Button>
      {open ? <ContextPopover roles={roles} close={() => setOpen(false)} host={host} /> : null}
    </span>
  );
}

// The share of the window the latest prompt took, or null when unknown.
function share(role: TeamRole): number | null {
  const context = role.context;
  return context && context.window ? Math.min(1, context.tokens / context.window) : null;
}

// Product decision: a 14pt pie, the used share filled in quiet ink on a ring;
// unknown or not started is the ring alone.
function Pie({ fill, size }: { fill: number | null; size: number }) {
  const r = size / 2 - 1;
  const c = size / 2;
  const angle = (fill ?? 0) * 2 * Math.PI;
  const x = c + r * Math.sin(angle);
  const y = c - r * Math.cos(angle);
  return (
    <svg class="context-pie" width={size} height={size} viewBox={`0 0 ${size} ${size}`} aria-hidden="true">
      <circle cx={c} cy={c} r={r} />
      {fill === null || fill === 0 ? null : fill >= 1 ? <circle class="used" cx={c} cy={c} r={r} />
        : <path class="used" d={`M${c} ${c}V${c - r}A${r} ${r} 0 ${fill > 0.5 ? 1 : 0} 1 ${x} ${y}z`} />}
    </svg>
  );
}

// Closes on Escape or a press outside the button and the popover.
function ContextPopover({ roles, close, host }: { roles: readonly TeamRole[]; close: () => void; host: { current: HTMLSpanElement | null } }) {
  useEffect(() => {
    const down = (event: PointerEvent) => { if (!host.current?.contains(event.target as Node)) close(); };
    const key = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      event.preventDefault();
      event.stopPropagation();
      close();
      host.current?.querySelector("button")?.focus();
    };
    document.addEventListener("pointerdown", down, true);
    document.addEventListener("keydown", key, true);
    return () => { document.removeEventListener("pointerdown", down, true); document.removeEventListener("keydown", key, true); };
  }, []);
  const groups = new Map<string, TeamRole[]>();
  for (const role of roles) {
    const provider = role.model?.provider ?? "";
    groups.set(provider, [...(groups.get(provider) ?? []), role]);
  }
  return (
    <div class="context-popover" role="dialog" aria-label="Context">
      <div class="context-title"><span>Context</span><span class="fog">each role keeps its own, on its platform</span></div>
      {[...groups].map(([provider, members]) => (
        <div key={provider} class="context-group">
          {provider ? (
            <div class="context-platform"><span class="usage-tile">{providerLetter(provider)}</span>{providers.name(provider).toUpperCase()}</div>
          ) : null}
          {members.map((role) => (
            <div key={role.id} class={`context-row${role.context ? "" : " idle"}`}>
              <RoleTile symbol={role.symbol ?? "nodes"} size={12} bare />
              <span class="context-name">{role.name}</span>
              <span class="context-model">{role.model ? modelTitle(role.model.model) : ""}</span>
              <span class="context-count">
                {role.context ? <>{tokenCount(role.context.tokens)}{role.context.window ? <> / {tokenCount(role.context.window)}</> : null}</> : "not started"}
              </span>
              <Pie fill={share(role)} size={12} />
            </div>
          ))}
        </div>
      ))}
      <div class="context-foot">Lead holds the thread, so a long conversation fills Lead first. Updated after each turn.</div>
    </div>
  );
}
