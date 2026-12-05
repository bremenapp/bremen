// A role's conversation in the panel's role tab, in the order E41 draws it:
// the Lead's ask, the model with the call's tokens and time, then one flat
// list of what the role did (files read, the files it changed as one line,
// commands, its last words), then the user's direct conversation with it.
// The message box under it writes to this role call. Show <role>'s changes
// opens Changes filtered to the role; Rewind files sits at the top while the
// task can rewind.
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "preact/hooks";
import {
  attemptFilesKey, canRewind, loadAttemptFiles, missingReason, noAttemptFiles, showsChanges, type AttemptFiles,
} from "../../app/attemptFiles";
import { effortLevel } from "../../app/effort";
import { basename, counted, duration, modelTitle, tokenCount } from "../../app/format";
import { callTokens } from "../../app/teamRoles";
import type { TaskView } from "../../app/taskView";
import { useCanAct } from "../paneHooks";
import { useStore, useStoreKeys } from "../../app/store";
import { approvals, proseWords, steps, type ApprovalBlock } from "../../app/thread";
import type { ReviewBasis } from "../../app/review";
import type { CommandRecord, FileChange, RunningCommandData as RunningCommand, ThreadRender, TrunkBlock, TrunkBranch } from "../../native/types";
import type { ComponentChildren } from "preact";
import { Button, Copyable, CopyButton, Glyph, Icon, Spinner, providerLetter } from "../../ui/common";
import { FileRow } from "../../ui/FileRow";
import { ApprovalText, BlockList } from "./blocks";
import { RowContext, type RowState } from "./context";
import { Elapsed, UserBubble } from "./rows";
import { RoleTile } from "../../ui/RoleTile";
import { ThreadScroll } from "./scroll";
import { tipped } from "../../ui/tips";

// A call whose entry leaves the loaded items is found again by its attempt,
// loading the items around it; one that no longer exists closes its tab.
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
  if (missing) return <div class="thread" />;
  return <Conversation task={task} branch={branch} render={entry.render} openFile={openFile} back={back} />;
}

