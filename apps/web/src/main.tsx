// The page's entry point: wire the shell's events to the app model and draw.
import { render } from "preact";
import { runCommand, setCommandHandler } from "./app/commands";
import { counted } from "./app/format";
import { AppModel } from "./app/model";
import { native, on } from "./native/host";
import { goToTask, loadSidebarChoices, pruneSeenActivity, nextTaskNeedingYou, openShownTask, stepTask } from "./screens/Sidebar";
import { find } from "./screens/thread/FindBar";
import { prefetchXterm } from "./screens/panel/Terminal";
import { showPaneTab, stepPaneFile, togglePane, toggleTerminal } from "./app/pane";
import { App } from "./screens/App";
import { showDialog } from "./ui/Modal";
import { dropTarget, focusMessageBox, markDropTarget } from "./ui/dropTarget";
import { announce, watchAnnouncements } from "./ui/announce";
import { watchTips } from "./ui/tips";
import { watchTitleBar } from "./ui/titleBar";
import "./ui/theme.css";
import "./ui/common.css";
import "./ui/modal.css";
import "./ui/chooser.css";
import "./ui/roleSettings.css";
import "./ui/who.css";
import "./ui/markdown.css";
import "./screens/screens.css";
import "./screens/settings.css";
import "./screens/teams.css";
import "./screens/limit.css";
import "./ui/files.css";
import { browserEvent } from "./app/browser";
import "./screens/panel/panel.css";
import "./screens/thread/role.css";
import "./screens/thread/result.css";

declare const __VALIDATE__: boolean;
// Debug builds report page errors to the shell's log (BREMEN_WEB_LOG=1).
if (__VALIDATE__) {
  window.addEventListener("error", (event) => void native.log(`error ${event.message}`));
  window.addEventListener("unhandledrejection", (event) => void native.log(`rejection ${String(event.reason)}`));
}

const model = new AppModel(announce);
// Open starts the folder probe. Subscribe first so even its earliest reply reaches Home.
const watchingCore = on("core-changed", (change) => model.changed(change));
on("visibility", ({ visible, active }) => model.visibility(visible, active));
on("find", find);
on("open-task", (id) => model.openNotificationTask(id));
setCommandHandler((name) => {
  switch (name) {
    case "quit": void quit(); break;
    case "newTask": model.startNewTask(); break;
    case "openSettings": model.openSettings(); break;
    case "openBrowser": model.focused()?.openBrowser(); break;
    case "toggleSidebar": model.toggleSidebar(); break;
    case "togglePane": { const pane = model.focused(); if (pane) togglePane(pane.panel); break; }
    case "toggleTerminal": { const pane = model.focused(); if (pane && model.store.state.screen === "work") toggleTerminal(pane.panel); break; }
    case "showTeam": case "showPlan": case "showChanges": {
      const pane = model.focused();
      if (pane) showPaneTab(pane.panel, ({ showTeam: "team", showPlan: "plan", showChanges: "changes" } as const)[name]);
      break;
    }
    case "focusMessage": focusMessageBox(model.store.state.focus); break;
    case "previousTask": stepTask(model, -1); break;
    case "nextTask": stepTask(model, 1); break;
    case "nextTaskNeedingYou": nextTaskNeedingYou(model); break;
    case "goToTask": goToTask(model); break;
    case "nextFile": case "previousFile": {
      const pane = model.focused();
      if (pane && model.store.state.screen === "work") stepPaneFile(pane.panel, pane.store.state.changes?.files ?? [], name === "nextFile" ? 1 : -1);
      break;
    }
  }
});
on("command", runCommand);
on("open-shown-task", (n) => openShownTask(model, n - 1));
on("browser-note", (note) => model.browserNote(note));
on("browser", browserEvent);
// Files dropped on a screen's center panel attach to its message box. While
// files are dragged over the panel, the panel and that box are marked.
on("attach", ({ paths, temporary, x, y }) => {
  markDropTarget(null);
  const box = dropTarget(x, y);
  if (!box) {
    if (temporary) for (const path of paths) void native.discardPasted(path);
    return;
  }
  for (const path of paths) {
    const owner = box.dataset.attach === "new" ? "new" : Number(box.dataset.task);
    model.attach(path, owner, temporary ? () => void native.discardPasted(path) : undefined);
  }
});
on("drag", (at) => markDropTarget(at && dropTarget(at.x, at.y)));
watchTitleBar(document, native.dragWindow, native.zoomWindow);

