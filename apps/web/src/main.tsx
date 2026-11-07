// The page's entry point: wire the shell's events to the app model and draw.
import { render } from "preact";
import { AppModel } from "./app/model";
import { native, on } from "./native/host";
import { loadSidebarChoices } from "./screens/Sidebar";
import { find } from "./screens/thread/FindBar";
import { togglePane } from "./app/pane";
import { App } from "./screens/App";
import { showDialog } from "./ui/Modal";
import { watchTips } from "./ui/tips";
import "./ui/theme.css";
import "./ui/common.css";
import "./ui/modal.css";
import "./ui/chooser.css";
import "./ui/markdown.css";
import "./screens/screens.css";
import "./screens/settings.css";
import "./screens/teams.css";
import "./screens/limit.css";
import "./ui/files.css";
import "./screens/panel/panel.css";
import "./screens/thread/role.css";
import "./screens/thread/result.css";

declare const __VALIDATE__: boolean;
// Debug builds report page errors to the shell's log (BREMEN_WEB_LOG=1).
if (__VALIDATE__) {
  window.addEventListener("error", (event) => void native.log(`error ${event.message}`));
  window.addEventListener("unhandledrejection", (event) => void native.log(`rejection ${String(event.reason)}`));
}

const model = new AppModel();
on("core-changed", (scopes) => model.changed(scopes));
on("visibility", ({ visible, active }) => model.visibility(visible, active));
on("find", find);
on("open-task", (id) => model.openNotificationTask(id));
on("command", (name) => {
  switch (name) {
    case "quit": void quit(); break;
    case "newTask": model.startNewTask(); break;
    case "openSettings": model.setScreen("settings"); break;
    case "openBrowser": model.openBrowser(); break;
    case "togglePane": togglePane(); break;
  }
});
on("browser-note", (note) => model.browserNote(note));
// Files dropped on a message box attach to it; dropped elsewhere, to the
// screen's only message box.
on("attach", ({ paths, x, y }) => {
  const boxes = document.querySelectorAll<HTMLElement>("[data-attach]");
  const box = document.elementFromPoint(x, y)?.closest<HTMLElement>("[data-attach]")
    ?? (boxes.length === 1 ? boxes[0] : null);
  if (!box) return;
  for (const path of paths) model.attach(path, box.dataset.attach === "new");
});

// The first close says once that work keeps going without the window.
on("close-requested", async () => {
  const choice = await showDialog({
    title: "Tasks keep running after the window closes",
    message: "Running tasks continue without a window. Click Bremen in the Dock to reopen it, or choose Quit Bremen (⌘Q) to end them.",
    buttons: [{ id: "close", label: "Close Window", kind: "primary", role: "default" }],
  });
  if (choice === "close") void native.hideWindow(true);
});

// Quit asks first while work runs: tasks, task creation or an account connection.
let quitting = false;
async function quit(): Promise<void> {
  if (quitting) return;
  quitting = true;
  try {
    let state;
    try {
      state = await model.checkShutdown();
    } catch {
      return;
    }
    if (state.running_tasks > 0 || state.creating_task || state.connecting) {
      const choice = await showDialog({
        title: state.running_tasks > 0 ? `Stop ${state.running_tasks} running tasks and quit?` : "Stop active work and quit?",
        message: "Quitting stops running tasks, task creation and account connection. Closing the window keeps them running.",
        buttons: [
          { id: "cancel", label: "Cancel", kind: "secondary", role: "cancel" },
          { id: "close", label: "Close Window Only", kind: "secondary" },
          { id: "quit", label: "Stop and Quit", kind: "primary", role: "default" },
        ],
      });
      if (choice !== "quit") {
        model.cancelShutdownCheck();
        if (choice === "close") void native.hideWindow(true);
        return;
      }
    }
    if (await model.shutdown()) {
      void native.exit();
      return;
    }
    model.cancelShutdownCheck();
    await showDialog({
      title: "Couldn't save the full stop state",
      message: `${model.store.state.error ?? ""}\nBremen didn't quit. Fix the cause, then choose Quit Bremen again.`,
      buttons: [{ id: "ok", label: "OK", kind: "primary", role: "default" }],
    });
  } finally {
    quitting = false;
  }
}

watchTips();
void loadSidebarChoices();
const root = document.getElementById("app");
if (root) render(<App model={model} />, root);
// Tell the shell after the first frame, so the window shows drawn content.
requestAnimationFrame(() => void native.ready());
void model.open();
