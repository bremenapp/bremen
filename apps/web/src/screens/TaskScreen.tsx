// A task: its header, the conversation or a role's, what sits under it, and
// the right column beside it with the panel, the terminal or both. Split view
// shows two, side by side, each with its own.
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "preact/hooks";
import { citedCalls, sameCalls } from "../app/callLinks";
import { callByEntry, sameCall } from "../app/directChat";
import type { AppModel } from "../app/model";
import { showPaneFile, type PanelFile } from "../app/pane";
import { pathMatcher } from "../app/paths";
import { Store, useStore } from "../app/store";
import type { TaskView } from "../app/taskView";
import { rowTitle } from "../app/text";
import { Caught } from "../ui/Caught";
import { Button, Glyph, Icon } from "../ui/common";
import { CallLinksContext, PathLinksContext, type CallLinks, type PathLinks } from "../ui/Markdown";
import { ErrorLine } from "../ui/messageBox";
import { Composer, LeadStopRow, ServerStrip, UsageStrip } from "./Composer";
import { ColumnButtons, TaskPanel } from "./panel/Panel";
import { Result } from "./thread/Result";
import { RoleConversation } from "./thread/RoleConversation";
import { Thread } from "./thread/Thread";
import { PaneContext } from "./paneHooks";
import { WaitSheet } from "./WaitSheet";

// The window's task panes. A pane takes the focus when the user clicks or
// types in it; the sidebar, shortcuts and links act on that pane.
export function TaskPanes({ model }: { model: AppModel }) {
  const panes = useStore(model.store, (s) => s.panes);
  const focus = useStore(model.store, (s) => s.focus);
  const split = panes.length > 1;
  return (
    <div class={`task-panes${split ? " split" : ""}`}>
      {/* Panes keep their place in the page and take their side by order, so
          trading sides never moves a thread and loses its scroll position. */}
      {[...panes].sort((a, b) => a.serial - b.serial).map((pane) => {
        const index = panes.indexOf(pane);
        return (
          <div key={pane.serial} class={`task-pane${split && index === focus ? " focused" : ""}`} data-pane={index}
            style={{ order: index }} onFocusIn={() => model.focusPane(index)} onPointerDown={() => model.focusPane(index)}>
            <Caught screen title="Couldn't show this task">
              <TaskScreen task={pane} close={split ? () => model.closePane(index) : null} />
            </Caught>
          </div>
        );
      })}
    </div>
  );
}

function TaskScreen({ task, close }: { task: TaskView; close: (() => void) | null }) {
  const model = task.app;
  const alone = useStore(model.store, (s) => model.aloneRole(task.id, s));
  const bare = useStore(model.store, (s) => model.isBare(task.id, s));
  const title = useStore(model.store, (s) => {
    const row = model.taskRow(task.id, s);
    return row ? rowTitle(row) : "";
  });
  const open = useStore(task.panel, (s) => s.open);
  const file = useStore(task.panel, (s) => s.file);
  // The role conversation in the center column, by its thread entry. It belongs
  // to this task: the screen remounts per task, and opening the task again
  // goes back to the Lead conversation. It lies over the Lead conversation,
  // which keeps the reader's place underneath.
  const [role, setRoleEntry] = useState<string | null>(null);
  const setRole = useCallback((entry: string | null) => {
    setRoleEntry(entry);
    if (entry === null) task.returnToPlace();
  }, [task]);
  const show = (next: PanelFile) => showPaneFile(task.panel, next);
  const terminal = useStore(task.panel, (s) => s.terminal);
  const panel = open && !bare;
  const shows = panel || terminal;
  const links = usePathLinks(task, bare ? null : show);
  const calls = useCallLinks(task, setRole);
  const screen = useRef<HTMLDivElement>(null);
  useBottomHeight(screen);
  return (
    <PaneContext.Provider value={task}>
      <PathLinksContext.Provider value={links}>
        <CallLinksContext.Provider value={calls}>
          <div class="task-screen" ref={screen}>
            <div class="task-center sheet-screen" data-drop-zone>
              {/* Product decision: a screen's header is 52pt. */}
              <header class="screen-bar">
                <span class="task-title">{title}</span>
                <span class="spacer" />
                {bare ? null : (
                  <Button tactile="ghost" class="screen-bar-action" tip="Open Browser (⇧⌘B)" aria-label="Open Browser"
                    onClick={() => task.openBrowser()}>
                    <Glyph kind="globe" />
                  </Button>
                )}
                {/* Open, the column's header holds these buttons in the same window corner. */}
                {shows ? null : <ColumnButtons column={task.panel} panel={false} terminal={false} bare={bare} />}
                {close ? (
                  <Button tactile="ghost" class="screen-bar-action" tip="Close" aria-label={`Close ${title}`} onClick={close}>
                    <Icon name="xmark" size={11} />
                  </Button>
                ) : null}
              </header>
              <div class="thread-stack">
                <Thread task={task} alone={alone} openRole={setRole} covered={role !== null}
                  result={<Result task={task} openFile={(path) => show(path === null ? null : { path })} />} />
                {role !== null ? (
                  <RoleConversation task={task} entryID={role} openFile={(call, basis) => show({ call, basis })}
                    back={() => setRole(null)} reopen={setRole} />
                ) : null}
              </div>
              <TaskBottom task={task} role={role} openRole={setRole} />
            </div>
            {shows ? (
              <TaskPanel view={task} file={panel ? file : null} select={(next) => task.panel.set({ file: next })}
                panel={panel} terminal={terminal} bare={bare} />
            ) : null}
          </div>
        </CallLinksContext.Provider>
      </PathLinksContext.Provider>
    </PaneContext.Provider>
  );
}

