// The Record tab's facts: the tokens each role of the task used, call by call,
// read from the task's usage report. A call is one attempt; the one working is
// the core's lease holder, so a Lead waiting on a role it called is not.
import type { AttemptDiffReply, ControlSnapshot, FileChange, ModelIdentity, RoleSymbol, TaskUsageReport } from "../native/types";
import type { TaskCrew } from "./model";

export interface RecordCall {
  readonly attempt: number;
  // Counted from 1 within the role.
  readonly n: number;
  readonly started: number;
  readonly ended: number | null;
  readonly tokens: number;
  readonly working: boolean;
  readonly writes: boolean;
}

export interface RecordRole {
  readonly id: string;
  readonly name: string;
  readonly symbol: RoleSymbol | null;
  readonly model: ModelIdentity | null;
  readonly tokens: number;
  readonly working: boolean;
  readonly calls: readonly RecordCall[];
}

type Attempt = TaskUsageReport["attempts"][number];

// Input and output of every meter; cache and reasoning counts are part of them.
function attemptTokens(item: Attempt): number {
  return item.usage.reduce((sum, meter) => sum + (meter.input_tokens ?? 0) + (meter.output_tokens ?? 0), 0);
}

// The call holding the task's lease: a delegated role call, else the Lead's
// open call while the task runs.
export function workingAttempt(control: ControlSnapshot | null, report: TaskUsageReport | null): number | null {
  if (!control?.running) return null;
  if (control.running_role) return control.running_role.attempt_id;
  return report?.attempts.findLast((a) => a.attempt.ended_ms == null && a.attempt.parent_attempt == null)?.attempt.id ?? null;
}

// One role per crew member in the team's order, then any role that ran
// without being in the crew, in the order it first ran.
export function recordRoles(
  report: TaskUsageReport | null, crew: TaskCrew | null, working: number | null,
  label: (id: string) => { name: string; symbol: RoleSymbol | null },
): RecordRole[] {
  const attempts = report?.attempts ?? [];
  const byRole = new Map<string, Attempt[]>();
  for (const member of crew?.members ?? []) byRole.set(member.id, []);
  for (const item of attempts) {
    const role = item.attempt.assignment.role;
    const list = byRole.get(role);
    if (list) list.push(item); else byRole.set(role, [item]);
  }
  return [...byRole].map(([id, items]) => {
    const member = crew?.members.find((m) => m.id === id);
    const named = member ?? label(id);
    const calls = items.map((item, index): RecordCall => ({
      attempt: item.attempt.id,
      n: index + 1,
      started: item.attempt.started_ms,
      ended: item.attempt.ended_ms,
      tokens: attemptTokens(item),
      working: item.attempt.id === working,
      writes: item.attempt.assignment.writes_workspace,
    }));
    return {
      id,
      name: named.name,
      symbol: named.symbol,
      model: member?.model ?? items.at(-1)?.attempt.assignment.model ?? null,
      tokens: calls.reduce((sum, call) => sum + call.tokens, 0),
      working: calls.some((call) => call.working),
      calls,
    };
  });
}

// Product decision: the columns scale to the tallest role, but never below
// 100K tokens, so a task's first columns start short and grow.
export const RECORD_FLOOR = 100_000;
export function recordScale(roles: readonly RecordRole[]): number {
  return Math.max(RECORD_FLOOR, ...roles.map((role) => role.tokens));
}

export interface RoleFile {
  readonly file: FileChange;
  // The latest call that changed the file, whose diff opens.
  readonly attempt: number;
  readonly start: string;
  readonly end: string;
}
export type CallFiles = Pick<AttemptDiffReply, "attempt_id" | "start_commit" | "end_commit" | "files">;

const add = (a?: number | null, b?: number | null) => a == null && b == null ? null : (a ?? 0) + (b ?? 0);

// A role's files across its calls, once per path: lines are the role's own,
// summed over the calls that changed the path, and the status is the latest
// call's. Calls listed oldest first.
export function roleFiles(calls: readonly CallFiles[]): RoleFile[] {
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
