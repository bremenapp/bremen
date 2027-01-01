// New task: the goal, who works and where it works. Who and where are
// independent: Auto, a saved team or one saved role, with or without a folder.
// Under the box, Since you left lists finishes not yet seen, tasks waiting on
// the user and failures; a folder with no tasks yet offers small first tries.
import { useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from "preact/hooks";
import { canStopCreation, creationActive } from "../app/creation";
import { AppModel, unreadFinish, AUTO, checkForAccount, signInFor, workingAccount, connectionCheck, connectionProblem, connectionRunning, type AppState } from "../app/model";
import { useStore, useStoreKeys } from "../app/store";
import { CREATION_STAGES, connectionProblemTitle, creationFailureTitle, creationStage, type CreationStage } from "../app/text";
import { ConnectionProblemLine, ConnectionRunning, SignInLine } from "../ui/ConnectionProblemLine";
import type { ExecutionSnapshot, ProjectInfoReply, TaskCreation, TaskRecap, TaskRow } from "../native/types";
import { call } from "../native/host";
import { requests } from "../native/requests";
import { showDialog } from "../ui/Modal";
import { Chooser, folderChoice, openNext, type ChoiceSection } from "../ui/Chooser";
import { Button, CopyButton, Glyph, Icon, IconAction, ProblemMark, ProviderMark, PullRequestGlyph, SendButton, Spinner, TurnDot } from "../ui/common";
import { RoleMark, RoleTile } from "../ui/RoleTile";
import { AutoChip, ModelLabel, RoleChip, TeamChip } from "../ui/Who";
import { day, stamp } from "../app/format";
import { failedLine, resultParts, rowTitle, statusLabel } from "../app/text";
import { useMentions } from "../ui/Mentions";
import { composing, composingKey, sendsOnReturn } from "../ui/sendsOnReturn";
import { AttachmentChips, autosize, ErrorLine, pasteAttachments, RetryNote } from "../ui/messageBox";
import { MarkLine } from "../ui/MarkLine";

// The button and Return use the same readiness check.
function whyNotSend(model: AppModel, state: AppState, limit = model.requestLimitError(state)): string | undefined {
  if (limit) return limit;
  if (state.importing.includes("new")) return "Waiting for attachments";
  const app = model.whyNot(state);
  if (app) return app;
  if (state.home === null || state.home.clients.length === 0) return "Connect Claude Code or Codex in Settings first";
  if (!model.whoChoice(state)) return state.crewLoadFailed ? "Reload teams and roles or choose Auto" : "Loading teams and roles";
  if (state.project !== "" && state.projectInfo?.git == null) return "Choose a Git repository";
  if (model.missingBase(state)) return "Choose another starting branch";
  return state.newRequest.trim() === "" ? "Write the task first" : undefined;
}

// floating: the composer alone, without the mark and question, over the task on screen.
export function NewTaskScreen({ model, floating = false }: { model: AppModel; floating?: boolean }) {
  const s = useStore(model.store, (state) => state);
  const field = useRef<HTMLTextAreaElement>(null);
  const limit = model.requestLimitError(s);
  const blocked = whyNotSend(model, s, limit);
  const send = () => { if (!whyNotSend(model, model.store.state)) model.createTask(() => {}); };
  // @ lists the chosen folder, once it is known to be a repository.
  const mentions = useMentions(model, s.projectInfo?.git ? s.project : null, field, s.newRequest, (text) => model.setNewRequest(text), true);
  const mentionsNow = useRef(mentions);
  mentionsNow.current = mentions;
  useEffect(() => {
    model.loadCrews();
    field.current?.focus();
  }, [s.opened]);
  useLayoutEffect(() => { field.current?.focus(); }, [s.newTaskAsked, s.creation === null]);
  useEffect(() => {
    const element = field.current;
    if (!element) return;
    return sendsOnReturn(element, () => {
      model.setNewRequest(element.value);
      send();
    }, () => mentionsNow.current.open());
  }, [s.creation === null]);
  useLayoutEffect(() => {
    const element = field.current;
    if (element && element.value !== s.newRequest && !composing(element)) element.value = s.newRequest;
    autosize(element, 180);
  }, [s.newRequest, s.creation === null]);
  // A creation's retry offer, once the core has said what a retry keeps.
  useEffect(() => {
    const id = s.creation?.retained_task_id;
    if (id != null) model.loadWorkspaceRetry(id);
  }, [s.creation?.retained_task_id]);

  // The glint passes when the user picks Auto, not when the screen opens.
  const [glint, setGlint] = useState(0);
  const teams = model.savedTeams(s);
  const roles = model.roleList(s);
  const who = model.whoChoice(s);
  const team = who?.kind === "team" ? teams.find((t) => t.reference.id === who.id) : undefined;
  const role = who?.kind === "role" ? roles.find((r) => r.reference.id === who.id) : undefined;
  const whoName = team?.config.name ?? role?.definition.name ?? (who ? "Auto" : s.crewLoadFailed ? "Selection unavailable" : "Loading selection…");
  // The folder's remembered team reads "Last used in" in the list, other
  // teams the day they were saved (E07), or their roles when that is unknown.
  const remembered = s.project === "" ? null : s.home?.project_preferences[s.project]?.who ?? null;
  const roleChoices = (): ChoiceSection[] => [
    {
      title: "One role",
      choices: roles.map((r) => {
        const chosen = r.definition.model;
        return {
          id: `role-${r.reference.id}`, title: r.definition.name, leading: <RoleTile symbol={r.definition.symbol} size={22} />,
          trailing: chosen ? <ModelLabel model={chosen} /> : undefined,
          detail: chosen ? undefined : "No model", enabled: chosen != null && r.definition.effort != null,
          selected: who?.kind === "role" && who.id === r.reference.id,
          pick: () => model.setNewChoice({ kind: "role", id: r.reference.id }),
        };
      }),
    },
  ];
  // Product decision: Auto, then saved teams, then One role…, which opens the
  // roles in the list's place; Manage teams goes to Teams.
  const whoChoices = (): ChoiceSection[] => [
    {
      choices: [{
        id: "auto", title: "Auto", note: "Lead proposes a team for each task", plate: true,
        selected: who?.kind === "auto", pick: () => { setGlint((n) => n + 1); model.setNewChoice(AUTO); },
      }],
    },
    ...(s.crewLoadFailed ? [{ choices: [{ id: "reload", title: "Reload teams and roles", pick: () => model.loadCrews() }] }] : []),
    ...(teams.length > 0 ? [{
      title: "Saved teams",
      choices: teams.map((t) => ({
        id: `team-${t.reference.id}`, title: t.config.name, leading: <Glyph kind="people" size={13} />,
        note: remembered?.kind === "team" && remembered.id === t.reference.id ? `Last used in ${model.projectName(s.project)}`
          : t.saved_ms != null ? `Saved ${day(t.saved_ms)}` : teamMembers(t.config),
        selected: who?.kind === "team" && who.id === t.reference.id,
        pick: () => model.setNewChoice({ kind: "team", id: t.reference.id }),
      })),
    }] : []),
    ...(roles.length > 0 ? [{
      choices: [{
        id: "roles", title: role ? `${role.definition.name} alone…` : "One role…", leading: <Glyph kind="person" size={13} />,
        note: `${roles.slice(0, 3).map((r) => r.definition.name).join(", ")}${roles.length > 3 ? "…" : ""} on its own`,
        selected: who?.kind === "role",
        pick: () => openNext({ width: 340, sections: roleChoices(), filterPrompt: "Find a role" }),
      }],
    }] : []),
    { choices: [{ id: "manage", title: "Manage teams", leading: <Icon name="gear" size={12} />, pick: () => model.setScreen("teams") }] },
  ];
  const folderChoices = (): ChoiceSection[] => [
    {
      choices: [
        { id: "none", title: "No folder", selected: s.project === "", pick: () => model.selectNoFolder() },
        ...(s.home?.projects ?? []).map((path) => ({ ...folderChoice(path, model.projectName(path), model.folderMissing(path, s), () => model.selectProject(path), () => void model.locateProject(path)), selected: s.project === path })),
      ],
    },
    { choices: [{ id: "pick", title: "Choose folder…", pick: () => void model.pickFolder() }] },
  ];
  const branches = s.projectInfo?.git?.branches ?? [];
  const selected = model.startingBranch(s);
  const branch = selected?.name ?? (s.base ? "Choose branch" : "Default branch");
  const branchChoices = (): ChoiceSection[] => [{
    choices: branches.map((b) => ({ id: b.reference, title: b.name, selected: b === selected, pick: () => model.setBase(b.reference) })),
  }];

  const creation = s.creation;
  return (
    <div class={floating ? "new-task floating" : "new-task sheet-screen"} data-drop-zone>
      <div class="new-task-stack">
        <div class="new-task-column">
          {floating ? null : <h1 class="new-task-question">New task</h1>}
          <ErrorLine model={model} retry={s.projectError ? () => model.selectProject(s.project, false) : undefined} />
          {creation ? (
            <CreationCard model={model} creation={creation} state={s} blocked={blocked} send={send} />
          ) : (
            <div class="input-card new-task-card" data-attach="new">
              {mentions.list}
              <AttachmentChips items={s.newAttachments} remove={(id) => model.removeNewAttachment(id)} />
              <div class="editor new-task-editor">
                {s.newRequest === "" ? <div class="editor-hint">Describe the goal</div> : null}
                <textarea ref={field} rows={2} aria-label="Describe the goal"
                  onInput={(event) => {
                    autosize(event.currentTarget, 180);
                    model.setNewRequest(event.currentTarget.value);
                    mentions.update();
                  }}
                  onKeyUp={mentions.keyup}
                  onClick={mentions.update}
                  onBlur={mentions.close}
                  onKeyDown={(event) => {
                    if (mentions.keydown(event)) return;
                    if (event.key === "Enter" && event.metaKey && !composingKey(event)) {
                      event.preventDefault();
                      model.setNewRequest(event.currentTarget.value);
                      send();
                    }
                  }}
                  onPaste={(event) => pasteAttachments(event, model, "new")} />
                {mentions.pills}
              </div>
              <div class="message-row">
                <Chooser width={340} sections={whoChoices} label={`Who works, ${whoName}`}>
                  {!who ? <span>{whoName}</span> : team ? <TeamChip name={team.config.name} />
                    : role ? <RoleChip symbol={role.definition.symbol} name={role.definition.name} model={role.definition.model ?? null} />
                    : <AutoChip key={glint} glint={glint > 0} />}
                </Chooser>
                <span class="new-task-where">
                  <Chooser width={300} sections={folderChoices} tactile="plain" label={`Folder, ${model.projectName(s.project)}`}>
                    {/* A chosen folder that is gone shows the sidebar's red folder; the list offers Locate. */}
                    <span class={`folder-choice${s.project !== "" && model.folderMissing(s.project, s) ? " missing" : ""}`}><Glyph kind="folder" size={13} />
                      <span>{model.projectName(s.project)}</span></span>
                  </Chooser>
                  {s.projectInfo?.git ? (
                    <Chooser width={300} filterPrompt="Filter branches" sections={branchChoices} tactile="plain" label={`Starting branch, ${branch}`}>
                      <span class="branch-choice"><span>{branch}</span><Icon name="chevronDown" size={8} /></span>
                    </Chooser>
                  ) : null}
                </span>
                <span class="spacer" />
                <Button tactile="solid" class="send" disabled={!!blocked} why={blocked} aria-label="Send" onClick={send}>
                  <SendButton on={!blocked} />
                </Button>
              </div>
            </div>
          )}
          {!s.creation && limit && <div class="folder-setup" role="alert">{limit}</div>}
          {!s.creation && model.missingBase(s) && (
            <div class="folder-setup" role="alert">
              <span>Starting branch {s.base} is no longer available. Choose another branch.</span>
            </div>
          )}
          {s.home && !s.home.clients.some(workingAccount) ? (
            <ConnectLines model={model} />
          ) : s.project !== "" && s.projectInfo?.setup ? (
            <FolderSetup model={model} path={s.project} setup={s.projectInfo.setup} busy={s.busy} />
          ) : null}
          {floating || s.creation ? null : <HomeBelow model={model} />}
        </div>
      </div>
    </div>
  );
}

// Product decision: a folder with no tasks yet offers three small first tries
// that fill the box; otherwise Since you left lists, newest first, finishes
// not yet seen, tasks waiting on the user and failures, each opening its task.
// A row says what happened from the task's records (E14): the PR, the tests
// and Review's fixes; the question and who asks; the role that failed. The
// marks of the roles that worked sit under the time.
type RecentTask = Pick<TaskRow, "id" | "request" | "title" | "status" | "last_activity_ms"> &
  Partial<Pick<TaskRow, "alone" | "pull_requests">>;

// Each lookup belongs to one Home snapshot. Retry only the failed read,
// keeping the fallback visible until its replacement arrives.
function useHomeRead<T>(home: AppState["home"], needed: boolean, read: () => Promise<T>) {
  const [result, setResult] = useState<{ home: AppState["home"]; value?: T; failed: boolean; attempt: number }>();
  const [attempt, retry] = useState(0);
  useEffect(() => {
    if (!needed) return;
    let live = true;
    read().then(
      value => { if (live) setResult({ home, value, failed: false, attempt }); },
      () => { if (live) setResult(last => ({ home, value: last?.value, failed: true, attempt })); },
    );
    return () => { live = false; };
  }, [home, needed, attempt]);
  const current = needed && result?.home === home ? result : undefined;
  return {
    value: result?.value, pending: needed && !current,
    retry: current?.failed ? () => retry(current.attempt + 1) : null,
    retrying: current?.failed && current.attempt !== attempt,
  };
}

function HomeBelow({ model }: { model: AppModel }) {
  const { home, project, seen, older } = useStoreKeys(model.store, ["home", "project", "seen", "older"]);
  const empty = useStore(model.store, s => !s.newRequest && !s.newAttachments.length && !s.importing.includes("new"));
  const rows = home?.tasks ?? [];
  const before = home?.next_before;
  const missing = !!home && !!project && !rows.some(row => row.project === project)
    && !older.rows.some(row => row.project === project);
  const folders = useHomeRead(home, missing && before != null, async () =>
    new Set(Object.values(await call(requests.taskFolders(before!)))));
  const firstTries = missing && (before == null || (!folders.pending && !folders.retry && folders.value && !folders.value.has(project)));
  const candidates = useMemo(() => before == null || !home ? [] : home.notification_tasks.filter(t =>
    t.id < before && (t.status?.attention || t.status?.kind === "done")), [home, before]);
  const activity = useHomeRead(home, !firstTries && !folders.pending && candidates.length > 0,
    () => call(requests.taskActivity(candidates.map(t => t.id))));
  useLayoutEffect(() => {
    if (activity.value && older.rows.length) model.syncOlderActivity(activity.value);
  }, [model, older.rows, activity.value]);
  const loaded = useMemo(() => new Map(older.rows.map(row => [row.id, row])), [older.rows]);
  const earlier: RecentTask[] = candidates.map(t => {
    const row = loaded.get(t.id);
    return {
      ...t, title: t.title ?? null, status: t.status ?? null,
      alone: row?.alone, pull_requests: row?.pull_requests,
      last_activity_ms: Math.max(activity.value?.[t.id] ?? 0, row?.last_activity_ms ?? 0) || null,
    };
  });
  const kind = (row: RecentTask) => row.status?.attention === "turn" ? "turn"
    : row.status?.attention === "error" ? "failed"
      : unreadFinish(row, seen) ? "done" : null;
  // Use the current candidates and read marks even while their times refresh.
  const listed = firstTries || (folders.pending && !folders.value) ? [] : [...rows, ...earlier].filter((row) => kind(row) !== null)
    .sort((a, b) => (b.last_activity_ms ?? 0) - (a.last_activity_ms ?? 0)).slice(0, SINCE_SHOWN);
  const recaps = useRecaps(listed, !folders.pending && !activity.pending);
  if (firstTries) {
    if (!empty) return null;
    return (
      <div class="home-list">
        <div class="home-list-head">Small ones are a good first try</div>
        <div class="home-card">
          {FIRST_TRIES.map(([text, kind], i) => (
            <button key={text} type="button" class="tactile row home-try" onClick={() => { model.setNewRequest(text); focusGoal(); }}>
              <span class="home-try-number">{i + 1}</span>
              <span class="home-try-text">{text}</span>
              <span class="home-try-kind">{kind}</span>
            </button>
          ))}
        </div>
      </div>
    );
  }
  if (!listed.length && !folders.retry && !activity.retry) return null;
  const counts = (["done", "turn", "failed"] as const).map((k) => [k, listed.filter((row) => kind(row) === k).length] as const)
    .filter(([, n]) => n > 0).map(([k, n]) => `${n} ${k === "turn" ? "your turn" : k}`).join(" · ");
  return (
    <div class="home-list">
      {folders.retry ? <div class="home-list-head" role="status">Couldn’t check this folder for older tasks.
        <Button tactile="ghost" disabled={folders.retrying} onClick={folders.retry}>Try again</Button></div> : null}
      {activity.retry ? <div class="home-list-head" role="status">Recent activity may be incomplete.
        <Button tactile="ghost" disabled={activity.retrying} onClick={activity.retry}>Try again</Button></div> : null}
      {listed.length > 0 && <div class="home-list-head">Since you left<span class="home-list-counts">{counts}</span></div>}
      {listed.length > 0 && <div class="home-card">
        {listed.map((row) => {
          const k = kind(row);
          const recap = recaps.get(row.id) ?? null;
          const pr = row.pull_requests?.at(-1);
          return (
            <button key={row.id} type="button" class="tactile row home-since" onClick={() => model.openListedTask(row.id)}>
              <span class="home-since-mark">{k === "turn" ? <TurnDot /> : k === "failed" ? <ProblemMark size={10} /> : null}</span>
              <span class="home-since-words">
                <span class="home-since-title">{rowTitle(row)}</span>
                <span class="home-since-summary">
                  {pr && k === "done" && (recap?.pull_request ?? pr.number) === pr.number ? <PullRequestGlyph state={pr.state ?? null} size={10} /> : null}{sinceSummary(row, k, recap)}
                </span>
              </span>
              <span class="home-since-side">
                <span class="home-since-time">{row.last_activity_ms != null ? stamp(row.last_activity_ms) : ""}</span>
                {recap && recap.roles.length > 0 ? (
                  <span class="home-since-roles">
                    {recap.roles.map((role) => <RoleMark key={role.id} symbol={role.symbol} size={11} />)}
                  </span>
                ) : null}
              </span>
            </button>
          );
        })}
      </div>}
    </div>
  );
}
// Product decision: at most five rows; the sidebar holds the rest.
const SINCE_SHOWN = 5;

// Keep at most one batch of five. A different order does not invalidate
// a task, but changed activity or status must hide its old recap immediately.
function useRecaps(listed: readonly RecentTask[], ready: boolean): ReadonlyMap<number, TaskRecap> {
  const [saved, setSaved] = useState(new Map<string, TaskRecap>());
  const versions = new Map(listed.map(row => [row.id, JSON.stringify([
    row.id, row.last_activity_ms, row.status, row.alone, row.pull_requests?.at(-1)?.number,
  ])]));
  const visible = new Map<number, TaskRecap>();
  const missing: number[] = [];
  for (const [id, version] of versions) {
    const recap = saved.get(version);
    if (recap) visible.set(id, recap);
    else missing.push(id);
  }
  const key = JSON.stringify([...versions.values()].sort());
  // A refresh can temporarily unset ready without changing the batch.
  const pending = useRef<Promise<readonly TaskRecap[]> | null>(null);
  useEffect(() => () => { pending.current = null; }, [key]);
  useEffect(() => {
    if (!ready || !missing.length || pending.current) return;
    const request = call(requests.taskRecaps(missing));
    pending.current = request;
    request.then(list => {
      if (pending.current !== request) return;
      const next = new Map<string, TaskRecap>();
      for (const recap of [...visible.values(), ...list]) {
        const version = versions.get(recap.task_id);
        if (version) next.set(version, recap);
      }
      setSaved(next);
    }, () => {}).finally(() => {
      if (pending.current === request) pending.current = null;
    });
  }, [key, ready]);
  return visible;
}

// A Since you left row's line: what the records say, else the status.
function sinceSummary(row: RecentTask, kind: "done" | "turn" | "failed" | null, recap: TaskRecap | null): string {
  if (kind === "done") {
    const parts = resultParts(recap?.pull_request ?? row.pull_requests?.at(-1)?.number ?? null, recap);
    if (parts.length > 0) return parts.join(" · ");
  }
  if (kind === "turn" && row.status?.reason === "question" && row.status.detail) {
    // Null means a team. Undefined means we have not learned who asked.
    const role = recap ? recap.alone : row.alone;
    return role === undefined ? row.status.detail : `${role?.name ?? "Lead"}: ${row.status.detail}`;
  }
  const failed = kind === "failed" && recap ? failedLine(recap) : null;
  if (failed) return failed;
  return statusLabel(row.status);
}
const FIRST_TRIES: readonly (readonly [string, string])[] = [
  ["Explain how this repository is organized", "no files change"],
  ["Find one failing test and fix it", "small fix"],
  ["Update the README to match the current code", "docs"],
];
function focusGoal(): void {
  document.querySelector<HTMLTextAreaElement>(".new-task-editor textarea")?.focus();
}

// Product decision: until one account works, New task lists each CLI under
// the box with the one thing it needs: Connect, its check under way, or its
// problem with the fix to copy. A launch with no saved account opens
// Subscriptions instead (the first run); these lines serve one that left it.
function ConnectLines({ model }: { model: AppModel }) {
  const s = useStoreKeys(model.store, ["home", "busy", "connectionAsked"]);
  const infos = s.home?.connections ?? [];
  return (
    <div class="connect-lines">
      {infos.map((info) => {
        const client = s.home?.clients.find((c) => c.provider === info.provider) ?? null;
        const check = checkForAccount(connectionCheck(s.home, info.provider), client);
        const problem = connectionProblem(s, info.provider, client);
        const signIn = signInFor(s.home, info.provider, client);
        const connect = () => model.connect(info.provider, client?.account ?? undefined);
        const action = info.cli?.installing ? "Installing…" : info.cli?.failure ? "Try again" : "Connect";
        return (
          <div key={info.provider} class="connect-line">
            <ProviderMark provider={info.usage_provider} size={7} />
            <span class="connect-name">{info.display_name}</span>
            {signIn ? <SignInLine model={model} progress={signIn} disabled={s.busy} />
              : check && connectionRunning(check) ? <ConnectionRunning model={model} check={check} /> : problem ? (
              <ConnectionProblemLine problem={problem} title={connectionProblemTitle(problem.failure, info.cli_name)} check={connect}
                signIn={() => model.signIn(info.provider, client?.account ?? undefined)} disabled={s.busy} />
            ) : (
              <Button tactile="ghost" class="settings-action" disabled={s.busy || !!info.cli?.installing} aria-label={`${action} ${info.display_name}`} onClick={connect}>{action}</Button>
            )}
          </div>
        );
      })}
    </div>
  );
}

type Setup = NonNullable<ProjectInfoReply["setup"]>;

const count = new Intl.NumberFormat("en-US");
function size(bytes: number): string {
  const units = ["bytes", "KB", "MB", "GB", "TB"];
  let value = bytes;
  let unit = 0;
  while (value >= 1000 && unit < units.length - 1) { value /= 1000; unit += 1; }
  return unit === 0 ? `${bytes} bytes` : `${value < 10 ? value.toFixed(1) : Math.round(value)} ${units[unit]}`;
}

// A plain folder becomes a repository after one confirmed first commit; a
// folder inside a repository points to that repository instead. Send is off
// until then, so the action is a button rather than a quiet link.
function FolderSetup({ model, path, setup, busy }: { model: AppModel; path: string; setup: Setup; busy: boolean }) {
  if (setup.kind === "nested") {
    const root = model.projectName(setup.root);
    return (
      <div class="folder-setup">
        <span>Inside {root}</span>
        <Button tactile="ghost" class="card-button small" onClick={() => model.selectProject(setup.root)}>Use {root}</Button>
      </div>
    );
  }
  const name = model.projectName(path);
  const holds = setup.files === 0 ? "Makes an empty first commit."
    : `Commits ${count.format(setup.files)} ${setup.files === 1 ? "file" : "files"} (${size(setup.bytes)}). .env files stay out.`;
  const start = () => void showDialog({
    title: `Set up Git in ${name}?`, message: holds,
    buttons: [
      { id: "cancel", label: "Cancel", kind: "secondary", role: "cancel" },
      { id: "go", label: "Set up Git", kind: "primary", role: "default" },
    ],
  }).then((choice) => { if (choice === "go") model.setUpGit(path, setup.token); });
  return (
    <div class="folder-setup">
      <span>Not a Git repository</span>
      <Button tactile="ghost" class="card-button small" disabled={busy} onClick={start}>
        {busy ? <Spinner size={10} /> : null}Set up Git
      </Button>
    </div>
  );
}

// A team's members besides the Lead, in one line the chooser cuts short.
function teamMembers(config: ExecutionSnapshot["config"]): string {
  return config.roles.filter((member) => member.id !== config.orchestrator).map((member) => member.name).join(", ");
}

const ORDER = Object.keys(CREATION_STAGES) as CreationStage[];

// A saved task can only be opened or retried in place. A failed request
// without a task still belongs to the editor.
function CreationCard({ model, creation, state, blocked, send }: {
  model: AppModel; creation: TaskCreation; state: AppState; blocked?: string; send: () => void;
}) {
  const id = creation.retained_task_id;
  let details;
  let actions;
  if (creationActive(creation)) {
    actions = <IconAction icon="stop" title="Stop" disabled={state.busy || !canStopCreation(creation)}
      onClick={() => model.cancelCreation(creation.operation_id)} />;
  } else if (id == null) {
    actions = <>
      <Button tactile="ghost" disabled={state.busy} onClick={() => model.dismissCreation()}>Edit draft</Button>
      <IconAction icon="refresh" title="Try again" disabled={!!blocked} why={blocked}
        onClick={() => { model.dismissCreation(); send(); }} />
    </>;
  } else {
    const offer = state.workspaceRetries.get(id);
    let retry;
    if (offer === undefined) {
      retry = <Spinner size={12} />;
    } else if (offer && "error" in offer) {
      details = <span role="alert">{offer.error}</span>;
      retry = <Button tactile="ghost" onClick={() => void model.loadWorkspaceRetry(id)}>Reload details</Button>;
    } else if (offer) {
      details = <RetryNote retry={offer} />;
      retry = <IconAction icon="refresh" title="Try again" disabled={state.busy} onClick={() => model.retryWorkspace(id, offer.token)} />;
    }
    actions = <>
      <Button tactile="ghost" disabled={state.busy} onClick={() => model.openSavedCreation(id)}>Open saved task</Button>
      {retry}
    </>;
  }
  return (
    <div class="input-card creation">
      <span class="creation-words"><CreationLine creation={creation} />{details}</span>
      {actions}
    </div>
  );
}

// Product decision: a creation is one line, three short segments for its steps
// and the step in words, with Git's percent while it writes files. A failure is
// a Mark Line named by the step that failed, Git's own message as its words;
// on a full disk it is named by the disk, and only Git's lines follow.
// VoiceOver hears each step and the failure through the model's announcements.
function CreationLine({ creation }: { creation: TaskCreation }) {
  const id = useId();
  const stage = creationStage(creation);
  if (creation.state === "cancelled") return <span role="status">Checkout stopped. Your task is saved.</span>;
  if (creation.state === "failed") {
    const full = creation.git_failure === "disk_full";
    const said = creation.git_error ?? (full ? "" : creation.error ?? "");
    return (
      <MarkLine title={creationFailureTitle(creation)} text={said}>
        {said ? <CopyButton text={() => said} tip="Copy error" /> : null}
      </MarkLine>
    );
  }
  const percent = stage === "checkout" ? creation.progress?.percent ?? null : null;
  const at = ORDER.indexOf(stage);
  const words = creation.state === "stopping" ? "Stopping" : `${CREATION_STAGES[stage][0]}${percent !== null ? ` ${percent}%` : ""}`;
  return (
    <span class="creation-line">
      <span class="creation-steps" role="progressbar" aria-labelledby={id} aria-valuenow={percent ?? undefined}>
        {ORDER.map((step, i) => (
          <span key={step} class={`creation-step${i < at ? " done" : i === at && creationActive(creation) ? " now" : ""}`}>
            {i === at && percent !== null ? <i style={{ width: `${percent}%` }} /> : null}
          </span>
        ))}
      </span>
      <span id={id}>{words}</span>
    </span>
  );
}
