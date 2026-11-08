// What the keyboard shortcuts move to: the sidebar's order for ⌘1–9 and the
// island's order for the next task that needs the user.
import type { TaskNotificationState, TaskRow } from "../native/types";

// Product decision: a fixed set of shortcuts, shown in the menu bar and not
// remappable. The page answers the menu's commands; it reads no keys itself
// apart from the message box's ⌘Return and ⌘. and the sheet's 1–9.
//   ⌘N New Task · ⌘, Settings · ⌘0 Open Task Window · ⌘W Close Window
//   ⌘1–⌘9 the sidebar's first nine shown tasks · ⌥⌘L next task needing a response
//   ⌘L message box · ⌥⌘0 right panel · ⌥⌘1 Plan · ⌥⌘2 Changes · ⇧⌘B Browser
//   ⌘F Find · ⌘G and ⇧⌘G next and previous · ⌘E use selection
// None takes a key that macOS or WebKit text editing uses, and menu keys act
// before an input method, so Korean composing keeps its own keys.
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
