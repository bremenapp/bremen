// A pane's right column: whether the panel is open, its tab (Plan, Changes or
// Record) and the file it shows, and whether the terminal shows under it.
import type { FileChange } from "../native/types";
import type { ReviewBasis } from "./review";
import { Store } from "./store";

export type PaneTab = "plan" | "changes" | "record";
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
  // The role chosen in Record; it stays while one of its files is open.
  readonly recordRole: string | null;
  readonly terminal: boolean;
}
export type Panel = Store<PanelState>;

// Each split pane has its own column. A pane that changes task keeps whether
// the panel shows and its tab; the file belongs to the task and closes. The
// terminal shows only if this task's terminal was shown before: showing it
// starts the task's shell.
export function newPanel(from?: PanelState, terminalShown = false): Panel {
  return new Store<PanelState>({ open: from?.open ?? false, tab: from?.tab ?? "changes", file: null, recordRole: null, terminal: (from?.terminal ?? false) && terminalShown });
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
// ⌥⌘↓ and ⌥⌘↑: the next or previous changed file's diff, the first or last
// from the list, stopping at the ends.
export function stepPaneFile(panel: Panel, files: readonly FileChange[], step: 1 | -1): void {
  if (files.length === 0) return;
  const file = panel.state.open ? panel.state.file : null;
  const found = file && "path" in file ? files.findIndex((f) => f.display_path === file.path) : -1;
  const from = found >= 0 ? found : step > 0 ? -1 : files.length;
  const to = Math.min(Math.max(from + step, 0), files.length - 1);
  showPaneFile(panel, { path: files[to]!.display_path });
}
// Hiding the terminal keeps its shell; only the task's end closes it.
export function toggleTerminal(panel: Panel): void {
  panel.set({ terminal: !panel.state.terminal });
}
