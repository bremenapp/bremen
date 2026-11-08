// What a thread row's blocks read from the row: its folds and its render facts.
import { createContext } from "preact";
import type { ThreadRender } from "../../native/types";

export interface RowState {
  // Folded blocks the user opened: thinking, work, command output and logs.
  readonly opened: ReadonlySet<string>;
  readonly toggle: (id: string) => void;
  readonly render: ThreadRender;
  // The finished task's file card shows, and its header says the task is complete.
  readonly doneShown: boolean;
  // Auto's Lead has no approved team yet, so its work is choosing one.
  readonly choosingTeam: boolean;
}

export const RowContext = createContext<RowState>({
  opened: new Set(),
  toggle: () => {},
  render: { activity: [], work: {}, files: [], streaming: false },
  doneShown: false,
  choosingTeam: false,
});
