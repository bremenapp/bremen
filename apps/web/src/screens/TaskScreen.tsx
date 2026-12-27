// A task: its header, the Lead conversation, what sits under it, and the right
// column beside it with the panel (where a role's conversation opens as a tab),
// the terminal or both. Split view shows two, side by side, each with its own.
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "preact/hooks";
import { callByAttempt, callByEntry } from "../app/directChat";
import { reviews, hasReview } from "../app/review";
import { showMenu, type MenuAction } from "../ui/menu";
import { citedCalls, sameCalls } from "../app/callLinks";
import type { AppModel } from "../app/model";
import { showPaneChanges, showPaneFile, type PanelFile } from "../app/pane";
import { pathMatcher } from "../app/paths";
import { activeSheet } from "../app/sheet";
import { Store, useStore, useStoreKeys } from "../app/store";
import type { TaskView } from "../app/taskView";
import { rowTitle } from "../app/text";
import { Caught } from "../ui/Caught";
import { dismiss, modal, present } from "../ui/Modal";
import { Button, CopyButton, Glyph, Icon } from "../ui/common";
import { CallLinksContext, PathLinksContext, type CallLinks, type PathLinks } from "../ui/Markdown";
import { AttachmentChips, ErrorLine } from "../ui/messageBox";
import { MergeCard, useMergeAsks } from "./MergeCard";
import { PushCard } from "./PushCard";
import { Composer, LeadStopRow, OutgoingRetry, ServerStrip, UsageStrip } from "./Composer";
import { ColumnButtons, TaskPanel } from "./panel/Panel";
import { Result } from "./thread/Result";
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

function OutgoingDialog({ task, id, recipient }: { task: TaskView; id: string; recipient: string }) {
  const item = useStore(task.store, s => s.outgoing.find(r => r.id === id));
  useEffect(() => { if (!item) dismiss(); }, [item]);
  if (!item) return null;
  const text = item.input?.text ?? item.text;
  return (
    <div class="dialog" role="dialog" aria-label={recipient}>
      <div class="dialog-title">{recipient}</div>
      <AttachmentChips items={item.input?.attachments ?? []} />
      <div class="queue-edit"><textarea readOnly value={text} aria-label="Message" /></div>
      {item.failure ? <OutgoingRetry task={task} item={item} done={dismiss} /> : <div role="status">Sending…</div>}
      <div class="dialog-buttons">
        {text && <CopyButton text={() => text} tip="Copy message">Copy</CopyButton>}
        <Button onClick={dismiss}>Close</Button>
      </div>
    </div>
  );
}

