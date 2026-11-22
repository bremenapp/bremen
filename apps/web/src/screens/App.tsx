// The window: the sidebar on the paper, the screen beside it as a sheet, and
// the one modal and chooser layers.
import type { AppModel } from "../app/model";
import { useStore } from "../app/store";
import { NewTaskScreen } from "./NewTask";
import { SettingsScreen } from "./Settings";
import { Sidebar } from "./Sidebar";
import { TaskPanes } from "./TaskScreen";
import { useDetailCard } from "./DetailCard";
import { TeamsScreen } from "./Teams";
import { ChooserHost } from "../ui/Chooser";
import { ModalHost } from "../ui/Modal";
import { Caught, Failure } from "../ui/Caught";

export function App({ model }: { model: AppModel }) {
  const screen = useStore(model.store, (s) => s.screen);
  const selected = useStore(model.store, (s) => s.selected);
  const failure = useStore(model.store, (s) => s.startupFailure);
  useDetailCard(model);
  // The screen shown; another one draws again after a failure.
  let place: string = screen;
  let content;
  if (failure) {
    content = <Failure screen title="Couldn't open app data" text={failure} retry={() => void model.open()} />;
  } else if (screen === "settings") {
    content = <SettingsScreen model={model} />;
  } else if (screen === "teams") {
    content = <TeamsScreen model={model} />;
  } else if (screen === "newTask" || selected === null) {
    place = "newTask";
    content = <NewTaskScreen model={model} connect={() => model.setScreen("settings")} />;
  } else {
    content = <TaskPanes model={model} />;
  }
  return (
    <div class="window">
      <Caught title="Couldn't show the sidebar"><Sidebar model={model} /></Caught>
      <main class="screens">
        <Caught key={place} screen title="Couldn't show this screen">{content}</Caught>
      </main>
      <ChooserHost />
      <ModalHost />
    </div>
  );
}
