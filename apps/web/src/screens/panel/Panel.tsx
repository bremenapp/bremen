// The panel on the right: the task's team, the Lead's plan and what changed,
// then a role's conversation as the last tab. A changed file opens its diff,
// or the file itself when it is a page, picture, Markdown or patch. A row of
// the plan and a line of a diff each take comments, which one bar under the
// Plan and Changes tabs sends to the Lead together.
import type { ComponentChildren } from "preact";
import { useEffect, useMemo, useState } from "preact/hooks";
import { basename, counted, messageExcess } from "../../app/format";
import type { TaskView } from "../../app/taskView";
import { callByEntry, sameCall, type RoleCallEntry } from "../../app/directChat";
import { usePushing, useCanAct } from "../paneHooks";
import { showPaneTab, toggleTerminal, togglePane, type Panel, type PaneTab, type PanelFile } from "../../app/pane";
import { confirmReview, describeBasis, lineRange, planItemLabel, quotedLines, removeComments, reviewMessage, reviews, taskReview, written } from "../../app/review";
import { useStore } from "../../app/store";
import { marksFor, nextUnviewed } from "../../app/viewed";
import { RoleTile } from "../../ui/RoleTile";
import { confirm } from "../../ui/Modal";
import { ReviewCard } from "../../ui/Comments";
import { Caught } from "../../ui/Caught";
import { Button, Glyph, IconAction } from "../../ui/common";
import { Composer } from "../Composer";
import { RoleConversation } from "../thread/RoleConversation";
import { TerminalView } from "./Terminal";
import { BrowserColumn } from "./Browser";
import { ChangesStatus, ChangedBy, ChangesList, FileDiff, FileView, NO_FILES, useLineOwners, useRoleChanges, useRoleFiles, WorkspaceOpenMenu } from "./Changes";
import { PlanPanel } from "./Plan";
import { TeamPanel } from "./Team";
import { focusMessageBox } from "../../ui/dropTarget";
import { editable } from "../../ui/focus";

// The buttons at the right end of the task's header open and close the
// terminal and the panel, each on its own; the open one is filled. A task
// with no folder has the terminal only.
export function ColumnButtons({ column, panel, terminal, bare }: { column: Panel; panel: boolean; terminal: boolean; bare: boolean }) {
  return (
    <span class="column-buttons">
      <Button tactile="row" class={`pane-button${terminal ? " open" : ""}`} onClick={() => toggleTerminal(column)}
        tip={terminal ? "Hide terminal ⌃`" : "Show terminal ⌃`"} aria-label={terminal ? "Hide Terminal" : "Show Terminal"}>
        <Glyph kind="terminal" size={16} />
      </Button>
      {bare ? null : (
        <Button tactile="row" class={`pane-button panel-glyph${panel ? " open" : ""}`} onClick={() => togglePane(column)}
          tip={panel ? "Hide panel ⌥⌘0" : "Show panel ⌥⌘0"} aria-label={panel ? "Hide Panel" : "Show Panel"}>
          <Glyph kind="panel" size={16} />
        </Button>
      )}
    </span>
  );
}

