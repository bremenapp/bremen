// The panel on the right: the plan, what changed and the tokens each role used.
// A changed file opens its diff, or the file itself when it is a page, picture,
// Markdown or patch. A row of the plan and a line of a diff each take comments,
// which one bar under the Plan and Changes tabs sends to the Lead together.
import { Fragment, type ComponentChildren } from "preact";
import { useEffect, useMemo, useRef, useState } from "preact/hooks";
import { basename, counted, dirname } from "../../app/format";
import type { TaskView } from "../../app/taskView";
import { callByEntry, sameCall, type RoleCallEntry } from "../../app/directChat";
import { useCanAct } from "../paneHooks";
import { showPaneTab, toggleTerminal, togglePane, type Panel, type PaneTab, type PanelFile } from "../../app/pane";
import { previewKind, previewURL } from "../../app/preview";
import {
  addPlanComment, decisionTarget, editComment, looseLabel, loosePlanComments, removeComments, reviewMessage, reviews, samePlanItem,
  todoTarget, type PlanTarget, type ReviewBasis,
} from "../../app/review";
import { useStore } from "../../app/store";
import { isViewed, marksFor, nextUnviewed, setViewed, viewed } from "../../app/viewed";
import { native } from "../../native/host";
import type { FileChange } from "../../native/types";
import { DiffView } from "../../ui/DiffView";
import { FileCounts, FileRow } from "../../ui/FileRow";
import { FilePreview } from "../../ui/FilePreview";
import { CommentCard, CommentEditor } from "../../ui/Comments";
import { RoleTile } from "../../ui/RoleTile";
import { Segments } from "../../ui/Segments";
import { Caught } from "../../ui/Caught";
import { Button, Copyable, CopyButton, Glyph, Icon, IconAction, Spinner } from "../../ui/common";
import { showMenu } from "../../ui/menu";
import { RecordPanel } from "./Record";
import { Composer } from "../Composer";
import { RoleConversation } from "../thread/RoleConversation";
import { TerminalView } from "./Terminal";
import { focusMessageBox } from "../../ui/dropTarget";
import { editable } from "../../ui/focus";
import { tipped } from "../../ui/tips";

const NO_FILES: readonly FileChange[] = [];

// The buttons at the right end of the header open and close the panel and the
// terminal, each on its own: on the task's header while the right column is
// closed, on the column's while it is open, so they do not move. A task with
// no folder has the terminal only.
export function ColumnButtons({ column, panel, terminal, bare }: { column: Panel; panel: boolean; terminal: boolean; bare: boolean }) {
  return (
    <span class="column-buttons">
      <Button tactile="plain" class={`pane-button${terminal ? " open" : ""}`} onClick={() => toggleTerminal(column)}
        tip={terminal ? "Hide terminal, ⌃`" : "Show terminal, ⌃`"} aria-label={terminal ? "Hide Terminal" : "Show Terminal"}>
        <Glyph kind="terminal" size={16} />
      </Button>
      {bare ? null : (
        <Button tactile="plain" class={`pane-button panel-glyph${panel ? " open" : ""}`} onClick={() => togglePane(column)}
          tip={panel ? "Hide panel, ⌥⌘0" : "Show panel, ⌥⌘0"} aria-label={panel ? "Hide Panel" : "Show Panel"}>
          <Glyph kind="panel" size={16} />
        </Button>
      )}
    </span>
  );
}

