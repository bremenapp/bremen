// A task: its header, the conversation or a role's, what sits under it, and
// the right column beside it with the panel, the terminal or both.
import { useEffect, useRef, useState } from "preact/hooks";
import type { AppModel } from "../app/model";
import { pane, showPaneFile, type PanelFile } from "../app/pane";
import { pathMatcher } from "../app/paths";
import { useStore } from "../app/store";
import { rowTitle } from "../app/text";
import { Button, Glyph } from "../ui/common";
import { pathLinks } from "../ui/Markdown";
import { ErrorLine } from "../ui/messageBox";
import { Composer, LeadStopRow, ServerStrip, UsageStrip } from "./Composer";
import { useDetailCard } from "./DetailCard";
import { ColumnButtons, TaskPanel } from "./panel/Panel";
import { Result } from "./thread/Result";
import { RoleConversation } from "./thread/RoleConversation";
import { Thread } from "./thread/Thread";
import { WaitSheet } from "./WaitSheet";

export function TaskScreen({ model, id }: { model: AppModel; id: number }) {
  const alone = useStore(model.store, (s) => model.aloneRole(id, s));
  const bare = useStore(model.store, (s) => model.isBare(id, s));
  const title = useStore(model.store, (s) => {
    const row = model.taskRow(id, s);
    return row ? rowTitle(row) : "";
  });
  const open = useStore(pane, (s) => s.open);
  const file = useStore(pane, (s) => s.file);
  const terminal = useStore(pane, (s) => s.terminal);
  useDetailCard(model);
  // The role conversation in the center column, by its thread entry. It belongs
  // to this task: the screen remounts per task.
  const [role, setRole] = useState<string | null>(null);
  // Opening this task again, from the sidebar or a notification, goes back to
  // the Lead conversation and closes the panel's file.
  const revision = useStore(model.store, (s) => s.selectionRevision);
  useEffect(() => {
    setRole(null);
    pane.set({ file: null });
  }, [revision]);
  const panel = open && !bare;
  const shows = panel || terminal;
  usePathLinks(model, bare ? null : showPaneFile);
  return (
    <div class="task-screen">
      <div class="task-center sheet-screen" data-drop-zone>
        {/* Product decision: a screen's header is 52pt; the title stops short of the island. */}
        <header class="screen-bar">
          <span class="task-title">{title}</span>
          <span class="spacer" />
          {bare ? null : (
            <Button tactile="ghost" class="screen-bar-action" tip="Open Browser (⇧⌘B)" aria-label="Open Browser"
              onClick={() => model.openBrowser()}>
              <Glyph kind="globe" />
            </Button>
          )}
          {/* Open, the column's header holds these buttons in the same window corner. */}
          {shows ? null : <ColumnButtons panel={false} terminal={false} bare={bare} />}
        </header>
        {role !== null ? (
          <RoleConversation model={model} entryID={role} openFile={(call, basis) => showPaneFile({ call, basis })} back={() => setRole(null)} />
        ) : (
          <Thread model={model} alone={alone} openRole={setRole}
            result={<Result model={model} openFile={(path) => showPaneFile(path === null ? null : { path })} />} />
        )}
        <TaskBottom model={model} strip={role === null} />
      </div>
      {shows ? (
        <TaskPanel model={model} file={panel ? file : null} select={(next) => pane.set({ file: next })}
          panel={panel} terminal={terminal} bare={bare} />
      ) : null}
    </div>
  );
}

// Give the waiting sheet room to grow before the thread takes the rest.
function TaskBottom({ model, strip }: { model: AppModel; strip: boolean }) {
  const waits = useStore(model.store, (s) => model.waitsForUser(s));
  const limitWaiting = useStore(model.store, (s) => s.control?.limit_question?.waiting === true);
  return (
    <div class={`task-bottom${waits ? " waits" : ""}`}>
      <div class="task-bottom-column">
        <ErrorLine model={model} />
        {strip && !waits ? <ServerStrip model={model} /> : null}
        <LeadStopRow model={model} />
        {waits && !limitWaiting ? <WaitSheet model={model} /> : (
          <>
            <Composer model={model} />
            <UsageStrip model={model} />
          </>
        )}
      </div>
    </div>
  );
}

// File paths in this task's conversation open in the panel: a changed file as
// its diff, another workspace file as itself. Known files are the work
// folder's files (as @ lists them) and the changed ones, deleted included.
// Links are set again only when that list changes, not on every refresh.
function usePathLinks(model: AppModel, show: ((file: PanelFile) => void) | null): void {
  const root = useStore(model.store, (s) => model.openWorkspacePath(s));
  const changed = useStore(model.store, (s) => (s.changes?.files ?? []).map((f) => f.display_path).join("\n"));
  const [files, setFiles] = useState<ReadonlySet<string>>(new Set());
  const open = useRef(show);
  open.current = show;
  const on = show !== null;
  useEffect(() => {
    if (!root || !on) return;
    let current = true;
    void model.mentionFiles(root).then((entries) => {
      if (current) setFiles(new Set(entries.filter((e) => !e.folder).map((e) => e.path)));
    });
    return () => { current = false; };
  }, [root, on]);
  useEffect(() => {
    if (!on) return;
    const changes = new Set(changed === "" ? [] : changed.split("\n"));
    pathLinks.set({
      links: {
        match: pathMatcher(root, (path) => changes.has(path) || files.has(path)),
        open: ({ path, line }) => open.current?.(changes.has(path) ? { path, line } : { view: path, line }),
      },
    });
  }, [root, changed, files, on]);
  useEffect(() => () => pathLinks.set({ links: null }), []);
}
