// The window: the sidebar on the paper, the screen beside it as a sheet, the
// island over both, and the one modal and chooser layers.
import type { AppModel } from "../app/model";
import { useStore } from "../app/store";
import { Island } from "../screens/Island";
import { NewTaskScreen } from "../screens/NewTask";
import { Sidebar } from "../screens/Sidebar";
import { TaskScreen } from "../screens/TaskScreen";
import { ChooserHost } from "./Chooser";
import { ModalHost } from "./Modal";

export function App({ model }: { model: AppModel }) {
  const screen = useStore(model.store, (s) => s.screen);
  const selected = useStore(model.store, (s) => s.selected);
  const failure = useStore(model.store, (s) => s.startupFailure);
  const taskShown = screen === "work" && selected !== null;
  let content;
  if (failure) {
    content = (
      <div class="sheet-screen startup-failure">
        <h1>Couldn't open app data</h1>
        <p class="selectable">{failure}</p>
        <button type="button" class="card-button primary" onClick={() => void model.open()}>Try again</button>
      </div>
    );
  } else if (screen === "settings" || screen === "teams") {
    // Settings and Teams arrive with the remaining screens.
    content = <div class="sheet-screen"><header class="screen-bar" data-tauri-drag-region /></div>;
  } else if (screen === "newTask" || selected === null) {
    content = <NewTaskScreen model={model} connect={() => model.setScreen("settings")} />;
  } else {
    content = <TaskScreen key={selected} model={model} id={selected} />;
  }
  return (
    <div class="window">
      <Sidebar model={model} />
      <main class="screens">{content}</main>
      <Island model={model} quiet={taskShown} />
      <ChooserHost />
      <ModalHost />
    </div>
  );
}