function Conversation({ task, branch, render, openFile, back }: {
  task: TaskView; branch: TrunkBranch; render: ThreadRender; openFile: (file: FileChange, basis: ReviewBasis) => void; back: () => void;
}) {
  const s = useStoreKeys(task.store, ["control", "connected", "busy", "workspace", "workspaceRestore", "report"]);
  const stopped = useStore(task.app.store, (state) => task.app.taskRow(task.id, state)?.status?.kind === "stopped");
  useCanAct(task);
  const control = s.control;
  const files = useAttemptFiles(task, branch.attemptID);
  // The call's file the panel shows, so its row reads as the one open.
  const shown = useStore(task.panel, (p) => {
    const file = p.open ? p.file : null;
    return file && "call" in file && file.basis.kind === "call" && file.basis.attempt === branch.attemptID ? file.call.display_path : null;
  });
  const [listed, setListed] = useState(false);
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
  const rewindable = task.canRestoreFiles(s) && canRewind(files) && checkpoint != null;
  const running = control?.running_roles?.some((r) => r.attempt_id === branch.attemptID) ?? false;
  const item = s.report?.attempts.find((a) => a.attempt.id === branch.attemptID) ?? null;
  const tokens = item ? callTokens(item) : 0;
  const effort = effortLevel(branch.effort);
  const changed = callChanges(files, render);
  const diff = changed && changed.note === null ? files.diff : null;
  const end = endWord(branch);
  return (
    <div class="thread">
      <div ref={scroller} class="thread-scroll" onScroll={(event) => view.scrolled(event.currentTarget)}>
        <div class="thread-column call-column">
          {stopped || rewindable || running ? (
            <div class="call-status">
              {stopped ? <span>Task stopped</span> : null}
              <span class="spacer" />
              {rewindable ? (
                // Product decision: a text button at the top of the call; its
                // tip says in one sentence what goes back.
                <Button tactile="ghost" class="call-rewind" disabled={!task.canAct()}
                  tip="Puts the task's files back to just before this call, with later calls and your edits."
                  onClick={() => { task.rewindFiles(branch.attemptID, branch.role, checkpoint!); back(); }}>
                  <Icon name="rewind" size={11} />Rewind files
                </Button>
              ) : null}
              {running ? (
                <Button tactile="ghost" class="call-rewind" onClick={() => task.action({ kind: "stopRole", attempt: branch.attemptID })}>
                  <Icon name="stop" size={10} />Stop {branch.role}
                </Button>
              ) : null}
            </div>
          ) : null}
          <div class="call-ask-block">
            <span class="call-label">Asked by Lead</span>
            <Copyable class="call-ask selectable" text={branch.title} />
          </div>
          <div class="call-meta">
            <span class="usage-tile">{providerLetter(branch.provider)}</span>
            <span>{modelTitle(branch.model)}{effort ? ` · ${effort}` : ""}</span>
            <span class="spacer" />
            {tokens > 0 ? <span class="call-meta-num">{tokenCount(tokens)}</span> : null}
            {branch.startedMs != null ? (
              branch.state === "now" ? <span class="call-meta-num"><Elapsed since={branch.startedMs} /></span>
                : branch.endedMs != null ? <span class="call-meta-num">{duration(branch.endedMs - branch.startedMs)}</span> : null
            ) : null}
          </div>
          <div class="call-list">
            {rows.answers.map((answer) => <ApprovalLine key={answer.id} answer={answer} />)}
            {rows.reads.map((path) => (
              <CallRow key={`read:${path}`} mark={<Icon name="doc" size={12} />} main={<span class="mono">{relative(path, s.workspace?.path ?? null)}</span>} sub="read" />
            ))}
            {changed ? (
              // Product decision: the changed files are one line, as E41 draws
              // it; a recorded diff opens it into a row per file, each opening
              // the call's diff of that file.
              <>
                <CallRow mark={<Icon name="pencil" size={11} />}
                  main={<span class="mono">{changed.names.join(" · ")}</span>}
                  sub={changed.note ?? <>changed {counted(changed.count, "file")}{changed.added || changed.removed ? <> · <span class="line-added">+{changed.added}</span> <span class="line-removed">−{changed.removed}</span></> : null}</>}
                  subTip={changed.tip}
                  toggle={diff && diff.files.length > 0 ? { open: listed, flip: () => setListed(!listed) } : null} />
                {listed && diff ? (
                  <div class="call-files">
                    {diff.files.map((file) => <FileRow key={file.display_path} file={file} path selected={file.display_path === shown}
                      open={() => openFile(file, { kind: "call", attempt: diff.attempt_id, role: branch.role, start: diff.start_commit, end: diff.end_commit })} />)}
                  </div>
                ) : null}
              </>
            ) : null}
            {rows.steps.map((line) => (
              <CallRow key={line.id} failed={line.failed}
                mark={<Icon name={line.failed ? "xmark" : "checkmark"} size={9} />}
                main={<><span class={line.failed ? "failed" : ""}>{line.verb}</span> {line.text}</>} />
            ))}
            <CommandRows commands={rows.commands}
              running={control?.running_commands?.filter((c) => c.attempt_id === branch.attemptID) ?? []} />
            {words.length > 0 ? (
              <div class={`call-row call-words${end ? ` ${end.kind}` : ""}`}>
                <span class="call-row-mark">{end ? <Icon name={end.icon} size={end.icon === "pause" ? 10 : 9} /> : <Spinner size={11} />}</span>
                <div class="call-row-body" style={end ? { "--end-word": JSON.stringify(`${end.word}: `) } : undefined}>
                  <RowContext.Provider value={rowState}>
                    <BlockList blocks={words} live={branch.state === "now"} />
                  </RowContext.Provider>
                </div>
                {branch.state !== "now" ? <CopyButton text={() => proseWords(words).join("\n\n")} tip="Copy as Markdown" reveal /> : null}
              </div>
            ) : null}
          </div>
          {(branch.replies ?? []).map((reply) => (
            <div key={reply.id} class="call-reply">
              <UserBubble text={reply.question} delivery={null} flight={false} />
              {reply.attempts.map((attempt) => <RoleWords key={attempt.attemptID} branch={attempt} rowState={rowState} />)}
            </div>
          ))}
          {changed && changed.count > 0 && item ? (
            <Button tactile="ghost" class="call-show-changes"
              onClick={() => task.panel.set({ tab: "changes", changedBy: item.attempt.assignment.role, file: null })}>
              <Icon name="doc" size={12} />Show {branch.role}'s changes
            </Button>
          ) : null}
        </div>
      </div>
    </div>
  );
}

