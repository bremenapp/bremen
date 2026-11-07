// A fake shell for page tests: commands go to handlers the test sets, and core
// requests to a fake host, through the same @tauri-apps/api calls the page uses.
type Handler = (args: Record<string, unknown>) => unknown;

export interface FakeShell {
  // Answers a core request body; return the host's reply object.
  core: (request: { op: string } & Record<string, unknown>) => unknown;
  commands: Record<string, Handler>;
  // Every command call, in order.
  calls: { cmd: string; args: Record<string, unknown> }[];
  // Sends a shell event to the page.
  emit: (event: string, payload: unknown) => void;
}

export function installShell(): FakeShell {
  const listeners = new Map<string, ((event: { payload: unknown }) => void)[]>();
  const callbacks = new Map<number, (value: unknown) => void>();
  let next = 1;
  const shell: FakeShell = {
    core: () => ({ ok: false, error: "No fake host reply" }),
    commands: {},
    calls: [],
    emit: (event, payload) => {
      for (const listener of listeners.get(event) ?? []) listener({ payload });
    },
  };
  const internals = {
    transformCallback: (callback: (value: unknown) => void) => {
      const id = next++;
      callbacks.set(id, callback);
      return id;
    },
    unregisterCallback: (id: number) => callbacks.delete(id),
    invoke: async (cmd: string, args: Record<string, unknown> = {}) => {
      shell.calls.push({ cmd, args });
      if (cmd === "plugin:event|listen") {
        const handler = callbacks.get(args.handler as number);
        const list = listeners.get(args.event as string) ?? [];
        if (handler) list.push(handler as never);
        listeners.set(args.event as string, list);
        return next++;
      }
      if (cmd === "plugin:event|unlisten") return null;
      if (cmd === "core") return shell.core(JSON.parse(args.input as string));
      const handler = shell.commands[cmd];
      return handler ? handler(args) : null;
    },
    convertFileSrc: (path: string) => `asset://localhost/${encodeURIComponent(path)}`,
  };
  (globalThis as Record<string, unknown>).window = { __TAURI_INTERNALS__: internals, __TAURI_EVENT_PLUGIN_INTERNALS__: { unregisterListener() {} } };
  return shell;
}

// The smallest valid host replies, to build on in a test.
export function home(extra: Record<string, unknown> = {}): Record<string, unknown> {
  return {
    task_execution: { inherit_cli_extensions: true },
    connections: [],
    connection: null,
    response_needed: 0,
    active_tasks: 0,
    notification_tasks: [],
    notifications: { response_needed: "sound", completed: "silent", failed: "silent" },
    usage: [],
    tasks: [],
    chats: [],
    next_before: null,
    teams: [],
    default_team: { id: 1, revision: 1 },
    clients: [],
    catalog: [],
    projects: [],
    project_preferences: {},
    policy: { revision: "1", models: [], windows: [] },
    storage: { bytes: null, measured_ms: null, error: null },
    ...extra,
  };
}
export function task(id: number, extra: Record<string, unknown> = {}): Record<string, unknown> {
  return {
    project: "/projects/demo", workspace: "/projects/demo", status: null, last_activity_ms: 1, id,
    request: `Task ${id}`, title: null, prepared: true, state: "Ready", pull_requests: [], ...extra,
  };
}
export function control(extra: Record<string, unknown> = {}): Record<string, unknown> {
  return {
    session: "s1", revision: 1, workflow_revision: 1, running: false, cancelling: false, recovering: false,
    recovery: null, recovery_detail: null, workspace_conflict: null, pending: null, status: null, can_run: false,
    can_ask_role: false, can_cancel: false, question: null, question_options: [], next_instruction: null,
    limit_question: null, waiting_until: null, pending_messages: 0, ...extra,
  };
}
export function view(items: unknown[] = [], extra: Record<string, unknown> = {}): Record<string, unknown> {
  return {
    report: null,
    workspace: { mode: "git_worktree", project: "/projects/demo", path: "/projects/demo/.wt", branch: "bremen/1" },
    control: control(),
    thread: { items, deleted: [], total: items.length, head_revision: items.length, has_earlier: false, queued: [], changes_revision: 0 },
    storage: { bytes: null, measured_ms: null, error: null },
    ...extra,
  };
}
export function userItem(id: string, ordinal: number, text: string, revision = 1): Record<string, unknown> {
  return {
    id, ordinal, revision, value: { user: { id, text, delivery: null } }, summary_text: null,
    render: { activity: [], work: {}, files: [], streaming: false },
  };
}
// Waits for the page's pending promises to settle.
export const settle = () => new Promise((done) => setTimeout(done, 0));
