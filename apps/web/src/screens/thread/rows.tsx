// One entry of the thread. The user's words on the right; the Lead's on the
// left under its tile and name, and the work it hands to each role one step
// below, where that role's progress and report stay.
import type { ComponentChildren, JSX } from "preact";
import { memo } from "preact/compat";
import { useContext, useEffect, useMemo, useReducer, useState } from "preact/hooks";
import { replyFlight } from "../../app/flight";
import { basename, clock, counted, duration, seconds } from "../../app/format";
import { previewKind } from "../../app/preview";
import { approvalSummary, questionHeadingLength, type TrunkEntry } from "../../app/thread";
import { assetURL, native } from "../../native/host";
import { LOOP, type Catch } from "../../app/catches";
import type { BlockingProblem, Effort, QueuedRoleData, RoleIdentity, RoleSymbol, ThreadRender, TrunkBranch, TrunkLead } from "../../native/types";
import { Button, Chevron, Copyable, CopyButton, Icon, IconAction, TurnDot } from "../../ui/common";
import { MarkLine } from "../../ui/MarkLine";
import { PaneContext, useClock } from "../paneHooks";
import { useStore } from "../../app/store";
import type { TaskView } from "../../app/taskView";
import { DiffView } from "../../ui/DiffView";
import { FileCounts } from "../../ui/FileRow";
import { Folded } from "../../ui/Folded";
import { Markdown } from "../../ui/Markdown";
import { dismiss, present } from "../../ui/Modal";
import { focusMessageBox } from "../../ui/dropTarget";
import { ModelEffort } from "../../ui/RoleSettings";
import { RoleTile } from "../../ui/RoleTile";
import { BlockList, leadsIn, shownBlocks } from "./blocks";
import { RowContext, type RowState } from "./context";

export interface RowProps {
  readonly entry: TrunkEntry;
  // Folds opened in this row, kept by the thread store while the entry lives.
  readonly opened: Set<string>;
  // A Lead entry right after another keeps the one name above both.
  readonly continues: boolean;
  // A Lead entry followed by a relay or more of its words.
  readonly joined: boolean;
  readonly doneShown: boolean;
  // The role when one role works alone; it signs the replies instead of Lead.
  readonly alone: RoleIdentity | null;
  // A live Lead entry while the Lead itself thinks or works, not while it
  // waits on a role.
  readonly leadWorking: boolean;
  // The live Lead entry while Auto's Lead has no approved team yet.
  readonly choosingTeam: boolean;
  // The latest user message, which a delivered queued message moves into.
  readonly lastUser: boolean;
  // Told before a fold changes height, so the thread keeps its place.
  readonly hold: () => void;
  readonly openRole: (id: string) => void;
  // What this Review call caught; its fold of the fix and second look calls
  // `refold` so the thread shows or hides them.
  readonly caught?: Catch;
  readonly refold: () => void;
  // A rewind took this call's file changes back.
  readonly rewound: boolean;
  // Its place in a call card, as classes: "" outside one.
  readonly card: string;
}

// Rows redraw only when their entry's revision or their neighbours change,
// so a selection elsewhere in the thread survives streaming.
export const Row = memo(function Row(props: RowProps) {
  const { entry, opened, hold } = props;
  const [, redraw] = useReducer((n: number) => n + 1, 0);
  const row: RowState = useMemo(() => ({
    opened,
    render: entry.render,
    doneShown: props.doneShown,
    toggle: (id: string) => {
      hold();
      if (opened.has(id)) opened.delete(id);
      else opened.add(id);
      redraw(0);
    },
  }), [entry.revision, props.doneShown, opened]);
  return (
    <RowContext.Provider value={row}>
      <div class={`entry ${props.card}`} data-id={entry.id}>{content(props)}</div>
    </RowContext.Provider>
  );
}, (a, b) => a.entry.revision === b.entry.revision && a.entry.id === b.entry.id && a.continues === b.continues
  && a.joined === b.joined && a.doneShown === b.doneShown && a.choosingTeam === b.choosingTeam && a.alone?.id === b.alone?.id && a.alone?.name === b.alone?.name && a.opened === b.opened
  && a.leadWorking === b.leadWorking && a.lastUser === b.lastUser && a.caught === b.caught && a.rewound === b.rewound && a.card === b.card);