// A panel laid over a narrow pane's conversation stops above the message box,
// which grows with its text, sheets and error lines.
function useBottomHeight(screen: { current: HTMLDivElement | null }) {
  useLayoutEffect(() => {
    const host = screen.current;
    const bottom = host?.querySelector<HTMLElement>(".task-bottom");
    if (!host || !bottom) return;
    const observer = new ResizeObserver(() => host.style.setProperty("--task-bottom-height", `${bottom.offsetHeight}px`));
    observer.observe(bottom);
    return () => observer.disconnect();
  }, []);
}

// Give the waiting sheet room to grow before the thread takes the rest.
// With a role conversation open, the box writes to that role; the Lead's
// question waits in the Lead's conversation, but an approval comes first.
// A Lead reply without choices keeps the composer.
function TaskBottom({ task, role, openRole }: {
  task: TaskView; role: string | null; openRole: (entry: string | null) => void;
}) {
  const model = task.app;
  // Thread updates stream in; redraw only when the open call itself changes.
  const to = useStore(task.store, () => (role === null ? null : callByEntry(task, role)), sameCall);
  const strip = role === null;
  const waits = useStore(task.store, (s) => task.asksInSheet(s) && (to === null || s.control?.pending != null));
  const limitWaiting = useStore(task.store, (s) => s.control?.limit_question?.waiting === true);
  // The task's own failures sit under it; the app's sit under the focused pane.
  const focused = useStore(model.store, (s) => model.focused(s) === task);
  return (
    <div class={`task-bottom${waits ? " waits" : ""}`}>
      <div class="task-bottom-column">
        <ErrorLine model={task} />
        {focused ? <ErrorLine model={model} /> : null}
        {strip && !waits ? <ServerStrip task={task} /> : null}
        <LeadStopRow task={task} />
        {waits && !limitWaiting ? <WaitSheet task={task} /> : (
          <>
            <Composer task={task} to={to} openCall={openRole} back={() => openRole(null)} />
            <UsageStrip task={task} />
          </>
        )}
      </div>
    </div>
  );
}

// A role call the Lead cites opens its conversation in this pane, after the
// items around it load when it is not loaded. The links are set again only
// when the loaded calls change, not on every refresh.
function useCallLinks(task: TaskView, openRole: (entry: string) => void): Store<{ links: CallLinks | null }> {
  const links = useMemo(() => new Store<{ links: CallLinks | null }>({ links: null }), []);
  useEffect(() => {
    let version = -1;
    const open = (attempt: number) => void task.callEntry(attempt).then((entry) => {
      if (entry !== null) openRole(entry);
    });
    const publish = () => {
      if (task.store.state.threadVersion === version) return;
      version = task.store.state.threadVersion;
      const calls = citedCalls(task.thread.items);
      const shown = links.state.links?.calls;
      if (!shown || !sameCalls(shown, calls)) links.set({ links: { calls, open } });
    };
    publish();
    return task.store.subscribe(publish);
  }, [task]);
  return links;
}

// File paths in this task's conversation open in its panel: a changed file as
// its diff, another workspace file as itself. Known files are the work
// folder's files (as @ lists them) and the changed ones, deleted included.
// Links are set again only when that list changes, not on every refresh.
function usePathLinks(task: TaskView, show: ((file: PanelFile) => void) | null): Store<{ links: PathLinks | null }> {
  const links = useMemo(() => new Store<{ links: PathLinks | null }>({ links: null }), []);
  const root = useStore(task.store, (s) => task.openWorkspacePath(s));
  const changed = useStore(task.store, (s) => (s.changes?.files ?? []).map((f) => f.display_path).join("\n"));
  const [files, setFiles] = useState<ReadonlySet<string>>(new Set());
  const open = useRef(show);
  open.current = show;
  const on = show !== null;
  useEffect(() => {
    if (!root || !on) return;
    let current = true;
    void task.app.mentionFiles(root).then((entries) => {
      if (current) setFiles(new Set(entries.filter((e) => !e.folder).map((e) => e.path)));
    });
    return () => { current = false; };
  }, [root, on]);
  useEffect(() => {
    if (!on) return;
    const changes = new Set(changed === "" ? [] : changed.split("\n"));
    links.set({
      links: {
        match: pathMatcher(root, (path) => changes.has(path) || files.has(path)),
        open: ({ path, line }) => open.current?.(changes.has(path) ? { path, line } : { view: path, line }),
      },
    });
  }, [root, changed, files, on]);
  return links;
}
