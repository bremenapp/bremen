// A task: its header, the conversation or a role's, what sits under it, and
// the panel beside it.
import { useEffect, useRef, useState } from "preact/hooks";
import type { AppModel } from "../app/model";
import { pane } from "../app/pane";
import { pathMatcher } from "../app/paths";
import { useStore } from "../app/store";
import { rowTitle } from "../app/text";
import { Button, Glyph } from "../ui/common";
import { pathLinks } from "../ui/Markdown";
import { ErrorLine } from "../ui/messageBox";
import { Composer, LeadStopRow, ServerStrip, UsageStrip } from "./Composer";
import { useDetailCard } from "./DetailCard";
import { PaneButton, TaskPanel, type PanelFile } from "./panel/Panel";
import { Result } from "./thread/Result";
import { RoleConversation } from "./thread/RoleConversation";
import { Thread } from "./thread/Thread";
import { WaitSheet } from "./WaitSheet";

export function TaskScreen({ model, id }: { model: AppModel; id: number }) {
  const alone = useStore(model.store, (s) => model.aloneRole(id, s));
  // One role with no folder has no Changes or Browser, as a plain conversation.
  const bare = useStore(model.store, (s) => model.isAlone(id, s) && model.taskRows(s).some((r) => r.id === id && r.no_folder));
  const title = useStore(model.store, (s) => {
    const row = model.taskRows(s).find((r) => r.id === id);
    return row ? rowTitle(row) : "";
  });
  const open = useStore(pane, (s) => s.open);
  useDetailCard(model);
  // The role conversation in the center column, by its thread entry, and the
  // file the panel shows. Both belong to this task: the screen remounts per task.
  const [role, setRole] = useState<string | null>(null);
  const [file, setFile] = useState<PanelFile>(null);
  // Opening this task again, from the sidebar or a notification, goes back to
  // the Lead conversation and closes the panel's file.
  const revision = useStore(model.store, (s) => s.selectionRevision);
  useEffect(() => {
    setRole(null);
    setFile(null);
  }, [revision]);
  const shows = open && !bare;
  // A file closes with the panel, however it closes.
  if (!shows && file !== null) setFile(null);
  const show = (next: PanelFile) => {
    setFile(next);
    pane.set({ open: true });
  };
  usePathLinks(model, bare ? null : show);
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
          {/* Open, the panel's header holds this button in the same window corner. */}
          {!bare && !open ? <PaneButton open={false} /> : null}
        </header>
        {role !== null ? (
          <RoleConversation model={model} entryID={role} openFile={(call, basis) => show({ call, basis })} back={() => setRole(null)} />
        ) : (
          <Thread model={model} alone={alone} openRole={setRole}
            result={<Result model={model} openFile={(path) => show(path === null ? null : { path })} />} />
        )}
        <TaskBottom model={model} strip={role === null} />
      </div>
      {shows ? <TaskPanel model={model} file={file} select={setFile} /> : null}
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