function content({ entry, continues, joined, alone, leadWorking, choosingTeam, openRole, lastUser, caught, refold, rewound }: RowProps): JSX.Element {
  const value = entry.value;
  if ("gap" in value) {
    return <div class="gap-line"><Icon name="triangle" size={11} />{value.gap.text}</div>;
  }
  if ("user" in value) {
    return <UserBubble text={value.user.text} delivery={value.user.delivery ?? null} flight={lastUser} />;
  }
  if ("notice" in value) return <div class="notice-line">{value.notice.text}</div>;
  if ("problem" in value) {
    const { text, title, detail } = value.problem;
    // A named problem reads as every other failure: the mark, its name, then
    // what happened and what to do in quiet words that open when long.
    if (title) {
      return (
        <div>
          <MarkLine title={title} text={detail ?? ""}>{detail ? <CopyButton text={() => detail} tip="Copy error" /> : null}</MarkLine>
        </div>
      );
    }
    return <Copyable class="problem-line selectable" text={text} />;
  }
  if ("question" in value) {
    const text = value.question.text;
    const words = <Markdown text={text} keepLines={text.length <= questionHeadingLength} />;
    return continues ? <div class="continuing">{words}</div> : <AuthorRow symbol="compass" name="Lead">{words}</AuthorRow>;
  }
  if ("lead" in value) return <LeadView lead={value.lead._0} continues={continues} joined={joined} alone={alone} working={leadWorking} choosingTeam={choosingTeam} />;
  return <BranchView id={entry.id} branch={value.branch._0} summary={entry.summaryText} render={entry.render} openRole={openRole}
    caught={caught} refold={refold} rewound={rewound} />;
}

// A message: the tile, the name beside it, and the words under the name.
export function AuthorRow({ symbol, name, model, accessory, pulled, working, children }: {
  symbol?: RoleSymbol; name: string; model?: ComponentChildren; accessory?: ComponentChildren; pulled?: boolean;
  working?: boolean; children: ComponentChildren;
}) {
  return (
    <div class={`author-row${pulled ? " pulled" : ""}`}>
      <div class="author-head">
        <span class="author-tile"><RoleTile symbol={symbol ?? "compass"} size={14} working={working} bare /></span>
        <span class="author-name">{name}</span>
        {/* The model and effort this call ran with (M1). */}
        {model}
        {/* A short line beside the name, such as how long the author thought. */}
        {accessory}
      </div>
      <div class="author-content">{children}</div>
    </div>
  );
}

function LeadView({ lead, continues, joined, alone, working, choosingTeam }: {
  lead: TrunkLead; continues: boolean; joined: boolean; alone: RoleIdentity | null; working: boolean; choosingTeam: boolean;
}) {
  const row = useContext(RowContext);
  const quiet = lead.live ? <QuietCall since={lead.lastOutputMs ?? lead.startedMs ?? null} tool={lead.liveLabel != null} /> : null;
  const list = (part: "all" | "leadIn" | "afterLeadIn") => (
    <BlockList blocks={lead.blocks} live={lead.live} liveLabel={choosingTeam ? "Choosing a team" : lead.liveLabel} part={part} />
  );
  if (continues) return <div class="continuing">{list("all")}{quiet}</div>;
  // Thinking or work before the first words folds onto the name line.
  const leadIn = leadsIn(lead.blocks);
  const below = leadIn ? "afterLeadIn" : "all";
  // A turn with no words under its name keeps what joins it at the name-to-text gap.
  const pulled = joined && shownBlocks(lead.blocks, below, lead.live, row.opened, row.render, row.doneShown).length === 0;
  const accessory = leadIn ? list("leadIn") : null;
  const model = <ModelEffort model={lead.model} effort={lead.effort} />;
  if (alone) {
    // One role working alone signs its own replies; there is no Lead.
    return <AuthorRow symbol={alone.symbol} name={alone.name} model={model} accessory={accessory} pulled={pulled} working={working}>{list(below)}{quiet}</AuthorRow>;
  }
  return <AuthorRow symbol="compass" name="Lead" model={model} accessory={accessory} pulled={pulled} working={working}>{list(below)}{quiet}</AuthorRow>;
}

