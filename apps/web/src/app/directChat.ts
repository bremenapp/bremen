// The Lead's role calls the user can write to directly, found in the task's
// loaded thread. A call outside the loaded items has no entry to open.
import type { RoleSymbol, TrunkBranch } from "../native/types";
import type { TaskView } from "./taskView";

export interface RoleCallEntry {
  // The thread entry that opens the role conversation.
  readonly entry: string;
  readonly attempt: number;
  readonly role: string;
  readonly symbol: RoleSymbol;
}

function entryOf(task: TaskView, match: (id: string, branch: TrunkBranch) => boolean): RoleCallEntry | null {
  for (const item of task.thread.items) {
    if (!("branch" in item.value)) continue;
    const branch = item.value.branch._0;
    if (match(item.id, branch)) {
      return { entry: item.id, attempt: branch.attemptID, role: branch.role, symbol: branch.symbol };
    }
  }
  return null;
}

export function sameCall(a: RoleCallEntry | null, b: RoleCallEntry | null): boolean {
  return a?.entry === b?.entry && a?.attempt === b?.attempt;
}

export function callByEntry(task: TaskView, entry: string): RoleCallEntry | null {
  return entryOf(task, (id) => id === entry);
}

export function callByAttempt(task: TaskView, attempt: number): RoleCallEntry | null {
  return entryOf(task, (_, branch) => branch.attemptID === attempt);
}