// One line of what the call did: a mark, the line, and a quiet line under it.
// `toggle`: the row opens a list under it.
function CallRow({ mark, main, sub, subTip, failed = false, toggle = null }: {
  mark: ComponentChildren; main: ComponentChildren; sub?: ComponentChildren; subTip?: string | null; failed?: boolean;
  toggle?: { open: boolean; flip: () => void } | null;
}) {
  const body = (
    <>
      <span class="call-row-mark">{mark}</span>
      <span class="call-row-body">
        <span class={`call-row-main${toggle ? "" : " selectable"}`}>{main}</span>
        {sub ? <span class="call-row-sub" {...(subTip ? tipped(subTip, true) : {})}>{sub}</span> : null}
      </span>
      {toggle ? <span class={`call-row-chevron${toggle.open ? " open" : ""}`}><Icon name="chevronDown" size={8} /></span> : null}
    </>
  );
  return toggle ? (
    <button type="button" class={`call-row toggle${failed ? " failed" : ""}`} aria-expanded={toggle.open} onClick={toggle.flip}>{body}</button>
  ) : <div class={`call-row${failed ? " failed" : ""}`}>{body}</div>;
}

// The word before the role's last words once the call ended, and its mark.
function endWord(branch: TrunkBranch): { word: string; icon: "checkmark" | "xmark" | "pause"; kind: string } | null {
  if (branch.state === "now") return null;
  if (branch.endReason === "cancelled") return { word: "Stopped", icon: "pause", kind: "stopped" };
  if (branch.endReason === "error") return { word: "Failed", icon: "xmark", kind: "failed" };
  return { word: "Done", icon: "checkmark", kind: "done" };
}

// The files the call changed as one line: from its recorded diff, or the
// files it reported while no diff is recorded. A diff that could not be
// recorded says so, with its reason as the tip.
function callChanges(files: AttemptFiles, render: ThreadRender): {
  names: string[]; count: number; added: number; removed: number; note: string | null; tip: string | null;
} | null {
  const sum = (list: readonly { additions?: number | null; deletions?: number | null }[]) => ({
    added: list.reduce((n, f) => n + (f.additions ?? 0), 0), removed: list.reduce((n, f) => n + (f.deletions ?? 0), 0),
  });
  if (showsChanges(files)) {
    const reason = missingReason(files);
    if (reason !== null) {
      return { names: render.files.map((f) => basename(f.path)), count: render.files.length, added: 0, removed: 0,
        note: files.error === null ? "Changes not recorded" : "Couldn't load changes", tip: reason };
    }
    if (files.diff) {
      if (files.diff.files.length === 0) return null;
      return { names: files.diff.files.map((f) => basename(f.display_path)), count: files.diff.files.length, ...sum(files.diff.files), note: null, tip: null };
    }
  }
  if (render.files.length === 0) return null;
  return { names: render.files.map((f) => basename(f.path)), count: render.files.length, ...sum(render.files), note: null, tip: null };
}

function relative(path: string, root: string | null): string {
  const folder = root ? root.replace(/\/?$/, "/") : null;
  return folder && path.startsWith(folder) ? path.slice(folder.length) : path;
}

// What the role said in one direct reply, after the answers its requests got.
function RoleWords({ branch, rowState }: { branch: TrunkBranch; rowState: RowState }) {
  const words = useMemo(() => steps(branch.blocks).filter((b) => "prose" in b), [branch.blocks]);
  const answers = useMemo(() => approvals(branch.blocks), [branch.blocks]);
  return (
    <>
      {answers.length > 0 ? (
        <div class="call-list">{answers.map((answer) => <ApprovalLine key={answer.id} answer={answer} />)}</div>
      ) : null}
      {words.length > 0 ? (
        // Product decision: a direct answer is the role's mark beside its words (E41).
        <div class="call-answer">
          <span class="call-answer-mark"><RoleTile symbol={branch.symbol} size={14} working={branch.state === "now"} bare /></span>
          <div class="call-answer-words">
            <RowContext.Provider value={rowState}>
              <BlockList blocks={words} live={branch.state === "now"} />
            </RowContext.Provider>
          </div>
        </div>
      ) : null}
    </>
  );
}

