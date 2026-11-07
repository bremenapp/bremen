// The window's root. Stage 1 of the web migration draws the frame and the task
// list from Home to prove the bridge; the task screens arrive in later stages.
import type { AppModel } from "../app/model";
import { useStore } from "../app/store";
import { taskTitle } from "../app/text";
import { ImeProbe } from "./ImeProbe";
import { ModalHost } from "./Modal";

declare const __VALIDATE__: boolean;

export function App({ model }: { model: AppModel }) {
  const home = useStore(model.store, (s) => s.home);
  const failure = useStore(model.store, (s) => s.startupFailure);
  const rows = home ? [...home.tasks, ...home.chats] : [];
  return (
    <div class="window">
      <nav class="sidebar">
        <div class="titlebar-space" data-tauri-drag-region />
        {rows.map((row) => (
          <div key={row.id} class="sidebar-row">{row.title ?? taskTitle(row.request)}</div>
        ))}
      </nav>
      <main class="sheet">
        {failure ? <div class="startup-failure">{failure}</div> : null}
        {__VALIDATE__ ? <ImeProbe /> : null}
      </main>
      <ModalHost />
    </div>
  );
}
