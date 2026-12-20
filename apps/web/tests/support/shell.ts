// A fake shell for page tests: commands go to handlers the test sets, and core
// requests to a fake host, through the same @tauri-apps/api calls the page uses.
// Tests run the real AppModel against it; screen tests (support/dom) also draw
// the components it feeds.
import type { TestContext } from "node:test";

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
  // Joins a screen test's window (support/dom) when there is one.
  const globals = globalThis as Record<string, unknown>;
  globals.window = Object.assign(globals.window ?? {}, {
    __TAURI_INTERNALS__: internals, __TAURI_EVENT_PLUGIN_INTERNALS__: { unregisterListener() {} },
  });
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
    next_before: null,
    teams: [],
    clients: [],
    catalog: [],
    projects: [],
    project_preferences: {},
    folder_missing: [],
    policy: { revision: "1", models: [], windows: [] },
    storage: { error: null },
    ...extra,
  };
}
export function task(id: number, extra: Record<string, unknown> = {}): Record<string, unknown> {
  return {
    project: "/projects/demo", workspace: "/projects/demo", status: null, last_activity_ms: 1, id,
    request: `Task ${id}`, title: null, prepared: true, state: "Ready", pull_requests: [], alone: null, no_folder: false,
    ...extra,
  };
}
export function control(extra: Record<string, unknown> = {}): Record<string, unknown> {
  return {
    session: "s1", revision: 1, workflow_revision: 1, running: false, cancelling: false, recovering: false,
    recovery: null, recovery_detail: null, workspace_conflict: null, pending: null, status: null, can_run: false,
    can_cancel: false, question: null, question_options: [], crew: { id: 1, revision: 1 }, team: { id: 1, revision: 1 }, model_change: 0, awaiting_team: false, next_instruction: null,
    limit_question: null, waiting_limit: null, same_cause_limits: [], waiting_until: null, pending_messages: 0, paused_for: null, direct_exchanges: [], lead_account: null, push: null, local_merge: null, ...extra,
  };
}
export function view(items: unknown[] = [], extra: Record<string, unknown> = {}): Record<string, unknown> {
  return {
    report: null,
    workspace: { mode: "git_worktree", project: "/projects/demo", path: "/projects/demo/.wt", branch: "bremen/1" },
    control: control(),
    thread: { items, deleted: [], total: items.length, head_revision: items.length, has_earlier: false, queued: [], changes_revision: 0 },
    storage: { error: null },
    blocking_problems: [],
    ...extra,
  };
}
export function userItem(id: string, ordinal: number, text: string, revision = 1): Record<string, unknown> {
  return {
    id, ordinal, revision, value: { user: { id, text, files: [], delivery: null } }, summary_text: null,
    render: { activity: [], work: {}, files: [], streaming: false },
  };
}
// Host replies and test deadlines use real time even when page timers are mocked.
const hostTimeout = setTimeout;
export function pageClock(t: TestContext) {
  let now = 0;
  t.mock.method(performance, "now", () => now);
  t.mock.timers.enable({ apis: ["setTimeout"] });
  return async (ms: number) => {
    now += ms;
    t.mock.timers.tick(ms);
    await settle();
  };
}

// Waits for the page's pending promises to settle.
export const settle = () => new Promise((done) => hostTimeout(done, 0));

// A host that answers core requests only when the test says so, in order per
// op, so tests control stale, failed and late replies.
export type CoreRequest = { op: string } & Record<string, unknown>;
export interface DeferredHost {
  // Every request the page sent, answered or not.
  readonly sent: CoreRequest[];
  // Ops answered at once with this data, for reads a test does not watch.
  readonly auto: Record<string, (request: CoreRequest) => unknown>;
  // Unanswered requests of an op.
  count(op: string, match?: (request: CoreRequest) => boolean): number;
  sentCount(op: string): number;
  // The oldest unanswered request of an op.
  request(op: string): CoreRequest;
  // match picks among requests of the op, oldest first.
  reply(op: string, data: unknown, match?: (request: CoreRequest) => boolean): Promise<CoreRequest>;
  fail(op: string, error: string, options?: { staleQuestion?: boolean }): Promise<CoreRequest>;
  // Answers a raw reply object, such as one that is not a valid reply at all.
  raw(op: string, reply: unknown): Promise<CoreRequest>;
}
export function deferredHost(shell: FakeShell): DeferredHost {
  const pending: { request: CoreRequest; resolve: (value: unknown) => void }[] = [];
  const find = (op: string, match: (request: CoreRequest) => boolean = () => true) => {
    const index = pending.findIndex((p) => p.request.op === op && match(p.request));
    if (index < 0) throw new Error(`No pending ${op} request; pending: ${pending.map((p) => p.request.op).join(", ")}`);
    return index;
  };
  const answer = async (op: string, reply: unknown, match?: (request: CoreRequest) => boolean) => {
    const [item] = pending.splice(find(op, match), 1);
    item!.resolve(reply);
    await settle();
    return item!.request;
  };
  const host: DeferredHost = {
    sent: [],
    auto: {},
    count: (op, match = () => true) => pending.filter((p) => p.request.op === op && match(p.request)).length,
    sentCount: (op) => host.sent.filter((r) => r.op === op).length,
    request: (op) => pending[find(op)]!.request,
    reply: (op, data, match) => answer(op, { ok: true, data }, match),
    fail: (op, error, options = {}) => answer(op, { ok: false, error, stale_question: options.staleQuestion === true }),
    raw: (op, reply) => answer(op, reply),
  };
  shell.core = (request) => {
    const req = request as CoreRequest;
    host.sent.push(req);
    const auto = host.auto[req.op];
    if (auto) return { ok: true, data: auto(req) };
    return new Promise((resolve) => pending.push({ request: req, resolve }));
  };
  return host;
}

// Waits until a condition holds. It returns as soon as the condition holds, so
// the deadline only bounds a failure: it is long enough for a loaded Mac to run
// a 500 ms retry. Checks that something does not happen use `sleep` instead.
export async function waitFor(condition: () => boolean, what = "condition", ms = 10_000): Promise<void> {
  const deadline = Date.now() + ms;
  while (!condition()) {
    if (Date.now() > deadline) throw new Error(`Timed out waiting for ${what}`);
    await new Promise((done) => hostTimeout(done, 10));
  }
}
export const sleep = (ms: number) => new Promise((done) => setTimeout(done, ms));

// A nested field of a sent request, for assertions.
export function field(value: unknown, ...path: string[]): unknown {
  let current = value;
  for (const key of path) current = (current as Record<string, unknown> | null | undefined)?.[key];
  return current;
}

// A task's execution snapshot naming its roles.
export function execution(name = "T", roles: { id: string; name: string }[] = []): Record<string, unknown> {
  return {
    reference: { id: 1, revision: 1 },
    config: {
      name, instructions: "", orchestrator: "lead", preferences: { model: { mode: "auto" }, effort: { mode: "auto" } },
      roles: roles.map((role) => ({
        id: role.id, definition: null, name: role.name, instructions: "", symbol: "sparkles", required: false,
        effort_requires_selection: false, execution: { model: null, effort: null },
      })),
      composition: "saved_team", runtime_models: null,
    },
  };
}
export function storage(): Record<string, unknown> {
  return { error: null };
}
