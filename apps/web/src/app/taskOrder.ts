// The order tasks are shown in: the sidebar's groups, which ⌘1–9 count.
import type { TaskRow } from "../native/types";

// ⌘1–⌘9.
export const TASK_KEYS = 9;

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
