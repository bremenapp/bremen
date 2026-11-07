// The page's two links to the Swift shell, both script message handlers with
// replies: "core" relays a host request to the Rust core unchanged, and "shell"
// asks the shell for what only macOS can do (windows, files, the Dock, the
// clipboard, notifications). The shell calls back through window.bremen.
import { ContractError, validate } from "./schema";
import type { NativeRequest } from "./requests";

declare const __VALIDATE__: boolean;

export class NativeFailure extends Error {
  constructor(
    message: string,
    readonly detail: { invalidResponse?: boolean; staleQuestion?: boolean; folderAccess?: "pending" | "denied" } = {},
  ) {
    super(message);
  }
}

interface Handler {
  postMessage(message: unknown): Promise<unknown>;
}
declare global {
  interface Window {
    webkit?: { messageHandlers?: { core?: Handler; shell?: Handler } };
    bremen?: Partial<ShellEvents>;
  }
}

// Sends one JSON request and resolves with the core's JSON response text.
export type Transport = (request: string) => Promise<string>;
let transport: Transport = async (request) => {
  const core = window.webkit?.messageHandlers?.core;
  if (!core) throw new NativeFailure("The app host isn't available");
  return String(await core.postMessage(request));
};
export function setTransport(next: Transport): void {
  transport = next;
}

const invalid = "The app received an invalid response. Reconnect the task view.";
let validating = typeof __VALIDATE__ === "boolean" ? __VALIDATE__ : true;
export function setValidation(on: boolean): void {
  validating = on;
}

export async function call<Reply>(request: NativeRequest<Reply>): Promise<Reply> {
  const text = await transport(JSON.stringify(request.body));
  let reply: { ok?: unknown; data?: unknown; error?: unknown; stale_question?: unknown; folder_access?: unknown };
  try {
    reply = JSON.parse(text);
  } catch {
    throw new NativeFailure(invalid, { invalidResponse: true });
  }
  if (reply.ok === true) {
    if (!validating) return reply.data as Reply;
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
    staleQuestion: reply.stale_question === true,
    folderAccess: access === "pending" || access === "denied" ? access : undefined,
  });
}

// What the page asks of the shell. Every message has a kind; the reply depends on it.
export type ShellMessage =
  | { kind: "ready" }
  | { kind: "bootstrap" }
  | { kind: "status"; badge: number; active: boolean }
  | { kind: "openURL"; url: string }
  | { kind: "copy"; text: string }
  | { kind: "closeWindow" }
  | { kind: "dragRegions"; regions: number[][]; exclusions: number[][] }
  | { kind: "log"; text: string };

export interface Bootstrap {
  // Where the core keeps its data: DESKTOP_APP_DATA, else Application Support.
  readonly dataDirectory: string;
  readonly productName: string;
}

export async function shell(message: ShellMessage): Promise<unknown> {
  const handler = window.webkit?.messageHandlers?.shell;
  if (!handler) return undefined;
  return handler.postMessage(message);
}

// What the shell calls on the page. The page sets these once it starts.
export interface ShellEvents {
  // Change scopes from the core, coalesced by the shell: 1 task, 2 home, 4 storage.
  changed(scopes: number): void;
  // The window was shown, hidden or the app changed activity.
  visibility(state: { visible: boolean; active: boolean }): void;
  // Menu commands.
  command(name: string): void;
  // Edit > Find: show, next, previous or selection.
  find(action: string): void;
  // Quit: freeze new work and read what is running, without changing it.
  checkShutdown(): Promise<string>;
  cancelShutdownCheck(): void;
  // Quit confirmed: stop everything. Resolves null once the core stopped, or
  // with what went wrong.
  shutdown(): Promise<string | null>;
  // A dialog; resolves with the chosen button's id.
  dialog(spec: DialogSpec): Promise<string>;
}
export interface DialogSpec {
  readonly title: string;
  readonly message: string;
  readonly buttons: readonly { readonly id: string; readonly label: string; readonly kind: "primary" | "secondary" | "destructive"; readonly role?: "default" | "cancel" }[];
}
export function listen(events: Partial<ShellEvents>): void {
  window.bremen = { ...window.bremen, ...events };
}
