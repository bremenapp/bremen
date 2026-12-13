// Model tests against the deferred host: each test opens its own model and the
// model is shut down after the test, so its refresh timers cannot send requests
// into the next test's host.
import { afterEach } from "node:test";
import { control, deferredHost, execution, home, installShell, storage, view, waitFor, type DeferredHost } from "./shell";

export const shell = installShell();
const module = await import("../../src/app/model");
export const { AppModel, Scope } = module;
export { providers } from "../../src/app/usage";
export type Model = InstanceType<typeof AppModel>;
// A core-changed notice for every task.
export const every = (scopes: number) => ({ scopes, tasks: null });

const live: Model[] = [];
afterEach(async () => {
  // Answer the shutdowns even when a test failed before restoring its host.
  shell.core = () => ({ ok: true, data: { stopped: true } });
  for (const model of live.splice(0)) await model.shutdown();
});

// A fresh host; plans, detaches and shutdowns are answered at once.
export function setup(): DeferredHost {
  shell.commands.bootstrap = () => ({ dataDirectory: "/data" });
  const host = deferredHost(shell);
  Object.assign(host.auto, {
    task_plan: () => ({ goal: "", items: [], decisions: [] }),
    detach: () => ({ detached: true }),
    shutdown: () => ({ stopped: true }),
  });
  return host;
}
// Also answers the background reads a test does not watch.
export function quiet(host: DeferredHost): DeferredHost {
  Object.assign(host.auto, {
    home: () => home(),
    storage: () => storage(),
    task_execution: () => execution(),
    diff: () => changes(),
  });
  return host;
}

// A model that is shut down after the test, even when the test fails first.
export function track(model: Model): Model {
  live.push(model);
  return model;
}

// `announce` hears what the model reads to VoiceOver.
export async function opened(host: DeferredHost, data: Record<string, unknown> = home(),
  announce?: (text: string, urgent?: boolean) => void): Promise<Model> {
  const model = track(new AppModel(announce));
  const opening = model.open();
  await waitFor(() => host.count("open") === 1, "open");
  await host.reply("open", data);
  await opening;
  return model;
}

// A task view whose control has revision 7 and workflow revision 3.
export function taskView(session: string, extra: Record<string, unknown> = {}, rest: Record<string, unknown> = {}) {
  return view([], { control: control({ session, revision: 7, workflow_revision: 3, ...extra }), ...rest });
}
export function changes(path = "a"): Record<string, unknown> {
  return {
    location: { mode: "current", project: "/tmp", path: "/tmp" }, baseline_available: true,
    files: path ? [{ path: [97], display_path: path, status: "modified", additions: 1, deletions: 0, patch: null, patch_omitted: true }] : [],
  };
}
// A token report with one meter of input tokens.
export function usageReport(input: number): Record<string, unknown> {
  return {
    attempts: [],
    tokens: [{ provider: "openai", tokens: { input_tokens: input, output_tokens: null, incomplete: false } }],
  };
}
export function shutdownStatus(running = 0, creating = false): Record<string, unknown> {
  return { running_tasks: running, creating_task: creating, connecting: false };
}
export const hidden = (model: Model) => model.visibility(false, true);
export const shown = (model: Model) => model.visibility(true, true);
// The focused pane's task view: what the task screen reads and acts on.
export function pane(model: Model) {
  const view = model.focused();
  if (!view) throw new Error("No task is open");
  return view;
}