// Work the Lead handed to a role: back-to-back calls share one card, a row
// each, at the column's full width. A row's columns line up across the card
// (T1): the role's bare mark and name, what it was asked (wrapping rather than
// cut), the model and effort the call ran with, how long a finished call took
// and its status. Below come what it is doing with a clock counting up, its report quietly,
// or Failed with the CLI's words. The name opens the role's conversation.
// A call whose connection dropped says Offline · retrying while it waits, and
// once it goes on, that it continued below; the call it continued in says so
// when it started over with the same instructions (E64).
// A call whose file changes a rewind took back steps back and says so.
// Product decision: the request shows its first line, up to three lines wrapped;
// the report folds after two lines and opens in place.
const REPORT_LINES = 2;

function BranchView({ id, branch, summary, render, openRole, caught, refold, rewound }: {
  id: string; branch: TrunkBranch; summary: string | null; render: ThreadRender; openRole: (id: string) => void;
  caught?: Catch; refold: () => void; rewound: boolean;
}) {
  const failed = branch.endReason === "error";
  // The Lead's instructions; the core falls back to the role's name without them.
  const first = firstLine(branch.title);
  const ask = first && first !== branch.role ? first : null;
  const report = summary && !failed ? summary : branch.summary;
  const approvals = approvalSummary(branch);
  // The call whose conversation the panel's role tab shows reads as the open one.
  const task = useContext(PaneContext);
  const drafted = useStore(task!.store, s => s.roleDraftEntries.includes(id));
  const open = useStore(task!.panel, (p) => p.open && p.tab === "role" && p.role === id);
  // Bremen's quit stopped this call; the Resume card above the composer says what next.
  const quit = useStore(task!.store, (state) => state.control?.quit_stop?.roles.some((r) => r.attempt_id === branch.attemptID) ?? false);
  const offline = useStore(task!.store, (state) => state.control?.offline_roles?.find((r) => r.attempt_id === branch.attemptID) ?? null);
  const restarted = useStore(task!.store, (state) => state.control?.offline_roles?.some((r) => r.continued_in === branch.attemptID && r.restarted) ?? false);
  // Only a working task waits; a wait Bremen's quit cut off ends on resume.
  const working = useStore(task!.store, (state) => state.control?.running ?? false);
  const waiting = working && offline != null && offline.retry_at_ms != null;
  const continued = offline?.continued_in != null;
  const role = useStore(task!.store, (s) => (branch.signedOut || waiting || quit)
    ? s.taskCrew?.members.find(m => m.id === branch.roleId && !m.lead)?.id : undefined);
  // Product decision: a call the user stopped, alone or with the task, says
  // Stopping… until it ends and Stopped after; what the stop cut off is not a
  // failure (app check 12-10).
  const stopping = useStore(task!.store, (state) => branch.state === "now" && state.control != null
    && (state.control.cancelling || (state.control.stopping_roles?.includes(branch.attemptID) ?? false)));
  const stopped = branch.state !== "now" && branch.endReason === "cancelled";
  return (
    <div class={`relay copy-host${rewound ? " rewound" : ""}${open ? " selected" : ""}`}>
      <div class="relay-head">
        <span class="relay-tile" onClick={() => openRole(id)}><RoleTile symbol={branch.symbol} size={14} working={branch.state === "now" || waiting} bare /></span>
        <button type="button" class="relay-ask" onClick={() => openRole(id)} aria-current={open ? "true" : undefined} aria-description={drafted ? `Unsent draft for ${branch.role}` : `Opens ${branch.role}'s conversation`}>
          <span class="relay-role">{branch.role}</span>
          {drafted && <span title="Unsent draft"><Icon name="pencil" size={11} /></span>}
          <span class="relay-question">{ask ?? ""}</span>
        </button>
        <span class="relay-model"><ModelEffort model={branch.model} effort={branch.effort} /></span>
        <span class="relay-time">{branch.state !== "now" && branch.startedMs != null && branch.endedMs != null
          ? duration(branch.endedMs - branch.startedMs) : null}</span>
        <span class="relay-status">{quit ? <Icon name="pause" size={9} /> : null}</span>
      </div>
      <div class="relay-body">
        {rewound ? <div class="relay-rewound">Files rewound</div> : null}
        {quit ? <div class="relay-quit">{render.files.length > 0
          ? `stopped when Bremen quit · ${counted(render.files.length, "file")} changed so far` : "stopped when Bremen quit"}</div> : null}
        {branch.signedOut && <div class="relay-quit">Signed out during this call · <Button tactile="ghost"
          onClick={() => task?.app.openSettings("subscriptions")}>Check subscriptions</Button></div>}
        {role && <Button tactile="ghost" onClick={() => task?.openRoleChip(role)}>Change {branch.role}’s model</Button>}
        {restarted ? <div class="relay-quit">continued in a new session after reconnecting</div> : null}
        {caught ? <div class="catches">{caught.problems.map((p) => <CaughtLine key={p.id} problem={p} />)}</div> : null}
        {waiting ? (
          <div class="relay-live"><span class="relay-doing">Offline · retrying</span></div>
        ) : continued ? (
          <div class="relay-quit">connection lost · continued below</div>
        ) : stopping ? (
          <div class="relay-live"><span class="relay-doing">Stopping…</span></div>
        ) : branch.state === "now" ? (
          <div class="relay-live">
            <span class="relay-doing">{doing(branch, render)}</span>
            {branch.startedMs != null ? <Elapsed since={branch.startedMs} /> : null}
            <QuietCall since={branch.lastOutputMs ?? branch.startedMs ?? null} tool={branch.liveLabel != null}
              stop={task ? () => task.action({ kind: "stopRole", attempt: branch.attemptID }) : undefined} />
          </div>
        ) : failed ? (
          // Product decision: a failed call is named "Failed" with the exit code
          // its process ended with (E43); the CLI's words follow it.
          <MarkLine title={branch.exitCode != null ? `Failed · exit ${branch.exitCode}` : "Failed"} text={branch.summary ?? ""} />
        )
        : stopped ? (
          <>
            {quit ? null : <div class="relay-quit">{render.files.length > 0 ? `Stopped · ${counted(render.files.length, "file")} changed so far` : "Stopped"}</div>}
            {summary ? <Folded lines={REPORT_LINES} ground={open ? "var(--soft)" : undefined}><Markdown text={summary} class="relay-report" /></Folded> : null}
          </>
        )
        : (summary ?? branch.summary) ? (
          <Folded lines={REPORT_LINES} ground={open ? "var(--soft)" : undefined}>
            {summary
              ? <Markdown text={summary} class="relay-report" />
              : <div class="relay-report selectable">{branch.summary}</div>}
          </Folded>
        ) : null}
        {/* The answers its approval requests got; each one is in the role's Actions. */}
        {approvals ? (
          <button type="button" class="relay-replies" onClick={() => openRole(id)} aria-description={`Opens ${branch.role}'s conversation`}>
            {approvals}
          </button>
        ) : null}
        {/* The user's direct conversation with this call stays on record here. */}
        {branch.replies && branch.replies.length > 0 ? (
          <button type="button" class="relay-replies" onClick={() => openRole(id)}>
            {`You talked with ${branch.role} · ${counted(branch.replies.length, "message")}`}
          </button>
        ) : null}
        {caught?.loop ? <LoopToggle calls={caught.loop.calls} refold={refold} /> : null}
      </div>
      {branch.state !== "now" && report ? <CopyButton text={() => report} tip={failed ? "Copy error" : "Copy report"} reveal corner /> : null}
    </div>
  );
}

