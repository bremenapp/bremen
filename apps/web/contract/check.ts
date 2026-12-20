// Offline check of the core-owned Native contract against the page's schemas.
// scripts/check-contract.sh hands this checker real host replies from the
// Rust test host::tests::bremen01::native_contract_matches_the_page. It validates
// each reply with its full schema, asserts the facts the screens rely on, and
// prints the requests the page builds so Rust can decode them.
import { readFileSync } from "node:fs";
import { arr, int, validate, type JSONValue } from "../src/native/schema";
import { actions, requests } from "../src/native/requests";
import {
  AttemptDiffReply, AttemptFileList, AttemptSnapshotsReply, ChatSettingsReply, ControlSnapshot, HomeReply, LeadStopReason,
  RoleRevision, StartupFailure, TaskPlanData, TaskServersReply, TaskUsageReport, WorkspaceChanges, WorkspaceRestoreStatus,
  WorkspaceRetryInfoData, TerminalState, TerminalReadReply, TerminalWriteReply, TerminalCloseReply,
} from "../src/native/types";

function check(condition: unknown, what: string): asserts condition {
  if (!condition) throw new Error(`Contract check failed: ${what}`);
}
type Loose = { readonly [key: string]: JSONValue };

const path = process.argv[2];
check(path, "missing fixture path");
const fixtures = JSON.parse(readFileSync(path, "utf8")) as Record<string, unknown>;

const taskID = validate(int, fixtures.task_id);
const chatID = validate(int, fixtures.chat_id);
const pending = validate(ControlSnapshot, fixtures.pending);
check(pending.requesting_role?.name, "pending names its requesting role");
check(pending.queued_requests === 0, "no queued requests");
const prompt = pending.pending;
check(prompt, "a pending prompt");
const choices = ((prompt.detail as Loose).choices ?? []) as readonly Loose[];
check(choices.some((c) => (c.response as Loose | undefined)?.decision === "acceptForSession"), "a session grant choice");
const decline = choices.find((c) => (c.response as Loose | undefined)?.decision === "decline");
check(decline, "a decline choice");

const home = validate(HomeReply, fixtures.home);
validate(requests.trash().reply, fixtures.trash);
check(home.task_execution.inherit_cli_extensions, "extensions inherited by default");
const isolatedHome = validate(HomeReply, fixtures.isolated_home);
check(!isolatedHome.task_execution.inherit_cli_extensions, "extensions isolated after the switch");
const claude = isolatedHome.connections?.find((c) => c.provider === "claude");
check(claude, "a Claude connection");
check(
  claude.inheritance.filter((i) => ["skills", "plugins", "mcp"].includes(i.item)).every((i) => i.state === "isolated"),
  "Claude skills, plugins and MCP isolated",
);
const rawHome = fixtures.home as Loose;
for (const key of ["cli_update", "cli_health", "cli_updates_blocked", "connection_results"]) {
  check(!(key in rawHome), `Home omits ${key}`);
}
for (const row of rawHome.catalog as readonly Loose[]) {
  check(!("unavailable_efforts" in row) && !("unavailable_speeds" in row), "catalog omits unavailable choices");
}

