// A task: its header, the conversation or a role's, what sits under it, and
// the panel beside it.
import { useState } from "preact/hooks";
import type { AppModel } from "../app/model";
import { pane } from "../app/pane";
import { useStore } from "../app/store";
import { rowTitle } from "../app/text";
import { Button, Glyph } from "../ui/common";
import { ErrorLine } from "../ui/messageBox";
import { Composer, LeadStopRow, ServerStrip, UsageStrip } from "./Composer";
import { useDetailCard } from "./DetailCard";
import { PaneButton, TaskPanel, type PanelFile } from "./panel/Panel";
import { Result } from "./thread/Result";
import { RoleConversation } from "./thread/RoleConversation";
import { Thread } from "./thread/Thread";
import { WaitSheet } from "./WaitSheet";

export function TaskScreen({ model, id }: { model: AppModel; id: number }) {
  const chat = useStore(model.store, (s) => model.isChat(id, s));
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
  const shows = open && !chat;
  // A file closes with the panel, however it closes.
  if (!shows && file !== null) setFile(null);
  const show = (next: PanelFile) => {
    setFile(next);
    pane.set({ open: true });
  };
  return (
    <div class="task-screen">
      <div class="task-center sheet-screen">
        {/* Product decision: a screen's header is 52pt; the title stops short of the island. */}
        <header class="screen-bar" data-tauri-drag-region="deep">
          <span class="task-title">{title}</span>
          <span class="spacer" />
          {chat ? null : (
            <Button tactile="ghost" class="screen-bar-action" tip="Open Browser (⇧⌘B)" aria-label="Open Browser"
              onClick={() => model.openBrowser()}>
              <Glyph kind="globe" />
            </Button>
          )}
          {/* Open, the panel's header holds this button in the same window corner. */}
          {!chat && !open ? <PaneButton open={false} /> : null}
        </header>
        {role !== null ? (
          <RoleConversation model={model} entryID={role} openFile={(call) => show({ call })} back={() => setRole(null)} />
        ) : (
          <Thread model={model} chat={chat} openRole={setRole}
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
