// The orders tasks are shown in: the sidebar's groups, which ⌘1–9 count, and
// the island's tasks that need the user, which ⌥⌘L steps through.
import type { TaskNotificationState, TaskRow } from "../native/types";

// ⌘1–⌘9.
export const TASK_KEYS = 9;

// A task calls for the user, as the island shows it: a question, approval or
// other response, or a failure. A finish or the user's own stop does not.
export function needsUser(row: TaskNotificationState): boolean {
  return row.status?.kind === "response_needed" || (row.status?.kind === "stopped" && row.status.reason === "error");
}

// The sidebar's groups: folders by first appearance, then No folder.
export function sidebarGroups(rows: readonly TaskRow[]): { id: string; project: string | null; members: TaskRow[] }[] {
  const groups: { id: string; project: string | null; members: TaskRow[] }[] = [];
  for (const row of rows) {
    if (row.no_folder) continue;
    let group = groups.find((g) => g.project === row.project);
    if (!group) groups.push(group = { id: row.project, project: row.project, members: [] });
    group.members.push(row);
  }
  const folderless = rows.filter((row) => row.no_folder);
  if (folderless.length > 0) groups.push({ id: "no-folder", project: null, members: folderless });
  return groups;
}

// The tasks in the order the sidebar shows them; a folded group shows none.
export function shownTasks(rows: readonly TaskRow[], folded: readonly string[]): TaskRow[] {
  return sidebarGroups(rows).filter((g) => !folded.includes(g.id)).flatMap((g) => g.members);
}

// The task after the selected one among those that need the user, in the
// island's order, wrapping around; the first when the selected one does not
// wait. Null when none waits but the selected one.
export function nextNeedingUser(rows: readonly TaskNotificationState[], selected: number | null): number | null {
  const waiting = rows.filter(needsUser);
  const at = waiting.findIndex((row) => row.id === selected);
  const next = waiting[(at + 1) % Math.max(waiting.length, 1)];
  return next && next.id !== selected ? next.id : null;
}
