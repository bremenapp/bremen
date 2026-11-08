// The window: the sidebar on the paper, the screen beside it as a sheet, the
// island over both, and the one modal and chooser layers.
import type { AppModel } from "../app/model";
import { useStore } from "../app/store";
import { Island } from "./Island";
import { NewTaskScreen } from "./NewTask";
import { SettingsScreen } from "./Settings";
import { Sidebar } from "./Sidebar";
import { TaskPanes } from "./TaskScreen";
import { useDetailCard } from "./DetailCard";
import { TeamsScreen } from "./Teams";
import { ChooserHost } from "../ui/Chooser";
import { ModalHost } from "../ui/Modal";

export function App({ model }: { model: AppModel }) {
  const screen = useStore(model.store, (s) => s.screen);
  const selected = useStore(model.store, (s) => s.selected);
  const failure = useStore(model.store, (s) => s.startupFailure);
  const taskShown = screen === "work" && selected !== null;
  useDetailCard(model);
  let content;
  if (failure) {
    content = (
      <div class="sheet-screen startup-failure">
        <h1>Couldn't open app data</h1>
        <p class="selectable">{failure}</p>
        <button type="button" class="card-button primary" onClick={() => void model.open()}>Try again</button>
      </div>
    );
  } else if (screen === "settings") {
    content = <SettingsScreen model={model} />;
  } else if (screen === "teams") {
    content = <TeamsScreen model={model} />;
  } else if (screen === "newTask" || selected === null) {
    content = <NewTaskScreen model={model} connect={() => model.setScreen("settings")} />;
  } else {
    content = <TaskPanes model={model} />;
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
