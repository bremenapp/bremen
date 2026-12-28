// Folder menus, recovery screens and attachments use the same native opener.
// Keep the current screen and selection when macOS cannot open a path.
import { native } from "../native/host";
import { showDialog } from "./Modal";

export function openPath(path: string, using: "finder" | "editor" | "terminal"): void {
  void native.openPath(path, using).catch(error => {
    const app = { finder: "Finder", editor: "the editor", terminal: "Terminal" }[using];
    void showDialog({
      title: `Couldn’t open in ${app}`,
      message: `${path}\n${error instanceof Error ? error.message : String(error)}`,
      buttons: [{ id: "ok", label: "OK", kind: "secondary", role: "default" }],
    });
  });
}
