// The right panel: whether it is open and which tab it shows, one setting for
// the window, across tasks. A count of tab choices from the menu lets the task
// screen close an open file so the chosen tab shows.
import { Store } from "./store";

export type PaneTab = "plan" | "changes";
export const pane = new Store<{ open: boolean; tab: PaneTab; chosen: number }>({ open: false, tab: "changes", chosen: 0 });
export function togglePane(): void {
  pane.set({ open: !pane.state.open });
}
export function showPaneTab(tab: PaneTab): void {
  pane.set({ open: true, tab, chosen: pane.state.chosen + 1 });
}
