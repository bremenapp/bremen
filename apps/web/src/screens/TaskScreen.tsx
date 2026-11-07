// A task: its header, the conversation, and what sits under it.
import type { AppModel } from "../app/model";
import { useStore } from "../app/store";
import { rowTitle } from "../app/text";
import { Button, Glyph } from "../ui/common";
import { ErrorLine } from "../ui/messageBox";
import { Composer, LeadStopRow, ServerStrip, UsageStrip } from "./Composer";
import { Thread } from "./thread/Thread";
import { WaitSheet } from "./WaitSheet";

export function TaskScreen({ model, id }: { model: AppModel; id: number }) {
  const chat = useStore(model.store, (s) => model.isChat(id, s));
  const title = useStore(model.store, (s) => {
    const row = model.taskRows(s).find((r) => r.id === id);
    return row ? rowTitle(row) : "";
  });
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
        </header>
        <Thread model={model} chat={chat} openRole={() => {}} />
        <TaskBottom model={model} />
      </div>
    </div>
  );
}

// Give the waiting sheet room to grow before the thread takes the rest.
function TaskBottom({ model }: { model: AppModel }) {
  const waits = useStore(model.store, (s) => model.waitsForUser(s));
  const limitWaiting = useStore(model.store, (s) => s.control?.limit_question?.waiting === true);
  return (
    <div class={`task-bottom${waits ? " waits" : ""}`}>
      <div class="task-bottom-column">
        <ErrorLine model={model} />
        {waits ? null : <ServerStrip model={model} />}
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
