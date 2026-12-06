// The Lead cites the role call a claim rests on as a Markdown link to
// `#call-<attempt_id>`, an id Bremen gave it with the call's report. The link
// opens that call's conversation in the pane's role tab, loading the items around a call
// that is not loaded (TaskView.callEntry). Only the id the Lead wrote is read,
// never the words around it, and an id that names no role call of this task
// opens nothing.
import { replyAttempts, type TrunkEntry } from "./thread";

const CITATION = /^#call-(\d{1,15})$/;

// The attempt an href cites, or null for any other href.
export function citedAttempt(href: string | null): number | null {
  const match = href === null ? null : CITATION.exec(href);
  return match ? Number(match[1]) : null;
}

export interface CitedCall {
  // The thread entry that opens the role conversation.
  readonly entry: string;
  readonly role: string;
}

// The loaded role calls by attempt id. A direct reply to a call opens that
// call's conversation, where the reply is.
export function citedCalls(items: readonly TrunkEntry[]): ReadonlyMap<number, CitedCall> {
  const calls = new Map<number, CitedCall>();
  for (const item of items) {
    if (!("branch" in item.value)) continue;
    const branch = item.value.branch._0;
    const call = { entry: item.id, role: branch.role };
    calls.set(branch.attemptID, call);
    for (const reply of replyAttempts(branch)) calls.set(reply.attemptID, call);
  }
  return calls;
}

export function sameCalls(a: ReadonlyMap<number, CitedCall>, b: ReadonlyMap<number, CitedCall>): boolean {
  if (a.size !== b.size) return false;
  for (const [attempt, call] of a) {
    const other = b.get(attempt);
    if (other?.entry !== call.entry || other.role !== call.role) return false;
  }
  return true;
}

// The model a loaded role call, or a direct reply to one, ran on; null when
// the call is not loaded.
export function callModel(items: readonly TrunkEntry[], attempt: number): string | null {
  for (const item of items) {
    if (!("branch" in item.value)) continue;
    const branch = item.value.branch._0;
    if (branch.attemptID === attempt) return branch.model;
    const reply = replyAttempts(branch).find((r) => r.attemptID === attempt);
    if (reply) return reply.model;
  }
  return null;
}
