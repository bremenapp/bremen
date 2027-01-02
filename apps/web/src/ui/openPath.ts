// Files and web links open outside Bremen. Keep the current selection on failure.
import { native } from "../native/host";
import { showNotice } from "./Modal";

export function openPath(path: string, using: "finder" | "editor" | "terminal"): void {
  void native.openPath(path, using).catch(error => {
    const app = { finder: "Finder", editor: "the editor", terminal: "Terminal" }[using];
    showNotice(`Couldn’t open in ${app}`, `${path}\n${error instanceof Error ? error.message : String(error)}`);
  });
}

export function openWebLink(url: string): void {
  void native.openURL(url).catch(() => {
    showNotice("Couldn’t open the link", "Check your default browser and try again.");
  });
}
