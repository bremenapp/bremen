// The page's entry point: wire the shell's events to the app model and draw.
import { render } from "preact";
import { AppModel } from "./app/model";
import { listen, shell } from "./native/host";
import { App } from "./ui/App";
import { watchDragRegions } from "./ui/drag";
import { showDialog } from "./ui/Modal";
import "./ui/theme.css";
import "./ui/modal.css";
import "./ui/app.css";

const model = new AppModel();
listen({
  changed: (scopes) => model.changed(scopes),
  visibility: ({ visible, active }) => model.visibility(visible, active),
  command: () => {},
  find: () => {},
  checkShutdown: async () => JSON.stringify(await model.checkShutdown()),
  cancelShutdownCheck: () => model.cancelShutdownCheck(),
  shutdown: async () => ((await model.shutdown()) ? null : (model.store.state.error ?? "")),
  dialog: (spec) => showDialog(spec),
});
const root = document.getElementById("app");
if (root) render(<App model={model} />, root);
watchDragRegions();
// Tell the shell after the first frame, so the window shows drawn content.
requestAnimationFrame(() => void shell({ kind: "ready" }));
void model.open();
