// A pane's right column: whether the panel is open, its tab (Team, Plan,
// Changes or an open role conversation), the file it shows and the role whose
// changes Changes shows, and whether the terminal shows under it.
import type { FileChange } from "../native/types";
import type { ReviewBasis } from "./review";
import { Store } from "./store";

export type PaneTab = "team" | "plan" | "changes" | "role";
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
  readonly reviewList?: boolean;
  readonly tab: PaneTab;
  readonly file: PanelFile;
  // The role whose changes Changes lists, or null for the task's; it stays
  // while one of its files is open.
  readonly changedBy: string | null;
  // The role conversation open as the last tab, by its thread entry.
  readonly role: string | null;
  readonly terminal: boolean;
  // The project's browser shows in the column in place of the panel.
  readonly browser: boolean;
}
export type Panel = Store<PanelState>;

// Each split pane has its own column. A pane that changes task keeps whether
// the panel shows and its tab; the file and role conversation belong to the
// task and close. The terminal shows only if this task's terminal was shown
// before: showing it starts the task's shell.
export function newPanel(from?: PanelState, terminalShown = false): Panel {
  const tab = from?.tab === "role" ? "team" : from?.tab ?? "team";
  return new Store<PanelState>({ open: from?.open ?? false, tab, file: null, changedBy: null, role: null, terminal: (from?.terminal ?? false) && terminalShown, browser: false });
}
// The panel button brings the panel back in place of the browser.
export function togglePane(panel: Panel): void {
  if (panel.state.browser) panel.set({ browser: false, open: true });
  else panel.set({ open: !panel.state.open, file: null });
}
// A tab chosen from the menu or the panel shows that tab, not an open file.
export function showPaneTab(panel: Panel, tab: PaneTab): void {
  panel.set({ open: true, tab, file: null, browser: false, reviewList: false });
}
// A role conversation opens as the panel's last tab, beside the Lead's.
export function showPaneRole(panel: Panel, entry: string): void {
  panel.set({ role: entry });
  showPaneTab(panel, "role");
}
export function closePaneRole(panel: Panel): void {
  panel.set({ role: null, ...(panel.state.tab === "role" ? { tab: "team" as const } : {}) });
}
export function showPaneFile(panel: Panel, file: PanelFile): void {
  panel.set({ open: true, file, browser: false, reviewList: false, changedBy: null });
}
// A count of changed files opens that one file's diff, or the Changes tab.
export function showPaneChanges(panel: Panel, path: string | null): void {
  if (path === null) showPaneTab(panel, "changes");
  else showPaneFile(panel, { path });
}
export function adjacentIndex(found: number, length: number, step: 1 | -1): number {
  const from = found >= 0 ? found : step > 0 ? -1 : length;
  return Math.min(Math.max(from + step, 0), length - 1);
}
// ⌥⌘↓ and ⌥⌘↑: the next or previous changed file's diff, the first or last
// from the list, stopping at the ends.
export function stepPaneFile(panel: Panel, files: readonly FileChange[], step: 1 | -1): void {
  if (files.length === 0) return;
  const file = panel.state.open ? panel.state.file : null;
  const found = file && "path" in file ? files.findIndex((f) => f.display_path === file.path) : -1;
  const to = adjacentIndex(found, files.length, step);
  showPaneFile(panel, { path: files[to]!.display_path });
}
// Hiding the terminal keeps its shell; only the task's end closes it.
export function toggleTerminal(panel: Panel): void {
  panel.set({ terminal: !panel.state.terminal });
}
