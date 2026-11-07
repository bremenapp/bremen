// One task's received display items and view choices. No event assembly, chapter
// projection, retention window or interpretation of provider text lives here.
import type { ThreadBatch, ThreadItem, TrunkBlock, TrunkBranch, TrunkItem } from "../native/types";

export interface TrunkEntry {
  readonly id: string;
  readonly ordinal: number;
  readonly value: TrunkItem;
  readonly revision: number;
  // Zero for opening/earlier pages; a newly seen live ID keeps its first revision.
  readonly firstRevision: number;
  readonly summaryText: string | null;
  readonly render: ThreadItem["render"];
}

export type Delivery = "open" | "changes" | "earlier";

export class ThreadStore {
  entries = new Map<string, TrunkEntry>();
  order: string[] = [];
  headRevision = 0;
  total = 0;
  hasEarlier = false;
  opened = false;
  changesRevision = 0;
  // Folded blocks the reader opened, by entry; kept while the entry lives.
  private states = new Map<string, Set<string>>();
  private seen = new Set<string>();
  private deleted = new Map<string, number>();
  private metadataRevision = 0;
  // Changes whenever the shown items change, so screens can redraw on it.
  version = 0;
  private shown: TrunkEntry[] = [];

  // In order; the same array until the shown items change.
  get items(): readonly TrunkEntry[] {
    return this.shown;
  }
  get firstOrdinal(): number | undefined {
    const first = this.order[0];
    return first === undefined ? undefined : this.entries.get(first)?.ordinal;
  }
  opened_(id: string): Set<string> {
    let value = this.states.get(id);
    if (!value) {
      value = new Set();
      this.states.set(id, value);
    }
    return value;
  }

  apply(batch: ThreadBatch, delivery: Delivery): void {
    if (delivery === "changes" && batch.head_revision < this.headRevision) return;
    if (delivery === "open") {
      this.entries = new Map();
      this.order = [];
      this.deleted = new Map();
      this.metadataRevision = 0;
      // Reattaching the same task retains explicit choices for surviving IDs.
      for (const item of batch.items) this.seen.add(item.id);
    }
    let reordered = false;
    let changed = delivery === "open" || !this.opened;
    for (const id of batch.deleted) {
      const entry = this.entries.get(id);
      if (entry && entry.revision > batch.head_revision) continue;
      this.deleted.set(id, Math.max(this.deleted.get(id) ?? 0, batch.head_revision));
      if (this.entries.delete(id)) reordered = changed = true;
      this.states.delete(id);
    }
    for (const item of batch.items) {
      const gone = this.deleted.get(item.id);
      if (gone !== undefined && gone >= item.revision) continue;
      const previous = this.entries.get(item.id);
      if (previous && previous.revision >= item.revision) continue;
      const arrival = delivery === "changes" && !this.seen.has(item.id) ? item.revision : 0;
      this.seen.add(item.id);
      this.entries.set(item.id, {
        id: item.id, ordinal: item.ordinal, value: item.value, revision: item.revision,
        firstRevision: previous?.firstRevision ?? arrival, summaryText: item.summary_text ?? null, render: item.render,
      });
      if (previous?.ordinal !== item.ordinal) reordered = true;
      changed = true;
    }
    if (reordered) {
      this.order = [...this.entries.values()]
        .sort((a, b) => (a.ordinal === b.ordinal ? (a.id < b.id ? -1 : a.id > b.id ? 1 : 0) : a.ordinal - b.ordinal))
        .map((entry) => entry.id);
    }
    if (delivery !== "earlier") this.headRevision = batch.head_revision;
    if (batch.head_revision >= this.metadataRevision) {
      this.total = batch.total;
      this.changesRevision = batch.changes_revision;
      this.metadataRevision = batch.head_revision;
    }
    // An earlier page may have a newer head than the last delta. Consuming that
    // head here would skip updates outside the page on the next poll.
    const hadEarlier = this.hasEarlier;
    if (batch.has_earlier !== null) this.hasEarlier = batch.has_earlier;
    if (this.entries.size >= this.total) this.hasEarlier = false;
    this.opened = true;
    if (!changed && hadEarlier === this.hasEarlier) return;
    this.shown = this.order.flatMap((id) => this.entries.get(id) ?? []);
    this.version++;
  }
}

// The case name and fields of a Swift-style enum value.
export function caseOf<T extends object>(value: T): [keyof T & string, T[keyof T]] {
  const key = Object.keys(value)[0] as keyof T & string;
  return [key, value[key]];
}

// Every block with work stretches opened up, in order.
export function steps(blocks: readonly TrunkBlock[]): TrunkBlock[] {
  return blocks.flatMap((block) => ("work" in block ? block.work.steps : [block]));
}

export function blockID(block: TrunkBlock): string {
  if ("check" in block) return `check-${block.check._0.command_id}`;
  const [, fields] = caseOf(block);
  return (fields as { id: string }).id;
}

export function replyAttempts(branch: TrunkBranch): TrunkBranch[] {
  return (branch.replies ?? []).flatMap((reply) => reply.attempts);
}

// A Lead entry right after another keeps the one name above both.
export function byLead(item: TrunkItem): boolean {
  return "lead" in item || "question" in item;
}

// Product decision: a question up to 120 characters is the card's title, a longer one a paragraph.
export const questionHeadingLength = 120;