// The first close says once that work keeps going without the window.
on("close-requested", async () => {
  const choice = await showDialog({
    title: "Tasks keep running after the window closes",
    message: "Running tasks continue without a window. Click Bremen in the Dock to reopen it, or choose Quit Bremen (⌘Q) to end them.",
    buttons: [{ id: "close", label: "Close Window", kind: "primary", role: "default" }],
  });
  if (choice === "close") void native.hideWindow(true);
});

// Quit protects unsaved team edits before confirming any interruption of active work.
// Every quit request waits for endQuit. It is refused before any question, so
// a question never holds up a logout, and the window shows only to ask.
let quitting = false;
async function quit(): Promise<void> {
  // A second request while one is open does not wait on it.
  if (quitting) return void native.endQuit(false);
  quitting = true;
  try {
    let state;
    for (;;) {
      try {
        state = await model.checkShutdown();
      } catch {
        await tell("Couldn't check running work", model.store.state.error ?? "");
        return;
      }
      const pending = model.crewDrafts.store.state.drafts;
      if (!pending.size) break;
      const retryable = [...pending.values()].some(draft => draft.error !== undefined);
      refuse();
      const choice = await showDialog({
        title: "Some role or team changes haven’t been saved",
        message: retryable
          ? "Try saving again or cancel to review your changes in Teams."
          : "A role needs a name. Cancel to finish editing it in Teams.",
        buttons: [
          { id: "cancel", label: "Cancel", kind: "secondary", role: "cancel" },
          { id: "discard", label: "Discard and Quit", kind: "destructive" },
          ...(retryable ? [{ id: "retry", label: "Try Saving Again", kind: "primary", role: "default" } as const] : []),
        ],
      });
      // Keep the edits if the next dialog or the host cancels the quit.
      if (choice === "discard") break;
      model.cancelShutdownCheck();
      if (choice !== "retry") return;
      for (const key of pending.keys()) model.crewDrafts.retry(key);
    }
    if (state.running_tasks > 0 || state.creating_task || state.connecting) {
      refuse();
      const choice = await showDialog({
        title: state.running_tasks > 0 ? `Stop ${counted(state.running_tasks, "running task")} and quit?` : "Stop active work and quit?",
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
      void native.endQuit(true);
      return;
    }
    model.cancelShutdownCheck();
    // The dialog joins lines, so the core's reason needs its own full stop.
    const reason = (model.store.state.error ?? "").trim();
    await tell("Couldn't save the full stop state",
      `${reason}${reason === "" || /[.!?]$/.test(reason) ? "" : "."} Bremen didn't quit. Fix the cause, then choose Quit Bremen again.`.trim());
  } finally {
    quitting = false;
  }
}
// Answers the quit request no before asking, and shows the window to ask.
function refuse(): void {
  void native.endQuit(false);
  void native.showWindow();
}
async function tell(title: string, message: string): Promise<void> {
  refuse();
  await showDialog({ title, message, buttons: [{ id: "ok", label: "OK", kind: "primary", role: "default" }] });
}

watchTips();
watchAnnouncements();
const sidebarChoices = loadSidebarChoices();
const root = document.getElementById("app");
if (root) render(<App model={model} />, root);
// WebKit can suspend animation frames until the hidden window is shown.
// Let the shell show it after layout, without waiting for a visible frame.
async function ready() {
  const task = await native.ready();
  if (task !== null) model.openNotificationTask(task);
}
if (document.hidden) void document.fonts.ready.then(ready);
else requestAnimationFrame(ready);
prefetchXterm();
void watchingCore.catch((error) => console.error("Could not listen for core changes", error))
  .then(() => model.open())
  .then(async () => {
    await sidebarChoices;
    if (model.store.state.opened) await pruneSeenActivity();
  });
