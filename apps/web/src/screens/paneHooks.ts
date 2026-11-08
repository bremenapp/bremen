// What a task pane's screens share: the pane they draw, whether it can act,
// and window keys that only the focused pane answers.
import { createContext } from "preact";
import { useContext, useEffect, useRef } from "preact/hooks";
import { useStore } from "../app/store";
import type { TaskView } from "../app/taskView";

// The task pane a screen is drawn in; null outside the task panes.
export const PaneContext = createContext<TaskView | null>(null);

// Redraws when either the task or the app changes whether the pane can act.
export function useCanAct(task: TaskView): boolean {
  const ready = useStore(task.store, (s) => s.connected && !s.busy);
  const app = useStore(task.app.store, (s) => task.app.canAct(s));
  return ready && app;
}

// A window key handler that, inside a task pane, only the focused pane hears,
// so two panes never both answer one key.
export function useFocusedKey(handler: (event: KeyboardEvent) => void, deps: readonly unknown[] = []): void {
  const pane = useContext(PaneContext);
  const latest = useRef(handler);
  latest.current = handler;
  useEffect(() => {
    const key = (event: KeyboardEvent) => {
      if (!pane || pane.app.focused() === pane) latest.current(event);
    };
    window.addEventListener("keydown", key);
    return () => window.removeEventListener("keydown", key);
  }, deps);
}
