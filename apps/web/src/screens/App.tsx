// The window: the sidebar on the paper, the screen beside it as a sheet, and
// the one modal and chooser layers.
import { useRef, useState } from "preact/hooks";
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
import { useLayerFocus } from "../ui/focus";

export function App({ model }: { model: AppModel }) {
  const screen = useStore(model.store, (s) => s.screen);
  const selected = useStore(model.store, (s) => s.selected);
  const failure = useStore(model.store, (s) => s.startupFailure);
  const floating = useStore(model.store, (s) => model.newTaskFloats(s));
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
      {floating ? <FloatingNewTask model={model} /> : null}
      <ChooserHost />
      <ModalHost />
    </div>
  );
}

// Product decision: ⌘N over a task floats the composer 46pt from the window's
// top, centred and 640pt wide, where ⌘K's chooser opens, over a faint scrim;
// a click on the scrim or Escape closes it, and the keyboard goes back where it was.
function FloatingNewTask({ model }: { model: AppModel }) {
  const layer = useRef<HTMLDivElement>(null);
  // Read while drawing, before the composer takes the keyboard.
  const [opener] = useState(() => document.activeElement instanceof HTMLElement ? document.activeElement : null);
  useLayerFocus(layer, true, () => opener);
  return (
    <div class="float-layer" ref={layer} role="dialog" aria-label="New task" onKeyDown={(event) => {
      // An Escape that closed the @ list or a chooser stays there.
      if (event.key !== "Escape" || event.defaultPrevented) return;
      event.preventDefault();
      model.closeNewTask();
    }}>
      <div class="modal-backdrop float-backdrop" onMouseDown={() => model.closeNewTask()} />
      <Caught title="Couldn't show this screen">
        <NewTaskScreen model={model} connect={() => model.setScreen("settings")} floating />
      </Caught>
    </div>
  );
}