// The right column: the panel above, the terminal below, or either alone.
export function TaskPanel({ view, file, select, panel, terminal, bare }: {
  view: TaskView; file: PanelFile; select: (file: PanelFile) => void; panel: boolean; terminal: boolean; bare: boolean;
}) {
  const files = useStore(view.store, (s) => s.changes?.files) ?? NO_FILES;
  const root = useStore(view.store, (s) => view.openWorkspacePath(s));
  const baseline = useStore(view.store, (s) => s.workspace?.baseline_commit ?? null);
  const baseBranch = useStore(view.store, (s) => s.workspace?.base_branch ?? null);
  const task = view.id;
  // Kept while the file is, so its diff is not drawn again on unrelated updates.
  const review = useMemo(() => {
    if (file && "call" in file) return { task, path: file.call.display_path, basis: file.basis };
    if (file && "path" in file) return { task, path: file.path, basis: { kind: "task", baseline, baseBranch } as const };
    return undefined;
  }, [file, task, baseline, baseBranch]);
  const chosen = useStore(view.panel, (p) => p.tab);
  const role = useStore(view.panel, (p) => p.role);
  // Thread updates stream in; redraw only when the open call itself changes.
  const call = useStore(view.store, () => (role === null ? null : callByEntry(view, role)), sameCall);
  // An open file shows Changes.
  const tab = file ? "changes" : chosen;
  const open = file && "path" in file ? files.find((f) => f.display_path === file.path) : undefined;
  let body;
  if (tab === "plan") {
    body = <PlanPanel view={view} />;
  } else if (tab === "record") {
    body = <RecordPanel view={view} select={select} />;
  } else if (tab === "role" && role !== null) {
    body = <RoleTab view={view} entry={role} call={call} select={select} />;
  } else if (file && "call" in file) {
    // The call patch is historical; a live workspace preview could show later edits.
    body = <FileDiff file={file.call} root={null} context="Call changes" back={() => select(null)}
      review={review} />;
  } else if (open && file && "path" in file) {
    body = <FileDiff key={`${open.display_path}:${file.line ?? ""}`} file={open} root={root} back={() => select(null)}
      line={file.line ?? undefined} review={review} marks next={() => {
        const next = nextUnviewed(files, open, marksFor(task));
        select(next ? { path: next.display_path } : null);
      }} />;
  } else if (file && "view" in file && root !== null) {
    body = <FileView key={`${file.view}:${file.line ?? ""}`} root={root} path={file.view} line={file.line ?? null} back={() => select(null)} />;
  } else {
    body = <ChangesList view={view} root={root} open={(f) => select({ path: f.display_path })} />;
  }
  // Escape leaves an open file for the list; outside a text field it closes the
  // role tab and returns to the Lead's message box; then it closes a panel laid
  // over a narrow pane's conversation (screens.css sets it absolute) and returns
  // to that pane's message box. The terminal keeps its Escape for the shell, and
  // a field that handled it keeps it.
  const escape = (event: KeyboardEvent) => {
    if (event.key !== "Escape" || event.defaultPrevented || (event.target as Element).closest(".terminal-pane")) return;
    const aside = event.currentTarget as HTMLElement;
    const pane = () => Number(aside.closest<HTMLElement>("[data-pane]")?.dataset.pane);
    if (file) {
      event.preventDefault();
      select(null);
    } else if (tab === "role" && !editable(event.target as Element)) {
      event.preventDefault();
      view.closeRole();
      focusMessageBox(pane());
    } else if (getComputedStyle(aside).position === "absolute") {
      event.preventDefault();
      togglePane(view.panel);
      focusMessageBox(pane());
    }
  };
  const tabButton = (title: string, value: PaneTab, count = 0, leading?: ComponentChildren) => (
    <button type="button" class={`panel-tab${tab === value ? " on" : ""}`} aria-selected={tab === value} role="tab"
      onClick={() => showPaneTab(view.panel, value)}>
      {leading}
      <span>{title}</span>
      {count > 0 ? <span class="panel-tab-count">{count}</span> : null}
    </button>
  );
  return (
    <aside class={`panel sheet-screen${file || terminal || tab === "role" ? " reading" : ""}`} aria-label="Panel" onKeyDown={escape}>
      <header class="panel-bar" role={panel ? "tablist" : undefined}>
        {panel ? tabButton("Plan", "plan") : null}
        {panel ? tabButton("Changes", "changes", files.length) : null}
        {panel ? tabButton("Record", "record") : null}
        {panel && role !== null ? (
          <span class="role-tab">
            {tabButton(call?.role ?? "Role", "role", 0, call ? <RoleTile symbol={call.symbol} size={16} /> : null)}
            <IconAction icon="xmark" title={`Close ${call?.role ?? "role"} conversation`} onClick={() => view.closeRole()} />
          </span>
        ) : null}
        <span class="spacer" />
        <ColumnButtons column={view.panel} panel={panel} terminal={terminal} bare={bare} />
      </header>
      {panel ? (
        <div class={`panel-part${terminal ? " above" : ""}`}>
          {/* The tabs and column buttons stay usable when a tab fails to draw. */}
          <Caught key={`${tab}:${tab === "role" ? role : shownPath(file)}`} title="Couldn't show the panel">{body}</Caught>
          {tab !== "record" && tab !== "role" ? <ReviewBar view={view} /> : null}
        </div>
      ) : null}
      {terminal ? <Caught title="Couldn't show the terminal"><TerminalView view={view} below={panel} /></Caught> : null}
    </aside>
  );
}

