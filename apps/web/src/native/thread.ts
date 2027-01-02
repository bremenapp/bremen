import {
  arr,
  bool,
  cases,
  int,
  lazy,
  lit,
  nullable,
  obj,
  optional,
  record,
  str,
  type Infer,
  type Schema,
} from "./schema";
import { RoleSymbol, Effort } from "./roles";

// ---- Thread display items ------------------------------------------------
// Rust owns the display values; screens only read them.

export const TimelineReference = obj({ kind: lit("message", "tool", "verification"), id: int });
export type TimelineReference = Infer<typeof TimelineReference>;

export const CommandRecord = obj({
  id: str,
  command: optional(str),
  directory: optional(str),
  reference: optional(TimelineReference),
  running: bool,
  failed: bool,
  // The call ended before the command reported a result, as when Bremen stops
  // a background command while cleaning up the call. Not a failure, and not
  // counted as one; absent in records saved before it.
  unobserved: optional(bool),
});
export type CommandRecord = Infer<typeof CommandRecord>;

const Tone = lit("plain", "failed", "declined");
const Phrase = obj({ verb: str, count: int, noun: str, tone: Tone });
export type Phrase = Infer<typeof Phrase>;

// What a stretch of tools did. Files are counted once each, by path; a read or
// edit with no reported path counts as its own file.
export const ToolTally = obj({
  records: arr(CommandRecord),
  read: arr(str),
  searches: int,
  modified: arr(str),
  commands: int,
  // Steps in the in-app browser; absent in tallies saved before it.
  browses: optional(int),
  failed: int,
  declined: int,
});
export type ToolTally = Infer<typeof ToolTally>;

export const ThreadRole = obj({ id: str, name: optional(str), symbol: optional(RoleSymbol) });
export const ThreadActivityLine = obj({
  id: str, verb: str, text: str, mono: bool, failed: bool,
  additions: optional(int), deletions: optional(int),
});
// A stretch of work as one line: its phrases, its latest three commands, and
// the words for it finished (thought) and running (now).
export const ThreadWorkSummary = obj({ phrases: arr(Phrase), commands: arr(CommandRecord), thought: str, now: str });
export type ThreadWorkSummary = Infer<typeof ThreadWorkSummary>;

export const FileTouch = obj({
  path: str,
  // Nil when the provider reports no verified line counts for this file.
  additions: optional(int),
  deletions: optional(int),
});
export type FileTouch = Infer<typeof FileTouch>;

export interface ThreadRender {
  readonly replies?: Readonly<Record<string, ThreadRender>> | null;
  readonly role?: Infer<typeof ThreadRole> | null;
  readonly activity: readonly Infer<typeof ThreadActivityLine>[];
  readonly work: Readonly<Record<string, ThreadWorkSummary>>;
  readonly files: readonly FileTouch[];
  readonly streaming: boolean;
}
export const ThreadRender: Schema<ThreadRender> = obj({
  replies: optional(record(lazy(() => ThreadRender))),
  role: optional(ThreadRole),
  activity: arr(ThreadActivityLine),
  work: record(ThreadWorkSummary),
  files: arr(FileTouch),
  streaming: bool,
});

// The model that wrote a piece of Lead prose, named only when a conversation
// model may have written the user-facing text.
export const ProseAuthor = obj({ model: str, provider: str });
export type ProseAuthor = Infer<typeof ProseAuthor>;

// Screen facts are observations. Completion is the lead's accepted finish tool
// followed by its final response.
export const AttemptEndReason = lit(
  "completed", "continuing", "checks_failed_return", "awaiting_response", "cancelled", "error",
);
export type AttemptEndReason = Infer<typeof AttemptEndReason>;

// answered and skipped belong to questions; the others to either kind.
export const APPROVAL_OUTCOMES = ["allowed", "declined", "cancelled", "withdrawn", "answered", "skipped"] as const;
export type ApprovalOutcome = (typeof APPROVAL_OUTCOMES)[number];
export type TrunkBlock =
  | { readonly prose: { readonly id: string; readonly text: string; readonly streaming: boolean; readonly interrupted: boolean; readonly author?: ProseAuthor | null } }
  // Seconds stay nil when the provider gave no observed start and end.
  | { readonly thinking: { readonly id: string; readonly seconds?: number | null; readonly text: string; readonly streaming: boolean } }
  | { readonly tools: { readonly id: string; readonly tally: ToolTally } }
  | { readonly modelChange: { readonly id: string; readonly text: string } }
  // Bremen's own step between turns, such as an accepted decision.
  | { readonly status: { readonly id: string; readonly text: string } }
  // The answer sent to an approval request in the turn, or to one question of a
  // request. verb is the chosen option in past tense ("Allowed for this
  // session"), or the outcome when the option gave no words or the app sent
  // another decision; asked is the command, file or access it asked for, or the
  // question or form message, on one line. question: a question or form. reply:
  // the answer sent to a question, on one line, "hidden" for a secret; forms
  // keep none. withdrawn: the provider withdrew the request or its turn ended
  // before an answer.
  | { readonly approval: { readonly id: string; readonly outcome: ApprovalOutcome; readonly verb: string; readonly asked: string; readonly question: boolean; readonly reply: string | null } }
  // Command output, folded by default.
  | { readonly output: { readonly id: string; readonly text: string; readonly streaming: boolean } }
  | { readonly error: { readonly id: string; readonly text: string } }
  | { readonly files: { readonly id: string; readonly files: readonly FileTouch[] } }
  // Where the Lead handed work to a role; the branch row draws the call.
  | { readonly roleCall: { readonly id: string } }
  // A stretch of thinking, commands and output with no prose between, as one line.
  | { readonly work: { readonly id: string; readonly steps: readonly TrunkBlock[] } };