// The problems a Review call found that block accepting the work, one line
// each: an open ring or a check, the problem, and its place at the line's end.
// A fixed line opens on who fixed it and the lines that changed.
// Problems seen open in this page. Product decision: the ring turns into a
// check only when the reader saw it open, once; Reduce Motion keeps it still.
const seenOpen = new Set<number>();

function CaughtLine({ problem }: { problem: BlockingProblem }) {
  const row = useContext(RowContext);
  const fixed = problem.fixed_in != null;
  const turning = fixed && seenOpen.has(problem.id);
  useEffect(() => {
    if (fixed) seenOpen.delete(problem.id);
    else seenOpen.add(problem.id);
  }, [fixed]);
  const place = problem.path ? `${problem.path}${problem.line != null ? `:${problem.line}` : ""}` : null;
  const fix = fixed ? problem.fix : undefined;
  const key = `catch-${problem.id}`;
  const open = !!fix && row.opened.has(key);
  const line = (
    <>
      <span class={`catch-mark${turning ? " turning" : ""}`} aria-label={fixed ? "Fixed" : "Open"}>
        {fixed ? <Icon name="checkmark" size={10} /> : <span class="catch-ring" />}
      </span>
      <span class="catch-text">{problem.text}</span>
      {fix ? <Chevron open={open} /> : null}
      {place ? <code class="catch-place">{place}</code> : null}
    </>
  );
  return (
    <div class={`catch${fixed ? " fixed" : ""}`}>
      {fix
        ? <button type="button" class="catch-line" aria-expanded={open} onClick={() => row.toggle(key)}>{line}</button>
        : <div class="catch-line">{line}</div>}
      {open ? (
        <div class="catch-code">
          <FixedBy fix={fix} />
          {fix.patch ? <DiffView patch={fix.patch} /> : null}
        </div>
      ) : null}
    </div>
  );
}

