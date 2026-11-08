// A pane's right panel: whether it is open, its tab and the file it shows.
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

export interface PanelState {
  readonly open: boolean;
  readonly tab: PaneTab;
  readonly file: PanelFile;
}
export type Panel = Store<PanelState>;

// Each split pane has its own panel. A pane that changes task keeps whether
// the panel is open and its tab; the file belongs to the task and closes.
export function newPanel(from?: PanelState): Panel {
  return new Store<PanelState>({ open: from?.open ?? false, tab: from?.tab ?? "changes", file: null });
}
export function togglePane(panel: Panel): void {
  panel.set({ open: !panel.state.open, file: null });
}
// A tab chosen from the menu or the panel shows that tab, not an open file.
export function showPaneTab(panel: Panel, tab: PaneTab): void {
  panel.set({ open: true, tab, file: null });
}
export function showPaneFile(panel: Panel, file: PanelFile): void {
  panel.set({ open: true, file });
}
