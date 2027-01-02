// The window: the sidebar and the screen beside it on one sheet, and
// the one modal and chooser layers.
import { useEffect, useRef, useState } from "preact/hooks";
import type { AppModel } from "../app/model";
import { useStore } from "../app/store";
import { FirstFolderScreen } from "./FirstFolder";
import { NewTaskScreen } from "./NewTask";
import { SettingsScreen } from "./Settings";
import { Sidebar, SidebarToggle } from "./Sidebar";
import { TaskPanes } from "./TaskScreen";
import { useDetailCard } from "./DetailCard";
import { TeamsScreen } from "./Teams";
import { ChooserHost } from "../ui/Chooser";
import { ModalHost } from "../ui/Modal";
import { Caught } from "../ui/Caught";
import { StartupFailureScreen } from "./StartupFailure";
import { composingKey } from "../ui/sendsOnReturn";
import { useLayerFocus } from "../ui/focus";

export function App({ model }: { model: AppModel }) {
  const screen = useStore(model.store, (s) => s.screen);
  const hasTask = useStore(model.store, (s) => model.focused(s) !== null);
  const firstFolder = useStore(model.store, (s) => s.firstRun === "folder");
  const failure = useStore(model.store, (s) => s.startupFailure);
  const floating = useStore(model.store, (s) => model.newTaskFloats(s));
  const visible = useStore(model.store, (s) => s.visible);
  const sidebarHidden = useStore(model.store, (s) => s.sidebarHidden);
  // WebKit marks the page hidden when the window is minimized or fully covered,
  // which the app's own visible (a shown window) still counts as shown.
  const [pageHidden, setPageHidden] = useState(document.hidden);
  useEffect(() => {
    const changed = () => setPageHidden(document.hidden);
    document.addEventListener("visibilitychange", changed);
    return () => document.removeEventListener("visibilitychange", changed);
  }, []);
  useDetailCard(model);
  // The screen shown; another one draws again after a failure.
  let place: string = screen;
  let content;
  if (failure) {
    content = <StartupFailureScreen model={model} failure={failure} />;
  } else if (screen === "settings") {
    content = <SettingsScreen model={model} />;
  } else if (screen === "teams") {
    content = <TeamsScreen model={model} />;
  } else if (screen === "newTask" || !hasTask) {
    place = "newTask";
    // E87: the first run asks for the folder before New task opens in it.
    content = firstFolder ? <FirstFolderScreen model={model} /> : <NewTaskScreen model={model} />;
  } else {
    content = <TaskPanes model={model} />;
  }
  return (
    <div class={`window${visible && !pageHidden ? "" : " asleep"}${sidebarHidden ? " sidebar-hidden" : ""}`}>
      {sidebarHidden
        ? <div class="title-lights"><SidebarToggle model={model} /></div>
        : <Caught title="Couldn't show the sidebar"><Sidebar model={model} obscured={pageHidden || floating} /></Caught>}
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
      if (event.key !== "Escape" || event.defaultPrevented || composingKey(event)) return;
      event.preventDefault();
      model.closeNewTask();
    }}>
      <div class="modal-backdrop float-backdrop" onMouseDown={() => model.closeNewTask()} />
      <Caught title="Couldn't show this screen">
        <NewTaskScreen model={model} floating />
      </Caught>
    </div>
  );
}