export const TrunkBlock: Schema<TrunkBlock> = cases({
  prose: obj({ id: str, text: str, streaming: bool, interrupted: bool, author: optional(ProseAuthor) }),
  thinking: obj({ id: str, seconds: optional(int), text: str, streaming: bool }),
  tools: obj({ id: str, tally: ToolTally }),
  modelChange: obj({ id: str, text: str }),
  status: obj({ id: str, text: str }),
  approval: obj({ id: str, outcome: lit(...APPROVAL_OUTCOMES), verb: str, asked: str, question: bool, reply: nullable(str) }),
  output: obj({ id: str, text: str, streaming: bool }),
  error: obj({ id: str, text: str }),
  files: obj({ id: str, files: arr(FileTouch) }),
  roleCall: obj({ id: str }),
  work: obj({ id: str, steps: arr(lazy(() => TrunkBlock)) }),
});

export interface RoleReply {
  readonly id: number;
  readonly question: string;
  readonly attempts: readonly TrunkBranch[];
}
export interface TrunkBranch {
  // The role call's id; the Lead cites the call as `#call-<attemptID>` (app/callLinks.ts).
  readonly attemptID: number;
  readonly replies?: readonly RoleReply[] | null;
  readonly title: string;
  readonly role: string;
  readonly symbol: RoleSymbol;
  readonly model: string;
  readonly provider: string;
  // The effort the execution was admitted with; nil in items stored before it was recorded.
  readonly effort?: Effort | null;
  readonly state: "now" | "done";
  readonly startedMs?: number | null;
  readonly endedMs?: number | null;
  readonly endReason?: AttemptEndReason | null;
  // A failed call's own exit code (128 plus the signal that ended it); null when
  // it exited cleanly, Bremen stopped it, or the record predates exit codes.
  readonly exitCode?: number | null;
  readonly signedOut?: boolean | null;
  // Stable task role key, independent of display name.
  readonly roleId?: string | null;
  readonly summary?: string | null;
  // Earlier attempts of the same role on the same assigned scope.
  readonly redo: number;
  readonly blocks: readonly TrunkBlock[];
  // What the running attempt is doing now, from its latest running tool.
  readonly liveLabel?: string | null;
  // See TrunkLead.lastOutputMs.
  readonly lastOutputMs?: number | null;
}
const RoleReplySchema: Schema<RoleReply> = obj({ id: int, question: str, attempts: arr(lazy(() => TrunkBranch)) });
export const TrunkBranch: Schema<TrunkBranch> = obj({
  attemptID: int,
  replies: optional(arr(RoleReplySchema)),
  title: str,
  role: str,
  symbol: RoleSymbol,
  model: str,
  provider: str,
  effort: optional(Effort),
  state: lit("now", "done"),
  startedMs: optional(int),
  endedMs: optional(int),
  endReason: optional(AttemptEndReason),
  exitCode: optional(int),
  // Historical sign-out on this attempt, not the account’s current login.
  signedOut: optional(bool),
  roleId: optional(nullable(str)),
  summary: optional(str),
  redo: int,
  blocks: arr(TrunkBlock),
  liveLabel: optional(str),
  lastOutputMs: optional(int),
});

export const TrunkLead = obj({
  attemptID: int,
  // Historical role name when this attempt has a saved start snapshot.
  rewindRole: optional(str),
  // The model this Lead attempt ran on.
  model: str,
  provider: str,
  // The effort the execution was admitted with; nil in items stored before it was recorded.
  effort: optional(Effort),
  kind: lit("plan", "check", "final", "conversation"),
  startedMs: optional(int),
  endedMs: optional(int),
  segmentID: str,
  blocks: arr(TrunkBlock),
  live: bool,
  // What the running Lead is doing now, from its latest running tool.
  liveLabel: optional(str),
  // Unix milliseconds of the call's latest output in this item: new thinking,
  // commentary, answer or output text, its plan, a tool or subagent step, a
  // role call, or an approval request or answer. Bremen's own notes,
  // keep-alives and retries do not count. Text is saved in chunks, so it can
  // trail the provider by up to about a second. A command running in a tool
  // adds nothing until it ends, so check liveLabel too. Nil before the first
  // output (count from startedMs) and in items saved before it was recorded.
  // A Lead turn split by role calls has an item per stretch; the attempt's
  // latest output is the largest value among its items.
  lastOutputMs: optional(int),
});
export type TrunkLead = Infer<typeof TrunkLead>;

