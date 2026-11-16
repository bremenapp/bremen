// A role's conversation in the center column: the Lead's instructions, what the
// role did, what it said, and the user's direct conversation with it. The
// message box under it writes to this role call. A file the call changed
// opens in the right panel, as the task's own changed files do.
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "preact/hooks";
import {
  attemptFilesKey, canRewind, loadAttemptFiles, missingReason, noAttemptFiles, showsChanges, type AttemptFiles,
} from "../../app/attemptFiles";
import { clock, counted, modelTitle } from "../../app/format";
import type { TaskView } from "../../app/taskView";
import { useCanAct } from "../paneHooks";
import { useStore, useStoreKeys } from "../../app/store";
import { approvals, proseWords, steps, type ApprovalBlock } from "../../app/thread";
import type { ReviewBasis } from "../../app/review";
import type { CommandRecord, FileChange, RunningCommandData as RunningCommand, ThreadRender, TrunkBlock, TrunkBranch } from "../../native/types";
import { RoleTile } from "../../ui/RoleTile";
import { Button, Copyable, CopyButton, Icon, IconAction, ProviderMark, Spinner, useNow } from "../../ui/common";
import { FileRow } from "../../ui/FileRow";
import { ApprovalText, BlockList } from "./blocks";
import { RowContext, type RowState } from "./context";
import { AuthorRow, UserBubble } from "./rows";
import { ThreadScroll } from "./scroll";
import { tipped } from "../../ui/tips";

// A call whose entry leaves the loaded items is found again by its attempt,
// loading the items around it; one that no longer exists goes back to the Lead.
export function RoleConversation({ task, entryID, openFile, back, reopen }: {
  task: TaskView; entryID: string; openFile: (file: FileChange, basis: ReviewBasis) => void; back: () => void;
  reopen: (entry: string) => void;
}) {
  useStore(task.store, (s) => s.threadVersion);
  const entry = task.thread.items.find((e) => e.id === entryID);
  const branch = entry && "branch" in entry.value ? entry.value.branch._0 : null;
  const attempt = useRef<number | null>(null);
  if (branch) attempt.current = branch.attemptID;
  const missing = !entry || !branch;
  useEffect(() => {
    if (!missing) return;
    const known = attempt.current;
    if (known === null) return back();
    let current = true;
    void task.callEntry(known).then((found) => {
      if (!current) return;
      if (found === null) back();
      else if (found !== entryID) reopen(found);
    });
    return () => { current = false; };
  }, [missing, entryID]);
  if (missing) {
    return (
      <div class="thread">
        <div class="thread-scroll"><div class="thread-column call-column"><BackToLead back={back} /></div></div>
      </div>
    );
  }
  return <Conversation task={task} branch={branch} render={entry.render} openFile={openFile} back={back} />;
}

function BackToLead({ back }: { back: () => void }) {
  return (
    <Button tactile="ghost" class="call-back" onClick={back} aria-label="Back to Lead">
      <Icon name="chevronLeft" size={9} />
      <span>Lead</span>
    </Button>
  );
}

