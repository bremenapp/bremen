// The right column: whether the panel is open, its tab and the file it shows,
// and whether the terminal shows under it. Open, tab and terminal are one
// setting for the window, across tasks; the file belongs to the open task and
// closes with the panel.
import type { FileChange } from "../native/types";
import type { ReviewBasis } from "./review";
import { Store } from "./store";

export type PaneTab = "plan" | "changes";
// What the panel's Changes tab shows: the list, a changed file, a role call's
// file, or another workspace file named in the conversation. A line, from a
// path such as main.rs:42, is where the diff or file opens.
export type PanelFile =
  | { readonly path: string; readonly line?: number | null }
  | { readonly call: FileChange; readonly basis: ReviewBasis }
  | { readonly view: string; readonly line?: number | null }
  | null;

export const pane = new Store<{ open: boolean; tab: PaneTab; file: PanelFile; terminal: boolean }>({
  open: false, tab: "changes", file: null, terminal: false,
});
export function togglePane(): void {
  pane.set({ open: !pane.state.open, file: null });
}
// A tab chosen from the menu or the panel shows that tab, not an open file.
export function showPaneTab(tab: PaneTab): void {
  pane.set({ open: true, tab, file: null });
}
export function showPaneFile(file: PanelFile): void {
  pane.set({ open: true, file });
}
// Hiding the terminal keeps its shell; only the task's end closes it.
export function toggleTerminal(): void {
  pane.set({ terminal: !pane.state.terminal });
}