// The right column: the panel or the project's browser above, the terminal
// below, or either alone.
export function TaskPanel({ view, file, select, panel, terminal, browser }: {
  view: TaskView; file: PanelFile; select: (file: PanelFile) => void; panel: boolean; terminal: boolean; browser: boolean;
}) {
  const files = useStore(view.store, (s) => s.changes?.files) ?? NO_FILES;
  const root = useStore(view.store, (s) => view.openWorkspacePath(s));
  const branch = useStore(view.store, (s) => s.workspace?.branch ?? "");
  const baseline = useStore(view.store, (s) => s.workspace?.baseline_commit ?? null);
  const baseBranch = useStore(view.store, (s) => s.workspace?.base_branch ?? null);
  const crew = useStore(view.store, (s) => s.taskCrew);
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
  const { groups: changedBy, error: roleError } = useRoleChanges(view, panel && tab === "changes");
  const roleFiles = useRoleFiles(view, changedBy, panel && tab === "changes", select);
  const open = file && "path" in file ? files.find((f) => f.display_path === file.path) : undefined;
  const owners = useLineOwners(view, open);
  let body;
  if (tab === "team") {
    body = <TeamPanel view={view} />;
  } else if (tab === "plan") {
    body = <PlanPanel view={view} />;
  } else if (tab === "role" && role !== null) {
    body = <RoleTab view={view} entry={role} call={call} select={select} />;
  } else if (file && "call" in file) {
    // The call patch is historical; a live workspace preview could show later edits.
    const basis = file.basis;
    const symbol = basis.kind === "call" ? crew?.members.find((m) => m.name === basis.role)?.symbol : undefined;
    body = <FileDiff file={file.call} root={null} back={() => select(null)} review={review}
      by={basis.kind === "call" && symbol ? { name: basis.role, symbol } : null} />;
  } else if (open && file && "path" in file) {
    body = <FileDiff key={`${open.display_path}:${file.line ?? ""}`} file={open} root={root} back={() => select(null)}
      line={file.line ?? undefined} review={review} owners={owners} marks place={`${files.indexOf(open) + 1}/${files.length}`} next={() => {
        const next = nextUnviewed(files, open, marksFor(task));
        select(next ? { path: next.display_path } : null);
      }} />;
  } else if (file && "view" in file && root !== null) {
    body = <FileView key={`${file.view}:${file.line ?? ""}`} root={root} path={file.view} line={file.line ?? null} back={() => select(null)} />;
  } else {
    body = <ChangesList view={view} open={(f) => select({ path: f.display_path })} role={roleFiles} />;
  }
  const content = <Caught key={`${tab}:${tab === "role" ? role : shownPath(file)}`} title="Couldn't show the panel">{body}</Caught>;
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
    <aside class={`panel sheet-screen${browser ? " browsing" : file || terminal || tab === "role" ? " reading" : ""}`} aria-label="Panel" onKeyDown={escape}>
      {browser ? <Caught title="Couldn't show the browser"><BrowserColumn view={view} /></Caught> : null}
      {panel ? (
        <header class="panel-bar">
          <span class="panel-tabs" role="tablist">
            {tabButton("Team", "team")}
            {tabButton("Plan", "plan")}
            {tabButton("Changes", "changes", files.length)}
            {role !== null ? (
              <span class="role-tab">
                {tabButton(call?.role ?? "Role", "role", 0, call ? <RoleTile symbol={call.symbol} size={12} bare /> : null)}
                <IconAction icon="xmark" title={`Close ${call?.role ?? "role"} conversation`} onClick={() => view.closeRole()} />
              </span>
            ) : null}
          </span>
          <span class="spacer" />
          <WorkspaceOpenMenu path={root} branch={branch} />
        </header>
      ) : null}
      {panel ? (
        <div class={`panel-part${terminal ? " above" : ""}`}>
          {tab === "changes" ? <ChangedBy view={view} changedBy={changedBy} total={files.length} /> : null}
          {tab === "changes" && <ChangesStatus view={view} />}
          {roleError}
          {roleFiles.error}
          {/* The tabs stay usable when a tab fails to draw. */}
          {tab === "plan" || tab === "changes"
            ? <ReviewPanel key={tab} view={view}>{content}</ReviewPanel> : content}
        </div>
      ) : null}
      {terminal ? <Caught title="Couldn't show the terminal"><TerminalView view={view} below={panel || browser} /></Caught> : null}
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

// The task's unsent comments, on its diffs and its plan, sent together to the
// Lead as one message. Product decision: the bar says where they are, "2
// comments · 1 on Plan, 1 on NewTask.tsx"; Discard drops them all. While a
// sheet waits for an answer, the answer comes first.
function ReviewPanel({ view, children }: { view: TaskView; children: ComponentChildren }) {
  const expanded = useStore(view.panel, s => !!s.reviewList);
  const all = useStore(reviews, r => r);
  const limit = useStore(view.store, s => s.control?.message_limit_bytes);
  const { entries, comments, plan, editing, message, excess } = useMemo(() => {
    const { comments, plan } = taskReview(view.id, all);
    const entries = [...plan, ...comments];
    const editing = entries.some(c => c.draft != null);
    const message = editing ? "" : reviewMessage(comments, plan);
    const excess = limit == null ? 0 : messageExcess(message, limit);
    return { entries, comments, plan, editing, message, excess };
  }, [all, view.id, limit]);
  // Clearing a field to retype it must not unmount the active editor.
  const [focused, setFocused] = useState<string | null>(null);
  const listed = expanded ? [...all.plan, ...all.comments].filter(c =>
    c.task === view.id && (c.id === focused || written(c))) : entries;
  const ids = entries.map(c => c.id);
  usePushing(view);
  const ready = useStore(view.store, (s) => view.canSendReview(s));
  const waits = useStore(view.store, (s) => view.asksInSheet(s));
  useCanAct(view);
  useEffect(() => { if (expanded && !listed.length) view.panel.set({ reviewList: false }); }, [view, expanded, listed.length]);
  if (listed.length === 0) return <>{children}</>;
  const send = () => view.sendReview(message, () => confirmReview(entries));
  const files = new Map<string, number>();
  for (const comment of comments) files.set(comment.path, (files.get(comment.path) ?? 0) + 1);
  const where = [...(plan.length ? [`${plan.length} on Plan`] : []), ...[...files].map(([path, n]) => `${n} on ${basename(path)}`)];
  return (
    <>
      {expanded ? (
        <div class="panel-scroll review-list">
          {listed.map(comment => (
            <section key={comment.id}>
              <pre>{"item" in comment ? comment.item.text : quotedLines(comment.lines)}</pre>
              <ReviewCard comment={comment} onFocus={() => setFocused(comment.id)} label={"item" in comment ? planItemLabel(comment.item)
                : `${comment.path} · ${lineRange(comment.lines)} · ${describeBasis(comment.basis)}`} />
            </section>
          ))}
        </div>
      ) : children}
      {excess > 0 && (
        <div role="alert" class="review-warning">
          Review is {counted(excess, "byte")} over the limit. Shorten a comment or select fewer lines.
        </div>
      )}
      <div class="review-bar">
        <Button tactile="ghost" class="review-where" aria-expanded={expanded} onClick={() => view.panel.set({ reviewList: !expanded })}
          tip={expanded ? "Back to panel" : "Review all comments"}>
          {expanded ? "Back" : `${counted(ids.length, "comment")} · ${where.join(", ")}`}
        </Button>
        <span class="spacer" />
        <Button tactile="ghost" class="review-discard" disabled={!ids.length} onClick={() => confirm(
          `Discard ${counted(ids.length, "comment")}?`, "This removes the listed comments and drafts from Plan and Changes. You can’t undo this.",
          "Discard", () => removeComments(ids),
        )}>Discard…</Button>
        <Button tactile="solid" class="review-send" disabled={!ids.length || !ready || editing || excess > 0} onClick={send}
          tip={editing ? "Finish editing your comments first" : waits ? "Answer the Lead first" : undefined}>
          <RoleTile symbol="compass" size={12} bare />Send to Lead
        </Button>
      </div>
    </>
  );
}
