// The Lead cites the role call a claim rests on as a Markdown link to
// `#call-<attempt_id>`, an id Bremen gave it with the call's report. The link
// opens that call's conversation in the pane. Only the id the Lead wrote is
// read, never the words around it, and an id that names no loaded call of this
// task opens nothing.
import { replyAttempts, type TrunkEntry } from "./thread";

const CITATION = /^#call-(\d{1,15})$/;
const CITATIONS = /href="#call-(\d{1,15})"/g;
const NONE: readonly number[] = [];

// The attempt an href cites, or null for any other href.
export function citedAttempt(href: string | null): number | null {
  const match = href === null ? null : CITATION.exec(href);
  return match ? Number(match[1]) : null;
}

// The attempts rendered HTML cites, the same empty list when it cites none.
export function citationsIn(html: string): readonly number[] {
  const found = [...html.matchAll(CITATIONS)].map((match) => Number(match[1]));
  return found.length > 0 ? found : NONE;
}

export interface CitedCall {
  // The thread entry that opens the role conversation.
  readonly entry: string;
  readonly role: string;
}

// The loaded role call with this attempt id. A direct reply to a call opens
// that call's conversation, where the reply is.
export function citedCall(items: readonly TrunkEntry[], attempt: number): CitedCall | null {
  for (const item of items) {
    if (!("branch" in item.value)) continue;
    const branch = item.value.branch._0;
    if (branch.attemptID === attempt || replyAttempts(branch).some((reply) => reply.attemptID === attempt)) {
      return { entry: item.id, role: branch.role };
    }
  }
  return null;
}