// A role's conversation and, once its call is found, a box that writes to it.
// Its changed files open in Changes, and the tab stays to come back to.
function RoleTab({ view, entry, call, select }: {
  view: TaskView; entry: string; call: RoleCallEntry | null; select: (file: PanelFile) => void;
}) {
  return (
    <div class="panel-role">
      <div class="thread-stack">
        <RoleConversation task={view} entryID={entry} openFile={(file, basis) => select({ call: file, basis })}
          back={() => view.closeRole()} reopen={(next) => view.openRole(next)} />
      </div>
      {call ? (
        <div class="panel-role-bottom">
          <Composer task={view} to={call} openCall={(next) => view.openRole(next)} back={() => view.closeRole()} />
        </div>
      ) : null}
    </div>
  );
}

// The open file's path, so opening another file draws the panel again.
function shownPath(file: PanelFile): string {
  if (!file) return "";
  return "call" in file ? file.call.display_path : "path" in file ? file.path : file.view;
}

// The plan is the Lead's own; the user answers a to-do or a decision with a
// comment under it, which waits there until the bar below sends it.
function PlanPanel({ view }: { view: TaskView }) {
  const plan = useStore(view.store, (s) => s.taskPlan);
  const request = useStore(view.app.store, (s) => view.app.taskRow(view.id, s)?.request ?? "");
  useEffect(() => view.refreshPlan(), []);
  const goal = plan?.goal ? plan.goal : request;
  const todos = useMemo(() => (plan?.items ?? []).map(todoTarget), [plan]);
  const decisions = useMemo(() => (plan?.decisions ?? []).map(decisionTarget), [plan]);
  const all = useStore(reviews, (r) => r.plan);
  const mine = useMemo(() => all.filter((c) => c.task === view.id), [all, view.id]);
  // The row a new comment is being written under, or the comment being edited.
  const [writing, setWriting] = useState<PlanTarget | null>(null);
  const [editing, setEditing] = useState<string | null>(null);
  const card = (comment: (typeof mine)[number], label: string) => editing === comment.id
    ? <CommentEditor key={comment.id} initial={comment.text} label={label} cancel={() => setEditing(null)}
        save={(text) => { editComment(comment.id, text); setEditing(null); }} />
    : <CommentCard key={comment.id} label={label} text={comment.text}
        edit={() => { setWriting(null); setEditing(comment.id); }} remove={() => removeComments([comment.id])} />;
  // `notes`: whether the row carries its comments. A decision has only its
  // text, so the first of two that read the same carries them for both.
  const row = (target: PlanTarget, key: string, notes = true) => (
    <Fragment key={key}>
      <div class="plan-item copy-host">
        {target.kind === "todo" ? (
          <span class="plan-mark">
            {target.state === "done" ? <span class="plan-done"><Icon name="checkmark" size={8} /></span>
              : target.state === "in progress" ? <Spinner size={14} /> : <span class="plan-open" />}
          </span>
        ) : null}
        <span class={`plan-text${target.state === "done" ? " done" : target.state === "in progress" ? " running" : ""}`}>{target.text}</span>
        {target.role ? <RoleTile symbol={target.role.symbol} size={22} /> : null}
        <Button tactile="ghost" class="copy-button reveal corner plan-comment-button" tip="Comment for the Lead"
          aria-label={`Comment on ${target.kind === "todo" ? "to-do" : "decision"}: ${target.text}`}
          onClick={() => { setEditing(null); setWriting(target); }}>
          <Icon name="plus" size={12} />
        </Button>
        <CopyButton text={() => target.text} reveal corner />
      </div>
      {notes ? mine.filter((c) => samePlanItem(c.item, target)).map((c) => card(c, "Your comment")) : null}
      {notes && writing && samePlanItem(writing, target) ? (
        <CommentEditor label="Your comment" cancel={() => setWriting(null)}
          save={(text) => { addPlanComment({ task: view.id, item: target, text }); setWriting(null); }} />
      ) : null}
    </Fragment>
  );
  return (
    <div class="panel-scroll plan selectable">
      {/* A comment whose row the Lead has since taken out of the plan names the row it was on. */}
      {loosePlanComments([...todos, ...decisions], mine).map((c) => card(c, looseLabel(c.item, plan !== null)))}
      <div class="panel-label">Goal</div>
      <Copyable class="plan-goal" text={goal} />
      {todos.length > 0 ? <div class="panel-label">To-do</div> : null}
      {todos.map((target) => row(target, target.id!))}
      {decisions.length > 0 ? <div class="panel-label">Decisions</div> : null}
      {decisions.map((target, index) => {
        // Keyed by its text and which of that text it is, so a comment being
        // written stays with its decision when the plan is saved again.
        const nth = decisions.slice(0, index).filter((other) => samePlanItem(other, target)).length;
        return row(target, `${nth}:${target.text}`, nth === 0);
      })}
    </div>
  );
}

