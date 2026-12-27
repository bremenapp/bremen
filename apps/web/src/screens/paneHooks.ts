// What a task pane's screens share: the pane they draw, whether it can act,
// and window keys that only the focused pane answers.
import { createContext } from "preact";
import { useContext, useEffect, useMemo, useReducer, useRef } from "preact/hooks";
import { sheetKey, type SheetDraft } from "../app/sheet";
import { useStore } from "../app/store";
import type { TaskView } from "../app/taskView";
import { useNow } from "../ui/common";

// The task pane a screen is drawn in; null outside the task panes.
export const PaneContext = createContext<TaskView | null>(null);

// A pane's clock: the time now, redrawn every `interval` milliseconds while
// `on` and the window shows, so a hidden window's clocks stay still.
export function useClock(interval: number, on = true): number {
  const shown = useStore(useContext(PaneContext)!.app.store, (s) => s.visible);
  return useNow(interval, on && shown);
}

// Redraws when either the task or the app changes whether the pane can act.
export function useCanAct(task: TaskView): boolean {
  const ready = useStore(task.store, (s) => s.connected && !s.busy);
  const app = useStore(task.app.store, (s) => task.app.canAct(s));
  return ready && app;
}

export function usePushCard(task: TaskView) {
  useStore(task.store, () => task.pushCard());
  return useStore(task.app.store, () => task.pushCard());
}

export function usePushing(task: TaskView): boolean {
  useStore(task.store, () => task.pushing());
  return useStore(task.app.store, () => task.pushing());
}

// The waiting sheet's draft, which the app keeps for its request, so folding
// the sheet, a role conversation or another task leaves the user's choices and
// words in place. A change redraws the screen that made it.
export function useSheetDraft(task: TaskView): [SheetDraft, (change: (draft: SheetDraft) => void) => void] {
  const control = useStore(task.store, (s) => s.control);
  const key = useMemo(() => (control ? sheetKey(control) : null) ?? "", [control]);
  const [, redraw] = useReducer((n: number) => n + 1, 0);
  const draft = task.app.drafts.sheet(task.id, key);
  return [draft, (change) => {
    change(draft);
    redraw(0);
  }];
}

// A window key handler that, inside a task pane, only the focused pane hears,
// so two panes never both answer one key. Under the floating New task no pane
// hears it, so a digit typed there never answers the hidden task's approval.
export function useFocusedKey(handler: (event: KeyboardEvent) => void, deps: readonly unknown[] = []): void {
  const pane = useContext(PaneContext);
  const latest = useRef(handler);
  latest.current = handler;
  useEffect(() => {
    const key = (event: KeyboardEvent) => {
      if (!pane || (pane.app.focused() === pane && !pane.app.newTaskFloats())) latest.current(event);
    };
    window.addEventListener("keydown", key);
    return () => window.removeEventListener("keydown", key);
  }, deps);
}