// The request a role row shows, as BranchView's product decision says.
function firstLine(text: string): string | undefined {
  return text.split("\n").find((line) => line !== "");
}

// A work call that starts when the role changing files finishes: the next row
// of the card, dimmed whole. It has no conversation yet, so nothing opens; its
// tip says when it starts.
// A role call not started yet: one Lead asked for, queued behind the role
// changing files, or, when planned, a next step Lead's plan gives a role. It
// has no call record yet, so its model and effort are the task's team
// setting, drawn as faint as the row.
export function QueuedView({ call, card, model, effort, planned = false }: {
  call: QueuedRoleData; card: string; model?: string | null; effort?: Effort | null; planned?: boolean;
}) {
  const name = call.role?.name ?? "Role";
  const first = firstLine(call.instructions);
  return (
    <div class={card}><div class="relay queued" data-tip={planned ? "Next in Lead's plan" : "Starts after the current file changes"}>
      <div class="relay-head">
        <span class="relay-tile"><RoleTile symbol={call.role?.symbol ?? "sparkles"} size={14} bare /></span>
        <div class="relay-ask">
          <span class="relay-role">{name}</span>
          <span class="relay-question">{first ?? ""}</span>
        </div>
        <span class="relay-model"><ModelEffort model={model} effort={effort} /></span>
        <span class="relay-time" />
        <span class="relay-status" />
      </div>
    </div></div>
  );
}

// Who fixed it: the roles of the writing calls between the two looks. With a
// terminal open the change may be the user's too, so it is only placed in time.
function FixedBy({ fix }: { fix: NonNullable<BlockingProblem["fix"]> }) {
  const roles = fix.roles.join(" and ");
  return (
    <span class="catch-by">
      {fix.terminal_overlap ? `Fixed during ${roles}'s work` : `Fixed by ${roles}`}
      {fix.added != null && fix.removed != null ? (
        <span class="catch-counts"><FileCounts file={{ additions: fix.added, deletions: fix.removed }} /></span>
      ) : null}
    </span>
  );
}

// The fold of the calls that fixed a Review's problems and the Review that
// checked them again, in a new session that never saw the first look.
function LoopToggle({ calls, refold }: { calls: number; refold: () => void }) {
  const row = useContext(RowContext);
  const open = row.opened.has(LOOP);
  return (
    <Button tactile="ghost" class="catch-loop" aria-expanded={open} onClick={() => { row.toggle(LOOP); refold(); }}>
      <Chevron open={open} />
      <span>{`Fix and second look in a fresh context · ${counted(calls, "call")}`}</span>
    </Button>
  );
}

// What the role is doing: its running tool, else its latest step, so a role
// that edits in an instant still says what it did last.
function doing(branch: TrunkBranch, render: ThreadRender): string {
  if (branch.liveLabel) return branch.liveLabel;
  const line = [...render.activity].reverse().find((l) => !["Thought", "Wrote", "Output"].includes(l.verb));
  if (!line) return "Working";
  if (line.verb === "Thinking") return "Thinking";
  return `${line.verb} ${line.verb === "Edited" ? basename(line.text) : line.text}`;
}

// Product decision: a running call that has shown nothing for five minutes,
// runs no tool and waits on no approval that would explain the quiet, gets the amber dot of a
// choice waiting on the user and "No output for 12m"; a role call puts Stop
// beside it (the Lead stops from the message box). New output clears it.
const QUIET_MS = 5 * 60_000;
type QuietProps = { since: number | null; tool: boolean; stop?: () => void };
function QuietCall(props: QuietProps) {
  const task = useContext(PaneContext);
  return task ? <QuietInTask task={task} {...props} /> : null;
}
function QuietInTask({ task, since, tool, stop }: QuietProps & { task: TaskView }) {
  const now = useClock(10_000);
  // A call waiting on the user's approval is quiet for a reason.
  const asking = useStore(task.store, (s) => s.control?.pending != null);
  if (since === null || tool || asking || now - since < QUIET_MS) return null;
  return (
    <span class="quiet-call">
      <TurnDot />
      <span>{`No output for ${seconds(Math.round((now - since) / 60_000) * 60)}`}</span>
      {stop ? <IconAction icon="stop" title="Stop" onClick={stop} /> : null}
    </span>
  );
}