function Conversation({ task, branch, render, openFile, back }: {
  task: TaskView; branch: TrunkBranch; render: ThreadRender; openFile: (file: FileChange, basis: ReviewBasis) => void; back: () => void;
}) {
  const s = useStoreKeys(task.store, ["control", "connected", "busy", "workspace", "workspaceRestore"]);
  useCanAct(task);
  const control = s.control;
  const files = useAttemptFiles(task, branch.attemptID);
  // The call's file the panel shows, so its row reads as the one open.
  const shown = useStore(task.panel, (p) => {
    const file = p.open ? p.file : null;
    return file && "call" in file && file.basis.kind === "call" && file.basis.attempt === branch.attemptID ? file.call.display_path : null;
  });
  const [actions, setActions] = useState(true);
  const [opened, setOpened] = useState<ReadonlySet<string>>(new Set());
  const words = useMemo(() => steps(branch.blocks).filter((b) => "prose" in b), [branch.blocks]);
  const rows = useMemo(() => actionRows(render, branch.blocks), [render, branch.blocks]);
  const checkpoint = files.snapshots?.attempt_id === branch.attemptID ? files.snapshots.checkpoint_id : null;
  const rowState: RowState = useMemo(() => ({
    opened,
    toggle: (id) => setOpened((now) => { const next = new Set(now); if (!next.delete(id)) next.add(id); return next; }),
    render,
    doneShown: false,
  }), [opened, render]);
  const scroller = useRef<HTMLDivElement>(null);
  const view = useMemo(() => Object.assign(new ThreadScroll(), { following: false }), []);
  const replies = branch.replies?.length ?? 0;
  const seenReplies = useRef(0);
  // A direct conversation reads from its end: the view follows it on opening
  // and whenever a new message joins it, until the reader scrolls away.
  useLayoutEffect(() => {
    const element = scroller.current;
    if (!element) return;
    if (replies > seenReplies.current) view.following = true;
    seenReplies.current = replies;
    view.settle(element, 0);
  });
  return (
    <div class="thread">
      <div ref={scroller} class="thread-scroll" onScroll={(event) => view.scrolled(event.currentTarget)}>
        <div class="thread-column call-column">
          <BackToLead back={back} />
          <div class="call-head">
            <RoleTile symbol={branch.symbol} size={28} working={branch.state === "now"} />
            <span class="call-name">{branch.role}</span>
            <span class="call-model"><ProviderMark provider={branch.provider} size={6} /><span>{modelTitle(branch.model)}</span></span>
            <span class="spacer" />
            {task.canRestoreFiles(s) && canRewind(files) && checkpoint != null ? (
              <Button tactile="ghost" class="call-action" tip="Restore files to before this call, including later calls and your edits."
                onClick={() => { task.rewindFiles(branch.attemptID, branch.role, checkpoint); back(); }}>
                Rewind files
              </Button>
            ) : null}
            {control?.running_roles?.some((r) => r.attempt_id === branch.attemptID) ? (
              <IconAction icon="stop" title={`Stop ${branch.role}`} onClick={() => task.action({ kind: "stopRole", attempt: branch.attemptID })} />
            ) : null}
          </div>
          <AuthorRow symbol="compass" name="Lead">
            <Copyable class="call-ask selectable" text={branch.title} />
          </AuthorRow>
          {rows.answers.length > 0 || rows.steps.length > 0 || rows.commands.length > 0 ? (
            <div class="call-actions">
              <button type="button" class="call-actions-toggle" aria-expanded={actions} onClick={() => setActions(!actions)}>
                <span>Actions</span>
                <span class={`call-actions-chevron${actions ? " open" : ""}`}><Icon name="chevronDown" size={8} /></span>
              </button>
              {actions ? <ActionList rows={rows} root={s.workspace?.path ?? null}
                running={control?.running_commands?.filter((c) => c.attempt_id === branch.attemptID) ?? []} /> : null}
            </div>
          ) : null}
          {words.length > 0 ? (
            <AuthorRow symbol={branch.symbol} name={branch.role}>
              <RowContext.Provider value={rowState}>
                <BlockList blocks={words} live={branch.state === "now"} />
              </RowContext.Provider>
            </AuthorRow>
          ) : null}
          {branch.state !== "now" && words.length > 0 ? (
            <div class="turn-footer"><CopyButton text={() => proseWords(words).join("\n\n")} tip="Copy as Markdown" /></div>
          ) : null}
          <AttemptFilesView files={files} shown={shown} open={(file) => {
            const diff = files.diff;
            if (diff) openFile(file, { kind: "call", attempt: diff.attempt_id, role: branch.role, start: diff.start_commit, end: diff.end_commit });
          }} />
          {(branch.replies ?? []).map((reply) => (
            <div key={reply.id} class="call-reply">
              <div class="call-reply-to">You → {branch.role}</div>
              <UserBubble text={reply.question} delivery={null} flight={false} />
              {reply.attempts.map((attempt) => <RoleWords key={attempt.attemptID} branch={attempt} rowState={rowState} />)}
            </div>
          ))}
        </div>
      </div>
    </div>
  );
}

