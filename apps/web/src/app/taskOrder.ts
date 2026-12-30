// The order tasks are shown in: the sidebar's groups, which ⌘1–9 count.
import type { TaskRow } from "../native/types";

// ⌘1–⌘9.
export const TASK_KEYS = 9;

// The sidebar's groups: folders by first appearance, then No folder.
export function sidebarGroups<T extends Pick<TaskRow, "project" | "no_folder">>(rows: readonly T[]): { id: string; project: string | null; members: T[] }[] {
  const folders = new Map<string, T[]>();
  const folderless: T[] = [];
  for (const row of rows) {
    if (row.no_folder) {
      folderless.push(row);
      continue;
    }
    const members = folders.get(row.project);
    if (members) members.push(row);
    else folders.set(row.project, [row]);
  }
  const groups: { id: string; project: string | null; members: T[] }[] =
    Array.from(folders, ([project, members]) => ({ id: project, project, members }));
  if (folderless.length > 0) groups.push({ id: "no-folder", project: null, members: folderless });
  return groups;
}

// A group's rows the sidebar shows: all, or folded, only the tasks open in a
// pane, so folding never hides where the user is.
export function groupRows(members: readonly TaskRow[], folded: boolean, open: readonly number[]): readonly TaskRow[] {
  return folded ? members.filter((task) => open.includes(task.id)) : members;
}

// The tasks in the order the sidebar shows them.
export function shownTasks(rows: readonly TaskRow[], folded: readonly string[], open: readonly number[]): TaskRow[] {
  return sidebarGroups(rows).flatMap((g) => groupRows(g.members, folded.includes(g.id), open));
}

// The task `step` away from `current` in `order`, wrapping; with no current
// task, the first or last.
export function stepFrom<T extends { readonly id: number }>(order: readonly T[], current: number | null, step: 1 | -1): T | null {
  const n = order.length;
  if (n === 0) return null;
  const found = order.findIndex((task) => task.id === current);
  const at = found >= 0 ? found : step > 0 ? n - 1 : 0;
  return order[(at + step + n) % n]!;
}