export function DraftButton({ task }: { task: TaskView }) {
  useStoreKeys(task.store, ["draft", "attachments", "roleDraftEntries", "queueEdit", "rewindDraft", "outgoing"]);
  useStore(reviews, () => hasReview(task.id));
  const { lead, queue, roles, review, rewind, outgoing } = task.app.drafts.destinations(task.id);
  const screen = useRef<HTMLSpanElement>(null);
  const actions: MenuAction[] = [];
  const focus = (selector: string, title: string, text: string) => {
    const center = screen.current?.closest(".task-center");
    const field = center?.querySelector<HTMLElement>(selector);
    if (field) field.focus();
    // A question or merge card can temporarily replace the composer.
    else readDraft(title, text);
  };
  const readDraft = (title: string, text: string) => {
    present(
      <div class="dialog" role="dialog" aria-label={title}>
        <div class="dialog-title">{title}</div>
        <div class="queue-edit"><textarea readOnly value={text} aria-label={title} /></div>
        <div class="dialog-buttons">
          <CopyButton text={() => text} tip="Copy draft">Copy</CopyButton>
          <Button onClick={dismiss}>Close</Button>
        </div>
      </div>
    );
  };
  if (lead) actions.push({ title: "Message", run: () => focus("[data-attach] textarea", "Message",
    [task.store.state.draft, ...task.store.state.attachments.map(a => a.name)].filter(Boolean).join("\n")) });
  if (queue) actions.push({ title: "Queued edit", run: () => focus(".task-bottom .queue-edit textarea", "Queued edit", task.store.state.queueEdit?.text ?? "") });
  for (const entry of roles) {
    const role = callByEntry(task, entry)?.role ?? "Role";
    const preview = task.app.drafts.role(task.id, entry).trim().replace(/\s+/g, " ").slice(0, 60);
    actions.push({ title: `${role} · ${preview}`, run: () => {
      if (task.panel.state.role === entry) {
        const field = screen.current?.closest(".task-screen")?.querySelector<HTMLTextAreaElement>(".panel-role-bottom .editor textarea");
        if (field) return field.focus();
      }
      task.openRoleDraft(entry, () => {
        const text = task.app.drafts.role(task.id, entry);
        if (text && screen.current && !modal.state.card && task.app.focused() === task) readDraft(`${role} draft`, text);
      });
    } });
  }
  if (review) actions.push({ title: "Review comments", run: () =>
    task.panel.set({ open: true, browser: false, file: null, tab: "changes", reviewList: true }) });
  if (rewind) actions.push({ title: "Rewind reason", run: () => focus(".restore-card textarea", "Rewind reason", task.store.state.rewindDraft?.text ?? "") });
  for (const item of outgoing) {
    const recipient = item.to === null ? "Lead" : callByAttempt(task, item.to)?.role ?? `Role call ${item.to}`;
    const preview = (item.input?.text || item.input?.attachments[0]?.name || item.text).trim().replace(/\s+/g, " ").slice(0, 60);
    const status = !item.failure ? "Sending" : item.failure.uncertain ? "Delivery unconfirmed" : "Send failed";
    actions.push({ title: `${status} · ${recipient} · ${preview}`, run: () =>
      present(<OutgoingDialog task={task} id={item.id} recipient={recipient} />) });
  }
  if (!actions.length) return null;
  const label = actions.length === 1 ? `Open draft · ${actions[0]!.title}` : `Unsent drafts (${actions.length})`;
  return (
    <Button tactile="ghost" class="screen-bar-action" aria-label={label} tip={label} onClick={(event: MouseEvent) => {
      if (actions.length === 1) actions[0]!.run();
      else showMenu(event, actions);
    }}>
      <span ref={screen}><Icon name="pencil" size={13} /></span>
    </Button>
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
  const show = (next: PanelFile) => showPaneFile(task.panel, next);
  const terminal = useStore(task.panel, (s) => s.terminal);
  const browser = useStore(task.panel, (s) => s.browser) && !bare;
  const panel = open && !bare && !browser;
  const shows = panel || terminal || browser;
  const links = usePathLinks(task, bare ? null : show);
  const calls = useCallLinks(task);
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
                <DraftButton task={task} />
                {bare ? null : (
                  <Button tactile="row" class={`pane-button${browser ? " open" : ""}`}
                    tip={browser ? "Hide browser ⇧⌘B" : "Show browser ⇧⌘B"} aria-label={browser ? "Hide Browser" : "Show Browser"}
                    onClick={() => (browser ? task.panel.set({ browser: false }) : task.openBrowser())}>
                    <Glyph kind="globe" size={16} />
                  </Button>
                )}
                <ColumnButtons column={task.panel} panel={panel} terminal={terminal} bare={bare} />
                {close ? (
                  <Button tactile="ghost" class="screen-bar-action" tip="Close" aria-label={`Close ${title}`} onClick={close}>
                    <Icon name="xmark" size={11} />
                  </Button>
                ) : null}
              </header>
              <div class="thread-stack">
                <Thread task={task} alone={alone} openRole={(entry) => task.openRole(entry)}
                  result={<Result task={task} openFile={(path) => showPaneChanges(task.panel, path)} />} />
              </div>
              <TaskBottom task={task} />
            </div>
            {shows ? (
              <TaskPanel view={task} file={panel ? file : null} select={(next) => task.panel.set({ file: next })}
                panel={panel} terminal={terminal} browser={browser} />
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
// The box under the Lead conversation writes to the Lead; a role's box is in
// its tab. A Lead reply without choices keeps the composer.
function TaskBottom({ task }: { task: TaskView }) {
  const model = task.app;
  const skippedFilters = useStore(task.store, s => s.workspace?.skipped_filters);
  const waits = useStore(task.store, (s) => task.asksInSheet(s));
  const limitWaiting = useStore(task.store, (s) => {
    const sheet = activeSheet(s.control);
    return sheet?.kind === "limit" && sheet.limit.waiting;
  });
  // The task's own failures sit under it; the app's sit under the focused pane.
  const focused = useStore(model.store, (s) => model.focused(s) === task);
  const merging = useMergeAsks(task);
  return (
    <div class={`task-bottom${waits ? " waits" : ""}`}>
      <div class="task-bottom-column">
        {skippedFilters && <div class="notice-line" role="status">Bremen skipped Git filters during checkout. Some files may contain LFS pointers or encrypted data.</div>}
        <ErrorLine model={task} />
        {focused ? <ErrorLine model={model} /> : null}
        {waits ? null : <ServerStrip task={task} />}
        <LeadStopRow task={task} />
        {waits && !limitWaiting ? <WaitSheet task={task} /> : merging ? <MergeCard task={task} /> : (
          <>
            <PushCard task={task} />
            <Composer task={task} openCall={(entry) => task.openRole(entry)} back={() => task.closeRole()} />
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
function useCallLinks(task: TaskView): Store<{ links: CallLinks | null }> {
  const links = useMemo(() => new Store<{ links: CallLinks | null }>({ links: null }), []);
  useEffect(() => {
    let version = -1;
    const open = (attempt: number) => task.openCall(attempt);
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
  const visible = useStore(task.app.store, (s) => s.visible);
  const root = useStore(task.store, (s) => task.openWorkspacePath(s));
  const changed = useStore(task.store, (s) => s.changes?.files);
  const open = useRef(show);
  open.current = show;
  const on = show !== null && visible;
  const files = useLinkedFiles(task, on ? root : null);
  useEffect(() => {
    if (!on) {
      links.set({ links: null });
      return;
    }
    const changes = new Set(changed?.map((file) => file.display_path));
    links.set({
      links: {
        match: pathMatcher(root, (path) => changes.has(path) || files.has(path)),
        open: ({ path, line }) => open.current?.(changes.has(path) ? { path, line } : { view: path, line }),
      },
    });
  }, [root, changed, files, on]);
  return links;
}

// Release the old folder's index when the pane hides or changes checkout.
function useLinkedFiles(task: TaskView, root: string | null): ReadonlySet<string> {
  const [files, setFiles] = useState<ReadonlySet<string>>(new Set());
  useEffect(() => {
    setFiles(new Set());
    if (!root) return;
    let current = true;
    void task.app.mentionFiles(root).then(({ entries }) => {
      if (current) setFiles(new Set(entries.filter((e) => !e.folder).map((e) => e.path)));
    }, () => {});
    return () => { current = false; };
  }, [task, root]);
  return files;
}
