// The task's roles as the Team tab and the context popover show them: the
// tokens each used, call by call, and how full its latest call's context is,
// read from the task's usage report. A call is one attempt; the calls working
// are the running role calls and the Lead's open call beside them.
import type { AttemptFileList, ControlSnapshot, Effort, FileChange, ModelIdentity, RoleSymbol, TaskUsageReport } from "../native/types";
import type { TaskCrew } from "./model";

export function leadMember(crew: TaskCrew | null) {
  return crew?.members.find(member => member.lead) ?? null;
}

export function roleMember(crew: TaskCrew | null, id: string) {
  return crew?.members.find(member => member.id === id) ?? null;
}

export interface TeamCall {
  readonly attempt: number;
  readonly started: number;
  readonly ended: number | null;
  readonly tokens: number;
  readonly working: boolean;
  readonly writes: boolean;
}

export interface TeamRole {
  readonly id: string;
  readonly name: string;
  readonly symbol: RoleSymbol | null;
  readonly model: ModelIdentity | null;
  readonly effort: Effort | null;
  readonly lead: boolean;
  readonly tokens: number | null;
  readonly working: boolean;
  readonly calls: readonly TeamCall[];
  // The latest call's last reported prompt and the model's window; null until
  // a call reports them.
  readonly context: { readonly tokens: number; readonly window: number | null } | null;
}

type Attempt = TaskUsageReport["attempts"][number];

// Input and output of every meter; cache and reasoning counts are part of them.
export function callTokens(item: Attempt): number {
  return item.usage.reduce((sum, meter) => sum + (meter.input_tokens ?? 0) + (meter.output_tokens ?? 0), 0);
}

// The calls at work while the task runs: every running role call, and the
// Lead's open call, which works beside them.
export function workingAttempts(control: ControlSnapshot | null, report: TaskUsageReport | null): readonly number[] {
  if (!control?.running) return [];
  const lead = report?.attempts.findLast((a) => a.attempt.ended_ms == null && a.attempt.parent_attempt == null)?.attempt.id;
  return [...(lead == null ? [] : [lead]), ...(control.running_roles ?? []).map((role) => role.attempt_id)];
}

export function sameAttempts(a: readonly number[], b: readonly number[]): boolean {
  return a.length === b.length && a.every((id, i) => id === b[i]);
}

// One role per crew member in the team's order, then any role that ran
// without being in the crew, in the order it first ran.
export function teamRoles(
  report: TaskUsageReport | null, crew: TaskCrew | null, working: readonly number[],
  label: (id: string) => { name: string; symbol: RoleSymbol | null },
): TeamRole[] {
  const attempts = report?.attempts ?? [];
  const byRole = new Map<string, Attempt[]>();
  const members = new Map((crew?.members ?? []).map((member) => [member.id, member]));
  for (const id of members.keys()) byRole.set(id, []);
  for (const item of attempts) {
    const role = item.attempt.assignment.role;
    const list = byRole.get(role);
    if (list) list.push(item); else byRole.set(role, [item]);
  }
  return [...byRole].map(([id, items]) => {
    const member = members.get(id);
    const named = member ?? label(id);
    const calls = items.map((item): TeamCall => ({
      attempt: item.attempt.id,
      started: item.attempt.started_ms,
      ended: item.attempt.ended_ms,
      tokens: callTokens(item),
      working: working.includes(item.attempt.id),
      writes: item.attempt.assignment.writes_workspace,
    }));
    return {
      id,
      name: named.name,
      symbol: named.symbol,
      model: member?.model ?? items.at(-1)?.attempt.assignment.model ?? null,
      effort: member?.effort ?? items.at(-1)?.attempt.assignment.selection?.effort ?? null,
      lead: member?.lead ?? items.some((item) => item.attempt.parent_attempt == null),
      context: latestContext(items),
      tokens: items.some(item => item.usage.some(m => m.input_tokens != null || m.output_tokens != null))
        ? calls.reduce((sum, call) => sum + call.tokens, 0) : null,
      working: calls.some((call) => call.working),
      calls,
    };
  });
}

// The last meter of the latest call that reported its prompt size.
function latestContext(items: readonly Attempt[]): TeamRole["context"] {
  for (const item of [...items].reverse()) {
    const meter = item.usage.findLast((m) => m.context_tokens != null);
    if (meter) return { tokens: meter.context_tokens!, window: meter.context_window ?? null };
  }
  return null;
}

export interface RoleFile {
  readonly file: FileChange;
  // The latest call that changed the file, whose diff opens.
  readonly attempt: number;
  readonly start: string;
  readonly end: string;
}

const add = (a?: number | null, b?: number | null) => a == null && b == null ? null : (a ?? 0) + (b ?? 0);

// A role's files across its calls, once per path: lines are the role's own,
// summed over the calls that changed the path, and the status is the latest
// call's. Calls listed oldest first.
export function roleFiles(calls: readonly AttemptFileList[]): RoleFile[] {
  const files = new Map<string, RoleFile>();
  for (const call of calls) {
    for (const file of call.files) {
      const before = files.get(file.display_path)?.file;
      files.set(file.display_path, {
        file: before ? { ...file, additions: add(before.additions, file.additions), deletions: add(before.deletions, file.deletions) } : file,
        attempt: call.attempt_id, start: call.start_commit, end: call.end_commit,
      });
    }
  }
  return [...files.values()];
}
