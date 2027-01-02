// One task's received display items and view choices. No event assembly, chapter
// projection, retention window or interpretation of provider text lives here.
// The items are many, so they stay here rather than in the task's store.
import { capitalized, counted } from "./format";
import { taskTitle } from "./text";
import { type ApprovalOutcome, type FileTouch, type ThreadBatch, type ThreadItem, type TrunkBlock, type TrunkBranch, type TrunkItem, type WorkspaceRestoreStatus } from "../native/types";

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

// "window" replaces the loaded items with a page elsewhere in the thread, as
// for a find match far from them; "later" joins a page below them.
export type Delivery = "open" | "changes" | "earlier" | "window" | "later";

// Where the reader is in the Lead conversation: following its end, or the row
// at the top of the view (its entry, ordinal and distance below the view's
// top). The thread writes it as the reader moves.
export type ReadingPlace =
  | { readonly following: true }
  | { readonly following: false; readonly id: string; readonly ordinal: number; readonly offset: number };

export const FOLLOWING: ReadingPlace = { following: true };

export class ThreadStore {
  entries = new Map<string, TrunkEntry>();
  order: string[] = [];
  headRevision = 0;
  total = 0;
  hasEarlier = false;
  // The loaded items stop short of the latest: a window opened around a match.
  hasLater = false;
  // Back to the latest items from a window: the thread goes to its end once.
  toLatest = false;
  // A place to put the view back at once its row is drawn.
  returnTo: Extract<ReadingPlace, { following: false }> | null = null;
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
  get lastOrdinal(): number | undefined {
    const last = this.order.at(-1);
    return last === undefined ? undefined : this.entries.get(last)?.ordinal;
  }
  // Opens a fold from outside its row, as find does: a new set, so the row,
  // which redraws on its own toggles only, redraws for this one too.
  open(id: string, fold: string): boolean {
    const opened = this.opened_(id);
    if (opened.has(fold)) return false;
    this.states.set(id, new Set([...opened, fold]));
    return true;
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
    const replaces = delivery === "open" || delivery === "window";
    if (replaces) {
      this.entries = new Map();
      this.order = [];
      if (delivery === "open") {
        this.deleted = new Map();
        this.metadataRevision = 0;
      }
    }
    // Reattaching the same task retains explicit choices for surviving IDs.
    if (delivery !== "changes") for (const item of batch.items) this.seen.add(item.id);
    let reordered = replaces;
    let changed = replaces || !this.opened;
    // A change outside the loaded pages arrives with the page that holds it;
    // joining now would leave a gap between it and the rows shown.
    const above = delivery === "changes" && this.hasEarlier ? this.firstOrdinal : undefined;
    const below = delivery === "changes" && this.hasLater ? this.lastOrdinal : undefined;
    for (const id of batch.deleted) {
      const entry = this.entries.get(id);
      if (entry && entry.revision > batch.head_revision) continue;
      this.deleted.set(id, Math.max(this.deleted.get(id) ?? 0, batch.head_revision));
      if (this.entries.delete(id)) reordered = changed = true;
      this.states.delete(id);
    }
    for (const item of batch.items) {
      if ((above !== undefined && item.ordinal < above) || (below !== undefined && item.ordinal > below)) continue;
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
    if (delivery === "open" || delivery === "changes") this.headRevision = batch.head_revision;
    // A page read before the last delta may miss its updates: the next poll
    // asks again from the page's head.
    else if (delivery !== "earlier") this.headRevision = Math.min(this.headRevision, batch.head_revision);
    if (batch.head_revision >= this.metadataRevision) {
      this.total = batch.total;
      this.changesRevision = batch.changes_revision;
      this.metadataRevision = batch.head_revision;
    }
    // An earlier page may have a newer head than the last delta. Consuming that
    // head here would skip updates outside the page on the next poll.
    const [hadEarlier, hadLater] = [this.hasEarlier, this.hasLater];
    if (batch.has_earlier !== null) this.hasEarlier = batch.has_earlier;
    if (delivery === "window" || delivery === "later") this.hasLater = batch.has_later ?? false;
    if (this.entries.size >= this.total) this.hasEarlier = this.hasLater = false;
    this.opened = true;
    if (!changed && hadEarlier === this.hasEarlier && hadLater === this.hasLater) return;
    this.show();
  }

  // Keeps only the latest `count` items, as a newly opened task has; the rest
  // come back a page at a time, read as a page, so they don't arrive as new.
  // Folds the reader opened stay with their IDs; the rest of what the store
  // remembers about the dropped items goes with them.
  keepLatest(count: number): boolean {
    if (this.hasLater || this.order.length <= count) return false;
    for (const id of this.order.splice(0, this.order.length - count)) {
      this.entries.delete(id);
      this.seen.delete(id);
      if (this.states.get(id)?.size === 0) this.states.delete(id);
    }
    this.hasEarlier = true;
    this.show();
    return true;
  }

  private show(): void {
    this.shown = this.order.flatMap((id) => this.entries.get(id) ?? []);
    this.version++;
  }
}

// The case name and fields of an enum value (schema.ts CaseOf).
export function caseOf<T extends object>(value: T): [keyof T & string, T[keyof T]] {
  const key = Object.keys(value)[0] as keyof T & string;
  return [key, value[key]];
}

// Every block with work stretches opened up, in order.
export function steps(blocks: readonly TrunkBlock[]): TrunkBlock[] {
  return blocks.flatMap((block) => ("work" in block ? block.work.steps : [block]));
}

export function blockID(block: TrunkBlock): string {
  const [, fields] = caseOf(block);
  return (fields as { id: string }).id;
}

export function replyAttempts(branch: TrunkBranch): TrunkBranch[] {
  return (branch.replies ?? []).flatMap((reply) => reply.attempts);
}

export type ApprovalBlock = Extract<TrunkBlock, { approval: unknown }>["approval"];

// The answers sent to a turn's approval requests, in the order they were sent.
export function approvals(blocks: readonly TrunkBlock[]): ApprovalBlock[] {
  return steps(blocks).flatMap((block) => ("approval" in block ? [block.approval] : []));
}

// "Allowed 2 requests · Declined 1 · Answered 1 question": every answer a role
// call and its direct replies got, for the call's line in the Lead's
// conversation. Approvals come first, then questions, each counted by outcome.
export function approvalSummary(branch: TrunkBranch): string | null {
  const all = [branch, ...replyAttempts(branch)].flatMap((turn) => approvals(turn.blocks));
  const count = (question: boolean, noun: string, order: readonly ApprovalOutcome[]) => {
    const asked = all.filter((answer) => answer.question === question);
    const phrases = order.flatMap((outcome) => {
      const n = asked.filter((answer) => answer.outcome === outcome).length;
      return n > 0 ? [[capitalized(outcome), n] as const] : [];
    });
    return phrases.map(([verb, n], i) => (i === 0 ? `${verb} ${counted(n, noun)}` : `${verb} ${n}`));
  };
  return [
    ...count(false, "request", ["allowed", "declined", "cancelled", "withdrawn"]),
    ...count(true, "question", ["answered", "skipped", "declined", "cancelled", "withdrawn"]),
  ].join(" · ") || null;
}

// A Lead entry right after another keeps the one name above both.
export function byLead(item: TrunkItem): boolean {
  return "lead" in item || "question" in item;
}

// The words of a run of blocks, as Markdown paragraphs.
export function proseWords(blocks: readonly TrunkBlock[]): string[] {
  return blocks.flatMap((block) => ("prose" in block && block.prose.text.trim() ? [block.prose.text.trim()] : []));
}
// The Lead's words in a Lead entry or question.
function leadWords(item: TrunkItem): string[] {
  if ("lead" in item) return proseWords(item.lead._0.blocks);
  return "question" in item && item.question.text.trim() ? [item.question.text.trim()] : [];
}

// Product decision: a question up to 120 characters is the card's title, a longer one a paragraph.
export const questionHeadingLength = 120;

// A rewind that took and was not undone: the runs from the rewound call up to
// the rewind lost their file changes. Later runs started from the rewound files.
export interface Rewind {
  readonly attempt: number;
  readonly at: number;
}
export function appliedRewind(status: WorkspaceRestoreStatus | null | undefined): Rewind | null {
  const snapshot = status?.checkpoint.workspace_snapshot;
  if (!status || snapshot?.phase !== "restore" || snapshot.restore?.applied !== true) return null;
  return { attempt: snapshot.restore.attempt_id, at: status.checkpoint.created_ms };
}
// A Lead or role run whose file changes the rewind took back.
export function rewound(entry: TrunkEntry, rewind: Rewind | null): boolean {
  if (!rewind || entry.render.files.length === 0) return false;
  const run = runOf(entry.value);
  return !!run && run.attemptID >= rewind.attempt && (run.startedMs ?? 0) < rewind.at;
}
// The Lead or role run an entry shows, if any.
function runOf(value: TrunkItem): { attemptID: number; startedMs?: number | null; endedMs?: number | null } | null {
  return "lead" in value ? value.lead._0 : "branch" in value ? value.branch._0 : null;
}

// One Lead turn's calls read as one group under its words (E16). The core cuts
// the Lead's run into a new entry at each call, and the Lead says what is under
// way after its calls, so a turn arrives as Lead (call), call, Lead (call), call,
// Lead (words). Shown: the Lead's words, then its calls back to back. An entry
// that holds only calls draws nothing, except while the Lead works and has no
// words yet, when it keeps the Lead's name and working mark above the calls.
export function leadTurns(items: readonly TrunkEntry[]): readonly TrunkEntry[] {
  const lead = (entry: TrunkEntry | undefined) => (entry && "lead" in entry.value ? entry.value.lead._0 : null);
  const onlyCalls = (entry: TrunkEntry) => lead(entry)!.blocks.every((block) => "roleCall" in block);
  const calls = (entry: TrunkEntry) => lead(entry)?.blocks.some((block) => "roleCall" in block) ?? false;
  if (!items.some(calls)) return items;
  const out: TrunkEntry[] = [];
  let i = 0;
  while (i < items.length) {
    const head = items[i]!;
    const attempt = lead(head)?.attemptID;
    if (attempt === undefined || !calls(head)) {
      out.push(head);
      i++;
      continue;
    }
    const branches: TrunkEntry[] = [];
    let j = i + 1;
    for (; j < items.length; j++) {
      const entry = items[j]!;
      if ("branch" in entry.value) branches.push(entry);
      else if (lead(entry)?.attemptID !== attempt || !onlyCalls(entry)) break;
    }
    const words = lead(items[j])?.attemptID === attempt ? items[j]! : null;
    if (!onlyCalls(head) || (!words && lead(head)!.live)) out.push(head);
    if (words) out.push(words);
    out.push(...branches);
    i = words ? j + 1 : j;
  }
  return out;
}

// The order the conversation shows. The core keeps the open question (the
// Lead's last words while the task waits for the user) at the end; it shows
// right after its turn's last work instead, so system lines that came while it
// waited, such as a team switch, sit under that turn in the order they happened.
export function shownOrder(items: readonly TrunkEntry[]): readonly TrunkEntry[] {
  const last = items[items.length - 1];
  if (!last || !("question" in last.value)) return items;
  let at = items.length - 1;
  while (at > 0 && "notice" in items[at - 1]!.value) at--;
  if (at === items.length - 1) return items;
  return [...items.slice(0, at), last, ...items.slice(at, -1)];
}

// What sits under a finished Lead turn: its first run, how long it took, its
// words as Markdown, the files it changed, and how many of its changed files a
// rewind took back. A turn runs from a user message to the next; its facts are
// keyed by its last entry that is not a system line. Only facts the core
// recorded are used: the time is null unless every Lead and role run in the
// turn has both its start and its end.
export interface TurnFacts {
  // Where one role working alone rewinds the turn's files to: the first run
  // that started for the turn. A message sent while a run works is kept where
  // it arrived, so that run's later part shows under it; such a run began an
  // earlier turn and never counts. Null when no run started for the turn, when
  // the loaded items do not hold the turn's message, or when earlier items are
  // not loaded and no run before the message shows which run was in flight.
  readonly attempt: number | null;
  readonly rewindRole: string | null;
  // The first line of the message that opened the turn; null without one.
  readonly asked: string | null;
  readonly ms: number | null;
  readonly markdown: string;
  readonly files: readonly FileTouch[];
  readonly rewound: number;
}
// `partial`: items before the first one given exist but are not loaded.
export function turnFacts(
  items: readonly TrunkEntry[], running: boolean, rewind: Rewind | null = null, partial = false,
): Map<string, TurnFacts> {
  const facts = new Map<string, TurnFacts>();
  let turn: TrunkEntry[] = [];
  let asked: string | null = null;
  // The runs shown before the turn's message, and whether they are all known.
  const earlier = new Set<number>();
  let known = !partial;
  const close = (finished: boolean) => {
    // The footer goes under the turn's last work. System lines after it, such
    // as a team switch, sit under the footer, where they happened.
    const last = turn.findLast((entry) => !("notice" in entry.value));
    const words: string[] = [];
    let start = Infinity;
    let end = -Infinity;
    let timed = true;
    let spoke = false;
    let first: number | null = null;
    let rewindRole: string | null = null;
    const runs = new Set<number>();
    const files = new Map<string, FileTouch>();
    const taken = new Set<string>();
    for (const entry of turn) {
      const value = entry.value;
      const run = runOf(value);
      if (byLead(value)) {
        spoke = true;
        words.push(...leadWords(value));
      }
      if (run) {
        runs.add(run.attemptID);
        if (first === null && asked !== null && known && !earlier.has(run.attemptID)) {
          first = run.attemptID;
          if ("lead" in value) rewindRole = value.lead._0.rewindRole ?? null;
        }
        if (run.startedMs == null || run.endedMs == null) timed = false;
        else {
          start = Math.min(start, run.startedMs);
          end = Math.max(end, run.endedMs);
        }
      }
      const back = rewound(entry, rewind);
      for (const file of entry.render.files) {
        if (back) {
          taken.add(file.path);
          continue;
        }
        files.delete(file.path);
        files.set(file.path, file);
      }
    }
    if (finished && spoke && last) {
      facts.set(last.id, {
        attempt: first, rewindRole, asked,
        ms: timed && end >= start ? end - start : null, markdown: words.join("\n\n"), files: [...files.values()],
        // A file an earlier run of the turn changed is still changed.
        rewound: [...taken].filter((path) => !files.has(path)).length,
      });
    }
    for (const id of runs) earlier.add(id);
    known ||= runs.size > 0;
    turn = [];
  };
  for (const entry of items) {
    if ("user" in entry.value) {
      close(true);
      asked = taskTitle(entry.value.user.text);
      continue;
    }
    turn.push(entry);
  }
  close(!running);
  return facts;
}