function ChangesList({ view, root, open }: { view: TaskView; root: string | null; open: (file: FileChange) => void }) {
  const marks = useStore(viewed, (v) => marksFor(view.id, v.marks));
  const branch = useStore(view.store, (s) => s.workspace?.branch ?? "");
  const changes = useStore(view.store, (s) => s.changes);
  const error = useStore(view.store, (s) => s.changesError);
  return (
    <div class="panel-changes">
      <div class="changes-branch">
        <Glyph kind="branch" size={13} />
        <span class="changes-branch-name">{branch}</span>
        <span class="spacer" />
        <WorkspaceOpenMenu path={root} />
      </div>
      <div class="panel-scroll">
        {/* A failed read keeps the last list and says so in one line; the reason is its tip. */}
        {error ? <div class="changes-note" {...tipped(error, true)}><Icon name="triangle" size={11} /> Couldn't refresh</div> : null}
        {changes && !changes.baseline_available ? <div class="changes-note">No saved starting point to compare against.</div> : null}
        {changes && changes.files.length === 0 ? <div class="changes-note">No changed files</div> : null}
        {changes?.files.map((file) => (
          <FileRow key={file.display_path} file={file} open={() => open(file)} viewed={isViewed(marks, file)} />
        ))}
      </div>
    </div>
  );
}

const MODES = [["preview", "Preview"], ["diff", "Diff"]] as const;

// A page, image, Markdown or patch still in the workspace opens as itself, with
// its diff on the other side of a Preview | Diff switch; everything else opens
// as its diff.
function FileDiff({ file, root, context, back, line, review, marks, next }: {
  file: FileChange; root: string | null; context?: string; back: () => void; line?: number;
  review?: { task: number; path: string; basis: ReviewBasis };
  // Whether the file takes a viewed mark; a call's file does not.
  marks?: boolean;
  // Opens what follows a file just marked viewed.
  next?: () => void;
}) {
  const previewable = root !== null && file.status !== "deleted" && previewKind(file.display_path) !== null;
  // A path with a line opens on that line of the diff.
  const [previewing, setPreviewing] = useState(previewable && line === undefined);
  const task = review?.task ?? 0;
  const seen = useStore(viewed, (v) => marks === true && isViewed(marksFor(task, v.marks), file));
  return (
    <div class="file-diff">
      <FileBar path={file.display_path} context={context} back={back} patch={file.patch_omitted ? null : file.patch}>
        <FileCounts file={file} />
        {previewable ? (
          <Segments options={MODES} value={previewing ? "preview" : "diff"} choose={(mode) => setPreviewing(mode === "preview")} />
        ) : null}
        {marks ? (
          <label class="viewed-toggle" {...tipped("Clears when the file changes again")}>
            <input type="checkbox" checked={seen} onChange={(event) => {
              const on = event.currentTarget.checked;
              setViewed(task, file, on);
              if (on) next?.();
            }} />
            <span class="viewed-box" aria-hidden="true"><Icon name="checkmark" size={8} /></span>
            <span class="viewed-label">Viewed</span>
          </label>
        ) : null}
      </FileBar>
      {previewing && root !== null ? (
        <div class="file-preview"><FilePreview root={root} path={file.display_path} /></div>
      ) : (
        <div class="panel-scroll diff-scroll">
          {file.patch != null && !file.patch_omitted ? <DiffView patch={file.patch} review={review} line={line} />
            : <div class="changes-note padded">Can't preview a binary or large file.</div>}
        </div>
      )}
    </div>
  );
}

// Opens the work folder in another app: each item carries that app's own icon,
// and the button the open-outside icon every Open uses.
function WorkspaceOpenMenu({ path }: { path: string | null }) {
  const open = (using: "finder" | "editor" | "terminal") => { if (path) void native.openPath(path, using); };
  return (
    <Button tactile="ghost" class="open-menu" disabled={path === null} tip="Open the work folder" aria-label="Open the work folder in"
      onClick={(event) => showMenu(event, [
        { title: "Finder", app: "finder", run: () => open("finder") },
        { title: "Editor", app: "editor", run: () => open("editor") },
        { title: "Terminal", app: "terminal", run: () => open("terminal") },
      ])}>
      <Icon name="external" size={12} />
      <Icon name="chevronDown" size={7} />
    </Button>
  );
}

// A file's header: back to the list, then the file's name and folder, then its
// controls. With a diff, the one copy button offers the path or the diff.
function FileBar({ path, context, back, patch, children }: {
  path: string; context?: string; back: () => void; patch?: string | null; children?: ComponentChildren;
}) {
  return (
    <div class="file-diff-bar">
      <button type="button" class="file-back" onClick={back} aria-label="Back to changes">
        <Icon name="chevronLeft" size={9} />
        {context ? <span class="fog small">{context}</span> : null}
        <span class="file-name">{basename(path)}</span>
        <span class="file-folder">{dirname(path)}</span>
      </button>
      {patch == null ? <CopyButton text={() => path} tip="Copy path" /> : (
        <Button tactile="ghost" class="copy-button" tip="Copy path or diff" aria-label="Copy"
          onClick={(event) => showMenu(event, [
            { title: "Copy Path", run: () => void native.copy(path) },
            { title: "Copy Diff", run: () => void native.copy(patch) },
          ])}>
          <Icon name="copy" size={12} />
        </Button>
      )}
      <span class="spacer" />
      {children}
    </div>
  );
}

// A workspace file the conversation named that this task did not change: as
// itself when it is a page, picture, Markdown or patch, otherwise its text with
// line numbers, opened at the line the path named.
function FileView({ root, path, line, back }: { root: string; path: string; line: number | null; back: () => void }) {
  return (
    <div class="file-diff">
      <FileBar path={path} back={back} />
      {previewKind(path) !== null && line === null
        ? <div class="file-preview"><FilePreview root={root} path={path} /></div>
        : <TextView root={root} path={path} line={line} />}
    </div>
  );
}

// Product decision: a file shows up to 2 MB of text; past that, it opens in the editor.
const TEXT_LIMIT = 2 * 1024 * 1024;
function TextView({ root, path, line }: { root: string; path: string; line: number | null }) {
  const [text, setText] = useState<string | null | undefined>(undefined);
  useEffect(() => {
    let current = true;
    void previewURL(root, path).then(async (url) => {
      try {
        const response = url ? await fetch(url) : null;
        const blob = response?.ok ? await response.blob() : null;
        const body = blob && blob.size <= TEXT_LIMIT ? await blob.text() : null;
        if (current) setText(body);
      } catch {
        if (current) setText(null);
      }
    });
    return () => { current = false; };
  }, [root, path]);
  const target = useRef<HTMLDivElement>(null);
  useEffect(() => target.current?.scrollIntoView({ block: "center" }), [text]);
  if (text === undefined) return <div class="panel-scroll" />;
  if (text === null) return <div class="changes-note padded">Can't preview this file.</div>;
  // Two columns of one text each, so a long file stays a few nodes; the line
  // named is marked by a band at its row.
  const count = text.replace(/\n$/, "").split("\n").length;
  return (
    <div class="panel-scroll diff-scroll">
      <Copyable class="text-view" text={text}>
        {line !== null && line <= count ? <div class="text-line" ref={target} style={{ top: `calc(${line - 1} * var(--text-row))` }} /> : null}
        <pre class="text-numbers">{Array.from({ length: count }, (_, i) => i + 1).join("\n")}</pre>
        <pre class="text-body selectable">{text}</pre>
      </Copyable>
    </div>
  );
}

// The task's unsent comments, on its diffs and its plan, sent together to the
// Lead as one message. While a sheet waits for an answer, the answer comes first.
function ReviewBar({ view }: { view: TaskView }) {
  const all = useStore(reviews, (r) => r);
  const comments = all.comments.filter((c) => c.task === view.id);
  const plan = all.plan.filter((c) => c.task === view.id);
  const ids = [...plan, ...comments].map((c) => c.id);
  const ready = useStore(view.store, (s) => view.canSendReview(s));
  const waits = useStore(view.store, (s) => view.asksInSheet(s));
  useCanAct(view);
  if (ids.length === 0) return null;
  const send = () => view.sendReview(reviewMessage(comments, plan), () => removeComments(ids));
  return (
    <div class="review-bar">
      <span>{counted(ids.length, "comment")}</span>
      <span class="spacer" />
      <Button tactile="ghost" class="review-discard" onClick={() => removeComments(ids)}>Discard</Button>
      <Button tactile="plain" class="dialog-button primary" disabled={!ready} onClick={send}
        tip={waits ? "Answer the Lead first" : undefined}>Send to Lead</Button>
    </div>
  );
}
