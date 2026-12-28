// The page's link to the Tauri shell (apps/shell). `core` relays a host request
// to the Rust core unchanged; the other commands ask the shell for what only
// macOS can do. The shell talks back through events.
import { convertFileSrc, invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { ContractError, validate } from "./schema";
import type { NativeRequest } from "./requests";
import { StartupFailure, type CoreChange } from "./types";

declare const __VALIDATE__: boolean;

export class NativeFailure extends Error {
  constructor(
    message: string,
    readonly detail: {
      hostReported?: boolean;
      invalidResponse?: boolean;
      staleQuestion?: boolean;
      staleTerminal?: boolean;
      folderAccess?: "pending" | "denied";
      // Only a failed `open` carries it; see StartupFailure in types.ts.
      startup?: StartupFailure;
    } = {},
  ) {
    super(message);
  }
}

// Sends one JSON request and resolves with the core's parsed JSON reply.
export type Transport = (request: string) => Promise<unknown>;
let transport: Transport = (input) => invoke<unknown>("core", { input });
export function setTransport(next: Transport): void {
  transport = next;
}

const invalid = "The app got a reply it couldn't read.";

export async function call<Reply>(request: NativeRequest<Reply>): Promise<Reply> {
  let value: unknown;
  try {
    value = await transport(JSON.stringify(request.body));
  } catch (error) {
    throw new NativeFailure(error instanceof Error ? error.message : String(error));
  }
  if (typeof value !== "object" || value === null) throw new NativeFailure(invalid, { invalidResponse: true });
  const reply = value as {
    ok?: unknown; data?: unknown; error?: unknown; stale_question?: unknown; stale_terminal?: unknown; folder_access?: unknown;
    startup?: unknown;
  };
  if (reply.ok === true) {
    if (!__VALIDATE__) return reply.data as Reply;
    try {
      return validate(request.reply, reply.data);
    } catch (error) {
      if (error instanceof ContractError) console.error(`${request.body.op}: ${error.message}`);
      throw new NativeFailure(invalid, { invalidResponse: true });
    }
  }
  if (typeof reply.error !== "string" || reply.error === "") throw new NativeFailure(invalid, { invalidResponse: true });
  const access = reply.folder_access;
  throw new NativeFailure(reply.error, {
    hostReported: true,
    staleQuestion: reply.stale_question === true,
    staleTerminal: reply.stale_terminal === true,
    folderAccess: access === "pending" || access === "denied" ? access : undefined,
    startup: startupFailure(reply.startup),
  });
}

// An unreadable kind drops to undefined so the failure's text still shows.
function startupFailure(value: unknown): StartupFailure | undefined {
  if (value == null) return undefined;
  try {
    return validate(StartupFailure, value);
  } catch {
    return undefined;
  }
}

export interface Bootstrap {
  // Where the core keeps its data: DESKTOP_APP_DATA, else Application Support.
  readonly dataDirectory: string;
}
// Screen choices kept in user defaults under the native app's keys.
export type Appearance = "light" | "dark" | "system";
export type NotificationPermission = "allowed" | "denied" | "not_asked";
export type DefaultsKey = "seenActivity" | "foldedGroups" | "tidiedGroups";
export interface MenuItem {
  readonly id: string;
  readonly title: string;
  readonly separator?: boolean;
  // An app whose own icon the shell puts before the title.
  readonly app?: "finder" | "editor" | "terminal";
}

// Commands outside the app (tests, a plain browser) resolve to nothing.
const inShell = () => typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
async function command<T>(name: string, args?: Record<string, unknown>): Promise<T | undefined> {
  if (!inShell()) return undefined;
  return invoke<T>(name, args);
}

// A saved local file the page may show, such as an attached picture. The shell
// serves only Bremen's attachment folder, to this window alone.
export function assetURL(path: string): string {
  return inShell() ? convertFileSrc(path, "attachment") : path;
}

// The menu bar item's rows: tasks that need a response and running tasks,
// each with the sidebar's mark (amber dot, red triangle or arc) and a
// few words after the title: why it waits, or who works and for how long.
export interface MenuBarTask { readonly id: number; readonly title: string; readonly mark: "turn" | "error" | "arc"; readonly detail: string }
export interface MenuBarTasks { readonly waiting: MenuBarTask[]; readonly running: MenuBarTask[] }
// One item per platform: its name, its domino's windows in percent (shortest
// first) and the domino's tone.
export interface MenuBarUsage { readonly name: string; readonly windows: number[]; readonly tone: "over" | "warn" | "" }

export const native = {
  bootstrap: () => command<Bootstrap>("bootstrap"),
  // The page drew its first frame; the window shows now, so it never opens blank.
  // Returns a task to open that arrived before the page listened, from a link.
  ready: async () => (await command<number | null>("ready")) ?? null,
  // The Dock badge and the menu bar item count tasks waiting for the user;
  // running work keeps the Mac awake and shows in the menu bar item.
  setStatus: (badge: number, active: boolean, tasks: MenuBarTasks, usage: MenuBarUsage[]) =>
    command<void>("set_status", { badge, active, tasks, usage }),
  // Settings › Show in Menu Bar.
  menuBarShown: async () => (await command<boolean>("menu_bar_shown")) ?? true,
  setMenuBarShown: (shown: boolean) => command<void>("set_menu_bar_shown", { shown }),
  setTaskTitles: (titles: readonly string[]) => command<void>("set_task_titles", { titles }),
  setSplit: (split: boolean) => command<void>("set_split", { split }),
  // Links from the page open in the browser; nothing else is opened from text.
  openURL: (url: string) => command<void>("open_url", { url }),
  // Shows a file or folder in Finder, or opens a folder (never a file) in the default source editor or Terminal.
  openPath: (path: string, using: "finder" | "editor" | "terminal") => command<void>("open_path", { path, with: using }),
  // Opens a role's preview file after the shell checks it again (apps/shell/src/preview.rs).
  openPreview: (token: string, path: string) => command<void>("open_preview", { token, path }),
  // The token preview addresses use for a workspace folder (app/preview.ts).
  allowPreview: (root: string) => command<string>("allow_preview", { root }),
  copy: (text: string) => command<void>("copy_text", { text }),
  // The window only hides; remember marks the first close's notice as seen.
  hideWindow: (remember: boolean) => command<void>("hide_window", { remember }),
  showWindow: () => command<void>("show_window"),
  // The title bar's drag and zoom, through the window plugin as Tauri's drag regions call it.
  dragWindow: () => command<void>("plugin:window|start_dragging"),
  zoomWindow: () => command<void>("plugin:window|internal_toggle_maximize"),
  // Answers a quit request: quit after the core stopped, or keep running.
  endQuit: (quit: boolean) => command<void>("end_quit", { quit }),
  pickFolder: async () => (await command<string | null>("pick_folder")) ?? null,
  pickFiles: async () => (await command<string[]>("pick_files")) ?? [],
  // A native menu at a point; the pick arrives through onContextMenu.
  menu: (items: readonly MenuItem[], x: number, y: number) => command<void>("show_menu", { items, x, y }),
  // "turn" rings for a task that needs the user, "done" for a finished one.
  notify: (task: number, title: string, body: string, sound: Sound | null) => command<void>("notify", { task, title, body, sound }),
  // The task shown to an active app clears its notification; ask requests
  // permission once there is work to hear about.
  notificationsSeen: (tasks: readonly number[], ask: boolean) => command<void>("notifications_seen", { tasks, ask }),
  // Copied files or a copied picture to attach; null means paste as usual.
  pasteAttachments: () => command<{ paths: string[]; temporary: boolean } | null>("paste_attachments").then((v) => v ?? null),
  pasteText: (text: string, lines: number) => command<string>("paste_text", { text, lines }),
  discardPasted: (path: string) => command<void>("discard_pasted", { path }),
  // The project's browser, made if needed; without an address it suggests the
  // task's server. Answers the browser's label, which the commands below take.
  openBrowser: (task: number, project: string, url?: string) => command<string>("open_browser", { task, project, url }),
  // Where the browser lies over the page, in window points [x, y, width,
  // height], or null to put it out of sight; covered hides it under the
  // page's own layers.
  browserPlace: (label: string, rect: readonly [number, number, number, number] | null, covered: boolean) =>
    command<void>("browser_place", { label, rect, covered }),
  browserGo: (label: string, action: "back" | "forward" | "reload" | "address", address?: string) =>
    command<void>("browser_go", { label, action, address }),
  browserNoteTitle: (label: string, task: number, title: string) => command<void>("browser_note_title", { label, task, title }),
  browserPoint: (label: string, on: boolean) => command<void>("browser_point", { label, on }),
  browserPause: (label: string, paused: boolean) => command<void>("browser_pause", { label, paused }),
  // Into a window of its own; closing that window brings it back.
  browserDetach: (label: string) => command<void>("browser_detach", { label }),
  // What the browser shows now, as JPEG bytes.
  browserPicture: (label: string) => command<ArrayBuffer>("browser_picture", { label }),
  defaultsGet: async (key: DefaultsKey) => (await command<string | null>("defaults_get", { key })) ?? null,
  defaultsSet: (key: DefaultsKey, value: string) => command<void>("defaults_set", { key, value }),
  // Privacy & Security › Files & Folders, or Notifications › Bremen.
  openPrivacySettings: (pane?: "notifications") => command<void>("open_privacy_settings", { pane: pane ?? null }),
  // Settings › Appearance: one for the whole app, or the Mac's own.
  appearance: async () => (await command<Appearance>("appearance")) ?? "system",
  setAppearance: (value: Appearance) => command<void>("set_appearance", { value }),
  // Settings › Open at login: the app's login item.
  openAtLogin: async () => (await command<boolean>("open_at_login")) ?? false,
  setOpenAtLogin: async (on: boolean) => (await command<boolean>("set_open_at_login", { on })) ?? on,
  // Whether macOS lets Bremen post notifications; ask asks macOS first. null
  // when the shell has no notification center.
  notificationPermission: async (ask = false) =>
    (await command<NotificationPermission | null>("notification_permission", { ask })) ?? null,
  // Settings › Advanced: the diagnostics log in Finder, or the folder of task copies.
  showAppData: (what: "logs" | "task_copies") => command<void>("show_app_data", { what }),
  log: (text: string) => command<void>("log", { text }),
};

export type Sound = "turn" | "done";

interface BrowserActing {
  readonly role: string;
  readonly task: number;
  readonly doing: string;
}
export interface BrowserState {
  readonly label: string;
  readonly project: string;
  readonly url: string;
  readonly title: string;
  // The role acting now, from any task of the project.
  readonly acting: BrowserActing | null;
  // A passing line, such as a finished download.
  readonly notice: string;
  // The user stopped roles in the browser.
  readonly paused: boolean;
  // The user is pointing at something to note.
  readonly picking: boolean;
  // In a window of its own instead of a task's column.
  readonly detached: boolean;
}

// What the shell tells the page.
export interface ShellEvents {
  // What changed in the core.
  "core-changed": CoreChange;
  // The window was shown or hidden, or the app changed activity.
  visibility: { visible: boolean; active: boolean };
  // Menu commands.
  command: "newTask" | "toggleSidebar" | "togglePane" | "toggleTerminal" | "showTeam" | "showPlan" | "showChanges" | "openSettings" | "openBrowser"
    | "focusMessage" | "previousTask" | "nextTask" | "nextTaskNeedingYou" | "goToTask" | "nextFile" | "previousFile" | "quit";
  // ⌘1–9: the nth task the sidebar shows, from 1.
  "open-shown-task": number;
  // Edit > Find.
  find: "show" | "next" | "previous" | "selection";
  // The first close of the window, before its notice was seen.
  "close-requested": null;
  // A notification, a bremen://task link or the menu bar item chose a task.
  "open-task": number;
  // Dropped files, or a dropped picture saved to a temporary file, at a
  // point in the page.
  attach: { paths: string[]; temporary: boolean; error: string | null; x: number; y: number };
  // Files dragged over the window, at a point in the page; null once they leave.
  drag: { x: number; y: number } | null;
  // The popover captured this task before asking the page for its sidebar title.
  "browser-note-target": { label: string; task: number };
  // A note the user wrote in the browser, for the task's composer.
  // Its pictures are temporary files, removed once imported.
  "browser-note": { task_id: number; text: string; paths: string[] };
  // What a project's browser shows, or that it closed.
  browser: BrowserState | { label: string; closed: true };
  // A context menu item was picked.
  "context-menu": string;
}
export async function on<K extends keyof ShellEvents>(name: K, handle: (payload: ShellEvents[K]) => void): Promise<void> {
  if (inShell()) await listen<ShellEvents[K]>(name, (event) => handle(event.payload));
}