// What the role said in one direct reply, after the answers its requests got.
function RoleWords({ branch, rowState }: { branch: TrunkBranch; rowState: RowState }) {
  const words = useMemo(() => steps(branch.blocks).filter((b) => "prose" in b), [branch.blocks]);
  const answers = useMemo(() => approvals(branch.blocks), [branch.blocks]);
  return (
    <>
      {answers.length > 0 ? (
        <div class="call-action-list">{answers.map((answer) => <ApprovalLine key={answer.id} answer={answer} />)}</div>
      ) : null}
      {words.length > 0 ? (
        <AuthorRow symbol={branch.symbol} name={branch.role}>
          <RowContext.Provider value={rowState}>
            <BlockList blocks={words} live={branch.state === "now"} />
          </RowContext.Provider>
        </AuthorRow>
      ) : null}
    </>
  );
}

type ActivityLine = ThreadRender["activity"][number];
interface ActionRows {
  readonly answers: readonly ApprovalBlock[];
  readonly steps: readonly ActivityLine[];
  readonly commands: readonly CommandRecord[];
}

// What the role did, each command once: activity lines name commands too, so
// they leave those to the command list, which carries each one's state. A
// command's line id is its tools block id then its record id (thread/render.rs).
// The list holds every command of the call in the order the role ran them, and
// first every answer the user sent to its requests, which never fold away.
export function actionRows(render: ThreadRender, blocks: readonly TrunkBlock[]): ActionRows {
  const commandLines = new Set<string>();
  const commands = new Map<string, CommandRecord>();
  for (const block of steps(blocks)) {
    if (!("tools" in block)) continue;
    for (const record of block.tools.tally.records) {
      commandLines.add(`${block.tools.id}${record.id}`);
      commands.set(record.id, record);
    }
  }
  return {
    answers: approvals(blocks),
    steps: render.activity.filter((line) => !commandLines.has(line.id)),
    commands: [...commands.values()],
  };
}

// Product decision: the last three commands and every running one stay in
// view; earlier ones fold behind one control at the top of the commands.
const RECENT_COMMANDS = 3;

// The commands the folded list shows.
export function foldedCommands(commands: readonly CommandRecord[]): readonly CommandRecord[] {
  const recent = commands.length - RECENT_COMMANDS;
  return commands.filter((record, index) => index >= recent || record.running);
}