// A clock that counts up from a start time.
export function Elapsed({ since }: { since: number }) {
  const now = useClock(1000);
  return <span class="elapsed">{clock(now - since)}</span>;
}

// The message a user sent, split from the attachment list the host added.
const ATTACHED = "\n\nAttached files (saved local copies):\n";
export function attachedMessage(text: string): { body: string; files: { name: string; path: string }[] } {
  const at = text.lastIndexOf(ATTACHED);
  if (at < 0) return { body: text, files: [] };
  try {
    const files = JSON.parse(text.slice(at + ATTACHED.length)) as { name: string; path: string }[];
    if (Array.isArray(files) && files.every((f) => typeof f.name === "string" && typeof f.path === "string")) {
      return { body: text.slice(0, at), files };
    }
  } catch {
    // Not the host's list; the whole text is the message.
  }
  return { body: text, files: [] };
}

// Product decision: a sent message folds after 8 lines so a long paste doesn't
// push the thread away; the chevron opens it in place.
const FOLD_LINES = 8;
// Product decision: a message the core did not send reads "Not sent" in red,
// with Back to composer to edit and send it again. A message on its way shows
// at once, quiet (`outgoing`); one that never reached the core is red with
// Retry (`failed`, the composer's).
export const NOT_SENT = "Not sent";
export function UserBubble({ text, delivery, flight, outgoing, failed }: {
  text: string; delivery: string | null; flight: boolean; outgoing?: boolean; failed?: ComponentChildren;
}) {
  const message = attachedMessage(text);
  const task = useContext(PaneContext);
  const back = () => {
    if (!task) return;
    task.setDraft(message.body);
    const pane = task.app.store.state.panes.findIndex((shown) => shown.id === task.id);
    if (pane >= 0) focusMessageBox(pane);
  };
  return (
    <div class={`user${outgoing ? " outgoing" : ""}${failed ? " failed" : ""}`}>
      <div class="user-line copy-host">
        {message.body ? <CopyButton text={() => message.body} reveal /> : null}
        <div class="user-bubble" style={flight ? replyFlight(text) : undefined}>
          {message.files.map((file) => <AttachedPreview key={file.path} name={file.name} path={file.path} />)}
          {message.body ? (
            <Folded lines={FOLD_LINES} ground="var(--soft)">
              <div class="user-text selectable">{message.body}</div>
            </Folded>
          ) : null}
        </div>
      </div>
      {failed ? <div class="user-delivery failed">{failed}</div>
        : delivery === NOT_SENT ? (
          <div class="user-delivery failed">
            <span>{NOT_SENT}</span>
            {task && message.body ? <Button tactile="ghost" class="user-back" onClick={back}>Back to composer</Button> : null}
          </div>
        ) : delivery ? <div class="user-delivery"><Icon name="clock" size={11} />{delivery}</div> : null}
    </div>
  );
}

// Product decision: a preview fits in 220 by 140pt, never larger than the image.
// Clicking a picture shows it whole over the window; another file shows in Finder.
// Neither opens the file in an app, so nothing attached can run.
function AttachedPreview({ name, path }: { name: string; path: string }) {
  const [broken, setBroken] = useState(false);
  const src = assetURL(path);
  const picture = previewKind(path) === "image" && !broken;
  return (
    <Button tactile="solid" class="attached-open" tip={picture ? `View ${name}` : `Show ${name} in Finder`}
      onClick={() => picture
        ? present(<button type="button" class="image-view" aria-label={`Close ${name}`} onClick={dismiss}><img src={src} alt={name} /></button>)
        : void native.openPath(path, "finder")}>
      {picture
        ? <img class="attached-image" src={src} alt={name} onError={() => setBroken(true)} />
        : <span class="attached-file"><Icon name="doc" size={12} />{name}</span>}
    </Button>
  );
}
