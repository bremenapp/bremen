// Action menus (…) and right-click menus are the system's own menus. Each
// open menu gets a token; the shell reports the pick by item id.
import { native, on, type MenuItem } from "../native/host";

export interface MenuAction {
  readonly title: string;
  readonly run: () => void;
  readonly app?: MenuItem["app"];
}
type Entry = MenuAction | "separator";

let open: { token: string; actions: Map<string, () => void> } | null = null;
let listening = false;

// Shows a native menu at the pointer, or under the element that was clicked
// or that had the keyboard's menu key.
export function showMenu(event: MouseEvent | KeyboardEvent, entries: readonly Entry[]): void {
  event.preventDefault();
  if (!listening) {
    listening = true;
    on("context-menu", (id) => {
      const [token, item] = id.split(":");
      if (open && open.token === token && item !== undefined) open.actions.get(item)?.();
    });
  }
  const token = crypto.randomUUID().slice(0, 8);
  const actions = new Map<string, () => void>();
  const items: MenuItem[] = entries.map((entry, index) => {
    if (entry === "separator") return { id: `${token}:${index}`, title: "", separator: true };
    actions.set(String(index), entry.run);
    return { id: `${token}:${index}`, title: entry.title, app: entry.app };
  });
  open = { token, actions };
  const target = event.currentTarget as Element | null;
  const point = event instanceof MouseEvent && (event.type === "contextmenu" || !target)
    ? { x: event.clientX, y: event.clientY }
    : { x: target?.getBoundingClientRect().left ?? 0, y: (target?.getBoundingClientRect().bottom ?? 0) + 4 };
  void native.menu(items, point.x, point.y);
}