const snapshots = validate(AttemptSnapshotsReply, fixtures.call_snapshots);
const callDiff = validate(AttemptDiffReply, fixtures.call_diff);
const list = validate(AttemptFileList, fixtures.call_files);
check(list.start_commit === callDiff.start_commit && list.end_commit === callDiff.end_commit, "same call boundaries");
check(list.files.length === callDiff.files.length && list.files.every((file, i) => {
  const full = callDiff.files[i]!;
  return file.patch == null && file.display_path === full.display_path && file.status === full.status
    && file.additions === full.additions && file.deletions === full.deletions;
}), "the role list has the same files and counts without patches");
const restore = validate(WorkspaceRestoreStatus, fixtures.workspace_restore);
check(restore.checkpoint.id === snapshots.latest_restore?.id, "restore footer names the latest restore");
check(restore.role === "Lead" && restore.later_calls === 0, "restore footer role and later calls");
check(!restore.execution_started, "restore not yet followed by execution");
check(restore.checkpoint.workspace_snapshot?.phase === "restore", "restore footer offers Undo");
check(snapshots.writes_workspace && !snapshots.running, "a finished writing call");
check(snapshots.start?.workspace_snapshot?.phase === "start", "call start boundary");
check(snapshots.end?.workspace_snapshot?.phase === "end", "call end boundary");
check(snapshots.start?.workspace_snapshot?.commit === callDiff.start_commit, "diff starts at the start boundary");
check(snapshots.end?.workspace_snapshot?.commit === callDiff.end_commit, "diff ends at the end boundary");
check(snapshots.latest_restore?.workspace_snapshot?.restore?.applied === true, "restore applied");
check(snapshots.latest_restore?.workspace_snapshot?.commit, "restore backup commit");
check(callDiff.files.some((f) => f.display_path === "result.txt"), "call diff lists result.txt");
const changes = validate(WorkspaceChanges, fixtures.changes);
check(changes.updating === true && changes.files.length === 0, "changes report updating without files");
check(home.tasks.some((c) => c.id === chatID && c.alone?.name === "Lead" && c.no_folder), "Home lists the Lead working alone with no folder");
const plan = validate(TaskPlanData, fixtures.plan);
check(plan.items[0]?.running === true, "the first plan item runs");
check(plan.items[0]?.role?.name === pending.requesting_role?.name, "plan item role");
const decision = plan.decisions[0];
check(typeof decision === "object" && decision?.source_role?.id === plan.items[0]?.role?.id, "decision source role");
check(plan.decisions.length === 1 && typeof decision === "object" && decision.text === "Preserve the conversation", "decision text");
const running = validate(ControlSnapshot, fixtures.running);
const command = running.running_commands?.[0];
check(command?.started_ms != null, "running command start time");
check(running.retrying_connection === false, "not retrying the connection");
const reconnecting = validate(ControlSnapshot, fixtures.reconnecting);
check(reconnecting.retrying_connection === true, "retrying the connection");
check(reconnecting.connection_retry_at_ms != null, "retry time");
check(reconnecting.lead_stop_reason === "disconnected", "disconnected stop reason");
check(running.push === null, "no push yet");
const pushed = validate(ControlSnapshot, fixtures.pushed).push;
check(pushed?.outcome === "behind" && pushed.branch === "bremen/task" && pushed.text, "a push behind its remote");
const workspaceRetry = validate(WorkspaceRetryInfoData, fixtures.workspace_retry);
const retry = workspaceRetry.retry;
check(retry?.preserved_path != null, "retry keeps the old path");
check([40, 64].includes(retry.checkout_commit.length), "retry names a full commit");
const servers = validate(TaskServersReply, fixtures.servers);
const server = servers.servers[0];
check(servers.servers.length === 1 && server, "one server");
check(server.role?.name === pending.requesting_role?.name, "server role");
check((server.endpoints[0]?.port ?? 0) > 0, "server port");
const terminal = validate(TerminalState, fixtures.terminal);
check(terminal.id && terminal.running, "running terminal state");
const terminalRead = validate(TerminalReadReply, fixtures.terminal_read);
const terminalBytes = [...atob(terminalRead.bytes)].map((c) => c.charCodeAt(0));
check(terminalBytes.join(",") === "240,159,154,128,27,91,48,109", "terminal preserves UTF-8 and escape bytes");
check(terminalRead.next_offset - terminalRead.offset === terminalBytes.length, "terminal cursor counts bytes");
check(validate(TerminalWriteReply, fixtures.terminal_write).written === 3, "terminal acknowledges partial input");
check(validate(TerminalCloseReply, fixtures.terminal_close).closed, "explicit terminal close");
const settings = validate(ChatSettingsReply, fixtures.chat);
const role = validate(RoleRevision, fixtures.role);
const rawRole = (fixtures.role as Loose).definition as Loose;
const echoed = JSON.parse(JSON.stringify(role.definition)) as Loose;
for (const key of ["requires_computer_use", "fresh_session", "functions"]) {
  check(JSON.stringify(echoed[key] ?? null) === JSON.stringify(rawRole[key] ?? null), `role edit keeps ${key}`);
}
const report = validate(TaskUsageReport, fixtures.report);
check(report.totals?.running === true, "report totals run");
const reasons = validate(arr(LeadStopReason), fixtures.reasons);
check(JSON.stringify(reasons) === JSON.stringify(["signed_out", "disconnected", "unresponsive", "kept_exiting", "kept_not_responding", "other"]), "stop reasons");
const failedOpen = fixtures.startup_failure as Loose;
const startup = validate(StartupFailure, failedOpen.startup);
check(failedOpen.ok === false && typeof failedOpen.error === "string", "a failed open keeps its text");
check(startup.kind === "damaged_store" && startup.files.includes("tasks.sqlite"), "a damaged store names its files");

const checkpoint = snapshots.checkpoint_id;
const latest = snapshots.latest_restore;
check(checkpoint != null && latest && command, "restore inputs");
const built = [
  requests.action(taskID, actions.respondNative({
    session: pending.session, revision: pending.revision, request: prompt.id,
    response: decline.response as JSONValue, instructions: "Explain instead",
  })),
  requests.action(taskID, actions.stopRole({ session: running.session, revision: running.revision, attempt: command.attempt_id })),
  requests.resetRole(role.reference),
  requests.setChatModel({ taskID: chatID, session: running.session, revision: settings.revision, model: settings.model }),
  requests.promoteChat({ taskID: chatID, session: running.session, revision: 1, project: "/tmp/offline-contract" }),
  requests.taskServers(taskID, running.session),
  requests.stopServer(taskID, running.session, server.reference),
  requests.workspaceRetryInfo(taskID),
  requests.retryWorkspace(taskID, retry.token),
  requests.setTaskExtensions(false),
  requests.attemptSnapshots(taskID, running.session, snapshots.attempt_id),
  requests.attemptDiff(taskID, running.session, snapshots.attempt_id),
  requests.action(taskID, actions.restoreAttempt({
    session: running.session, revision: running.revision, workflow: running.workflow_revision,
    checkpoint, attempt: snapshots.attempt_id,
  })),
  requests.action(taskID, actions.undoWorkspaceRestore({
    session: running.session, revision: running.revision, workflow: running.workflow_revision,
    checkpoint, restore: latest.id,
  })),
  requests.newTask({ who: { kind: "role", id: role.reference.id }, request: "Write the notes" }),
  requests.promoteChat({ taskID: chatID, session: running.session, revision: 1 }),
  requests.workspaceFiles("/tmp/offline-contract"),
  requests.terminalOpen(taskID, running.session, 80, 24),
  requests.terminalRead(taskID, running.session, terminal.id, 0),
  requests.terminalWrite(taskID, running.session, terminal.id, [240,159,154,128]),
  requests.terminalResize(taskID, running.session, terminal.id, 100, 30),
  requests.terminalRestart(taskID, running.session, terminal.id, 80, 24),
  requests.terminalClose(taskID, running.session, terminal.id),
  requests.relocateProject("/tmp/offline-contract", "/tmp/offline-contract-moved"),
  requests.removeProject("/tmp/offline-contract"),
  requests.cancelConnection("codex"),
  requests.startEmpty("/tmp/offline-contract"),
  requests.attemptFileList(taskID, running.session, snapshots.attempt_id),
];
process.stdout.write(JSON.stringify(built.map((r) => r.body)));