// What the role did: its steps, then its commands with how long a running one has taken.
function ActionList({ rows, root, running }: {
  rows: ActionRows; root: string | null; running: readonly RunningCommand[];
}) {
  // Paths read from the task's folder, and a reply's first line reads as words, not markdown.
  const folder = root ? root.replace(/\/?$/, "/") : null;
  const clean = (line: ActivityLine) => {
    const text = line.mono ? line.text : line.text.replace(/[*_`]+/g, "");
    return folder ? text.replaceAll(folder, "") : text;
  };
  const [open, setOpen] = useState(false);
  const folded = foldedCommands(rows.commands);
  const earlier = rows.commands.length - folded.length;
  return (
    <div class="call-action-list">
      {rows.answers.map((answer) => <ApprovalLine key={answer.id} answer={answer} />)}
      {rows.steps.map((line) => (
        <div key={line.id} class="call-action-line">
          {/* A failure line takes the failed command's mark, never a check. */}
          <span class="call-action-mark"><span class={line.failed ? "failed" : ""}><Icon name={line.failed ? "xmark" : "checkmark"} size={9} /></span></span>
          <span class="call-action-text">
            <span class={line.failed ? "failed" : ""}>{line.verb}</span>{" "}
            <span class={line.mono ? "mono" : ""}>{clean(line)}</span>
          </span>
        </div>
      ))}
      {earlier > 0 ? (
        <Button tactile="ghost" class="call-action-earlier" aria-expanded={open} onClick={() => setOpen(!open)}>
          {open ? "Hide earlier commands" : `Show ${counted(earlier, "earlier command")}`}
        </Button>
      ) : null}
      {(open ? rows.commands : folded).map((record) => {
        const started = record.running ? running.find((c) => c.record_id === record.id)?.started_ms : undefined;
        const state = commandState(record);
        return (
          <div key={record.id} class="call-action-line copy-host">
            <span class="call-action-mark">
              {state === "running" ? <Spinner size={11} />
                : state === "unobserved" ? <Icon name="minusCircle" size={11} />
                : <span class={state === "failed" ? "failed" : ""}><Icon name={state === "failed" ? "xmark" : "checkmark"} size={9} /></span>}
            </span>
            <span class="call-action-text selectable">
              {state === "running" ? "Running" : "Ran"} <span class="mono">{record.command ?? "a command"}</span>
              {state === "unobserved" ? " until the call ended" : null}
            </span>
            {started != null ? <CommandClock since={started} /> : null}
            {record.command ? <CopyButton text={() => record.command!} reveal /> : null}
          </div>
        );
      })}
    </div>
  );
}

// The answer a request or question got: a check when allowed or answered, a
// cross when declined or cancelled, a dash when skipped or withdrawn before an
// answer.
function ApprovalLine({ answer }: { answer: ApprovalBlock }) {
  const icon = answer.outcome === "allowed" || answer.outcome === "answered" ? "checkmark"
    : answer.outcome === "withdrawn" || answer.outcome === "skipped" ? "minusCircle" : "xmark";
  return (
    <div class="call-action-line copy-host">
      <span class="call-action-mark"><Icon name={icon} size={icon === "minusCircle" ? 11 : 9} /></span>
      <span class="call-action-text selectable"><ApprovalText answer={answer} /></span>
      <CopyButton text={() => answer.asked} reveal />
    </div>
  );
}

// A command the call ended before it reported is neither a success nor a failure.
export function commandState(record: CommandRecord): "running" | "failed" | "unobserved" | "ran" {
  return record.running ? "running" : record.failed ? "failed" : record.unobserved ? "unobserved" : "ran";
}

function CommandClock({ since }: { since: number }) {
  const now = useNow(1000);
  return <span class="elapsed">{clock(now - since)}</span>;
}

// The call's files load again when its run, the task's session or the workflow moves on.
function useAttemptFiles(task: TaskView, attempt: number): AttemptFiles {
  const [files, setFiles] = useState<AttemptFiles>(noAttemptFiles);
  const latest = useRef(files);
  latest.current = files;
  const key = useStore(task.store, attemptFilesKey);
  useEffect(() => {
    const { control } = task.store.state;
    if (!control) return;
    let current = true;
    void loadAttemptFiles(task.id, control.session, attempt, latest.current, setFiles, () => current);
    return () => { current = false; };
  }, [attempt, key]);
  return files;
}

function AttemptFilesView({ files, shown, open }: {
  files: AttemptFiles; shown: string | null; open: (file: FileChange) => void;
}) {
  if (!showsChanges(files)) return null;
  const reason = missingReason(files);
  return (
    <div class="attempt-files">
      {reason !== null ? (
        <div class="changes-note" {...tipped(reason, true)}>{files.error === null ? "Changes not recorded" : "Couldn't load changes"}</div>
      ) : files.diff ? (
        <>
          {files.diff.files.length === 0 ? <div class="changes-note">No changed files</div> : null}
          {files.diff.files.map((file) => <FileRow key={file.display_path} file={file} open={() => open(file)}
            selected={file.display_path === shown} />)}
        </>
      ) : files.loading ? <div class="changes-note">Loading changes…</div> : null}
    </div>
  );
}
