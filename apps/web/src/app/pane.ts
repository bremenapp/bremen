// Whether the right panel is open: one setting for the window, across tasks.
import { Store } from "./store";

export const pane = new Store({ open: false });
export function togglePane(): void {
  pane.set({ open: !pane.state.open });
}