export const TrunkItem = cases({
  gap: obj({ id: str, text: str }),
  // Only a confirmed cancellation offers manual recovery. Pending has not started.
  // text is the body alone. The core also splits older records into these same parts.
  user: obj({ id: str, text: str, files: arr(obj({ name: str, path: str })), delivery: optional(lit("cancelled", "pending")) }),
  lead: obj({ _0: TrunkLead }),
  branch: obj({ _0: TrunkBranch }),
  notice: obj({ id: str, text: str }),
  // A failure outside any attempt, drawn as a red node on the trunk. title
  // names it in a few words ("Signed out", "Interrupted by restart"); detail
  // explains it and what to do, nil when the entry holds no explanation (a
  // pause right after the failure that already says why). text is detail,
  // or the entry's label without one, as before titles. Items saved before
  // titles have neither field.
  problem: obj({ id: str, text: str, title: optional(str), detail: optional(str) }),
  question: obj({ id: str, text: str, author: optional(ProseAuthor) }),
});
export type TrunkItem = Infer<typeof TrunkItem>;

// Rust materializes these display items in the event transaction. IDs survive
// streaming; ordinal is order within this task, and revision changes with content.
// The open question sorts last at Number.MAX_SAFE_INTEGER in pages and find results.
// They are display identity, never execution authority. Pages count whole items.
export const ThreadItem = obj({
  id: str,
  ordinal: int,
  revision: int,
  value: TrunkItem,
  summary_text: optional(str),
  render: ThreadRender,
});
export type ThreadItem = Infer<typeof ThreadItem>;

// Delivery is separate from workflow acceptance: pending before submission,
// delivered after provider start succeeds, handled for a direct core answer, or
// cancelled only when known not to have been sent. Stopping preserves delivery
// evidence. In-flight/uncertain and historical receipts have nil state. A start
// proven not sent restores only its newly pending receipts; first delivery is retained.
// The reply carries queued follow-ups independently of its display-item page.
// Delivered messages appear through item revisions; queue rows never project prose.
export const MessageDelivery = obj({
  // Only the body is editable. With files, expected_text holds the original
  // CLI input for the atomic comparison on edit, removal and immediate send.
  expected_text: optional(str),
  files: optional(arr(obj({ name: str, path: str }))),
  // An edit receipt refreshes the original message. Deleted messages have empty text.
  text: optional(str),
  // Undelivered messages can request edits; admitted execution may temporarily
  // refuse them. The store rechecks atomically and expected_text rejects stale edits.
  editable: optional(bool),
  // A deletion tombstone. Suppress the original message; do not treat it as new input.
  deleted: optional(bool),
  message_id: int,
  state: optional(lit("pending", "delivered", "handled", "cancelled")),
  delivered_ms: optional(int),
  attempt_id: optional(int),
  // The role call the user wrote to directly; nil is the Lead.
  to_attempt: optional(int),
  // Queued for the Lead's next wake (its turn ends, or its roles report);
  // send_queued_now sends it at once instead.
  held: optional(bool),
});
export type MessageDelivery = Infer<typeof MessageDelivery>;

// open returns the last requested items (40 in the app). earlier returns items
// before an exclusive ordinal, later items after one, and around about half
// before an ordinal and the rest from it. changes returns upserts and deleted
// IDs after an exclusive revision. Only open/changes advance the client's head
// revision. has_earlier is present on pages and null on deltas; has_later is
// present only on later and around pages; total counts live items.
export const ThreadBatch = obj({
  items: arr(ThreadItem),
  deleted: arr(str),
  total: int,
  head_revision: int,
  has_earlier: nullable(bool),
  has_later: optional(bool),
  queued: arr(MessageDelivery),
  changes_revision: int,
});
export type ThreadBatch = Infer<typeof ThreadBatch>;

// Count covers literal text. The page counts the visible words in each
// Markdown source with the same parser that draws it. Folds stay out of both.
export const ThreadMatch = obj({ id: str, ordinal: int, count: int, markdown: optional(arr(str)) });
export type ThreadMatch = Infer<typeof ThreadMatch>;
// The cursor follows saved keys. Navigation uses ordinals across all pages.
export const ThreadMatches = obj({ matches: arr(ThreadMatch), next: nullable(str) });
export type ThreadMatches = Infer<typeof ThreadMatches>;
// The task's whole saved conversation as Markdown, for copying it.
export const ThreadMarkdown = obj({ markdown: str });
// The thread ordinal of the role call a cited attempt of this task belongs
// to (a direct reply's is the call it answers); null for any other id.
export const ThreadCall = obj({ ordinal: nullable(int) });