type ActivityLine = ThreadRender["activity"][number];
interface ActionRows {
  readonly answers: readonly ApprovalBlock[];
  readonly reads: readonly string[];
  readonly steps: readonly ActivityLine[];
  readonly commands: readonly CommandRecord[];
}

// Activity the list draws in its own rows: commands with their state, reads
// file by file, and edits as the one line of changed files. Thinking is the
// role's own and stays in the Lead's view.
const OWN_ROWS = new Set(["Edited", "Read", "Thought", "Thinking"]);

// What the role did, each command once: activity lines name commands too, so
// they leave those to the command list, which carries each one's state. A
// command's line id is its tools block id then its record id (thread/render.rs).
// The list holds every command of the call in the order the role ran them, and
// first every answer the user sent to its requests, which never fold away.
export function actionRows(render: ThreadRender, blocks: readonly TrunkBlock[]): ActionRows {
  const commandLines = new Set<string>();
  const commands = new Map<string, CommandRecord>();
  const reads = new Set<string>();
  for (const block of steps(blocks)) {
    if (!("tools" in block)) continue;
    for (const path of block.tools.tally.read) reads.add(path);
    for (const record of block.tools.tally.records) {
      commandLines.add(`${block.tools.id}${record.id}`);
      commands.set(record.id, record);
    }
  }
  return {
    answers: approvals(blocks),
    reads: [...reads],
    steps: render.activity.filter((line) => !commandLines.has(line.id) && !OWN_ROWS.has(line.verb)),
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

const COMMAND_WORD = { running: "running", failed: "failed", unobserved: "stopped with the call", ran: "ran" } as const;

// The call's commands, each with its state under it and how long a running one has taken.
function CommandRows({ commands, running }: { commands: readonly CommandRecord[]; running: readonly RunningCommand[] }) {
  const [open, setOpen] = useState(false);
  const folded = foldedCommands(commands);
  const earlier = commands.length - folded.length;
  return (
    <>
      {earlier > 0 ? (
        <Button tactile="ghost" class="call-action-earlier" aria-expanded={open} onClick={() => setOpen(!open)}>
          {open ? "Hide earlier commands" : `Show ${counted(earlier, "earlier command")}`}
        </Button>
      ) : null}
      {(open ? commands : folded).map((record) => {
        const started = record.running ? running.find((c) => c.record_id === record.id)?.started_ms : undefined;
        const state = commandState(record);
        return (
          <div key={record.id} class={`call-row copy-host${state === "failed" ? " failed" : ""}`}>
            <span class="call-row-mark">{state === "running" ? <Spinner size={11} /> : <Glyph kind="terminal" size={12} />}</span>
            <span class="call-row-body">
              <span class="call-row-main selectable"><span class="mono">{record.command ?? "a command"}</span></span>
              <span class="call-row-sub">{COMMAND_WORD[state]}{started != null ? <> · <Elapsed since={started} /></> : null}</span>
            </span>
            {record.command ? <CopyButton text={() => record.command!} reveal /> : null}
          </div>
        );
      })}
    </>
  );
}

// The answer a request or question got: a check when allowed or answered, a
// cross when declined or cancelled, a dash when skipped or withdrawn before an
// answer.
function ApprovalLine({ answer }: { answer: ApprovalBlock }) {
  const icon = answer.outcome === "allowed" || answer.outcome === "answered" ? "checkmark"
    : answer.outcome === "withdrawn" || answer.outcome === "skipped" ? "minusCircle" : "xmark";
  return (
    <div class="call-row copy-host">
      <span class="call-row-mark"><Icon name={icon} size={icon === "minusCircle" ? 11 : 9} /></span>
      <span class="call-row-body"><span class="call-row-main selectable"><ApprovalText answer={answer} /></span></span>
      <CopyButton text={() => answer.asked} reveal />
    </div>
  );
}

// A command the call ended before it reported is neither a success nor a failure.
export function commandState(record: CommandRecord): "running" | "failed" | "unobserved" | "ran" {
  return record.running ? "running" : record.failed ? "failed" : record.unobserved ? "unobserved" : "ran";
}

// The call's files load again when its run, the task's session or the workflow moves on.
export function useAttemptFiles(task: TaskView, attempt: number): AttemptFiles {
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
