// New task: the goal, who works and where it works. Who and where are
// independent: Auto, a saved team or one saved role, with or without a folder.
import { useEffect, useId, useLayoutEffect, useRef, useState } from "preact/hooks";
import { AppModel, AUTO, checkForAccount, hasWorkingAccount, connectionCheck, connectionProblem, connectionRunning, creationActive, type AppState } from "../app/model";
import { counted } from "../app/format";
import { useStore, useStoreKeys } from "../app/store";
import { connectionProblemTitle } from "../app/text";
import { ConnectionProblemLine, ConnectionRunning } from "../ui/ConnectionProblemLine";
import type { ExecutionSnapshot, ProjectInfoReply, TaskCreation } from "../native/types";
import { showDialog } from "../ui/Modal";
import { Chooser, folderChoice, type ChoiceSection } from "../ui/Chooser";
import { Button, CopyButton, Glyph, Icon, IconAction, ProviderMark, SendButton, Spinner } from "../ui/common";
import { RoleTile } from "../ui/RoleTile";
import { AutoChip, ModelLabel, RoleChip, TeamChip, TeamTile } from "../ui/Who";
import { ProductMark } from "../ui/ProductMark";
import { useMentions } from "../ui/Mentions";
import { composing, composingKey, sendsOnReturn } from "../ui/sendsOnReturn";
import { AttachmentChips, autosize, ErrorLine, pasteAttachments, RetryNote } from "../ui/messageBox";
import { MarkLine } from "../ui/MarkLine";

function sendable(state: AppState): boolean {
  return state.opened && !state.busy && state.home !== null && state.home.clients.length !== 0
    && (state.project === "" || state.projectInfo?.git != null) && state.newRequest.trim() !== "";
}

// floating: the composer alone, without the mark and question, over the task on screen.
export function NewTaskScreen({ model, floating = false }: { model: AppModel; floating?: boolean }) {
  const s = useStore(model.store, (state) => state);
  const field = useRef<HTMLTextAreaElement>(null);
  const send = () => { if (sendable(model.store.state)) model.createTask(() => {}); };
  // @ lists the chosen folder, once it is known to be a repository.
  const mentions = useMentions(model, s.projectInfo?.git ? s.project : null, field, (text) => model.setNewRequest(text), true);
  const mentionsNow = useRef(mentions);
  mentionsNow.current = mentions;
  useEffect(() => {
    model.loadCrews();
    field.current?.focus();
  }, [s.opened]);
  useEffect(() => { field.current?.focus(); }, [s.newTaskAsked]);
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
  const who = s.newChoice;
  const team = who.kind === "team" ? teams.find((t) => t.reference.id === who.id) : undefined;
  const role = who.kind === "role" ? roles.find((r) => r.reference.id === who.id) : undefined;
  const whoName = team?.config.name ?? role?.definition.name ?? "Auto";
  const whoChoices = (): ChoiceSection[] => [
    {
      choices: [{
        id: "auto", title: "Auto", note: "Lead proposes a team for you to approve", plate: true,
        selected: who.kind === "auto", pick: () => { setGlint((n) => n + 1); model.setNewChoice(AUTO); },
      }],
    },
    {
      title: "Teams",
      choices: teams.map((t) => ({
        id: `team-${t.reference.id}`, title: t.config.name, leading: <TeamTile size={22} />, note: teamMembers(t.config),
        selected: who.kind === "team" && who.id === t.reference.id,
        pick: () => model.setNewChoice({ kind: "team", id: t.reference.id }),
      })),
    },
    {
      title: "Roles",
      choices: roles.map((r) => {
        const chosen = r.definition.model;
        return {
          id: `role-${r.reference.id}`, title: r.definition.name, leading: <RoleTile symbol={r.definition.symbol} size={22} />,
          trailing: chosen ? <ModelLabel model={chosen} /> : undefined,
          detail: chosen ? undefined : "No model", enabled: chosen != null && r.definition.effort != null,
          selected: who.kind === "role" && who.id === r.reference.id,
          pick: () => model.setNewChoice({ kind: "role", id: r.reference.id }),
        };
      }),
    },
  ];
  const folderChoices = (): ChoiceSection[] => [
    {
      choices: [
        { id: "none", title: "No folder", selected: s.project === "", pick: () => model.selectNoFolder() },
        ...(s.home?.projects ?? []).map((path) => ({ ...folderChoice(path, model.projectName(path), model.folderMissing(path, s), () => model.selectProject(path)), selected: s.project === path })),
      ],
    },
    { choices: [{ id: "pick", title: "Choose folder…", pick: () => void model.pickFolder() }] },
  ];
  const branches = s.projectInfo?.git?.branches ?? [];
  const branchKnown = (s.base === "" ? branches.find((b) => b.default) : branches.find((b) => b.reference === s.base))?.name;
  const branch = branchKnown ?? "Default branch";
  const uncommitted = s.projectInfo?.git?.uncommitted ?? 0;
  const branchChoices = (): ChoiceSection[] => [{
    choices: branches.map((b) => ({ id: b.reference, title: b.name, selected: b.name === branch, pick: () => model.setBase(b.reference) })),
  }];

  const retryOffer = (creation: TaskCreation) =>
    creation.retained_task_id != null && s.workspaceRetry?.task === creation.retained_task_id ? s.workspaceRetry.info : null;
  return (
    <div class={floating ? "new-task floating" : "new-task sheet-screen"} data-drop-zone>
      <div class="new-task-stack">
        {floating ? null : <>
          <span class="new-task-mark"><ProductMark fill="var(--mark-fill)" /></span>
          <h1 class="new-task-question">What should we work on?</h1>
        </>}
        <div class="new-task-column">
          <ErrorLine model={model} />
          {s.creation ? (
            <div class="input-card creation">
              <span class="creation-words">
                <CreationLine creation={s.creation} />
                {retryOffer(s.creation) ? <RetryNote retry={retryOffer(s.creation)!} /> : null}
              </span>
              <IconAction icon={creationActive(s.creation) ? "stop" : "refresh"} title={creationActive(s.creation) ? "Stop" : "Try again"} onClick={() => {
                const creation = s.creation!;
                if (creationActive(creation)) {
                  model.cancelCreation();
                } else if (retryOffer(creation)) {
                  model.dismissCreation();
                  model.retryWorkspace();
                } else {
                  model.dismissCreation();
                  send();
                }
              }} />
            </div>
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
                {mentions.pills(s.newRequest)}
              </div>
              <div class="message-row">
                <Chooser width={340} sections={whoChoices} label={`Who works, ${whoName}`}>
                  {team ? <TeamChip name={team.config.name} />
                    : role ? <RoleChip symbol={role.definition.symbol} name={role.definition.name} model={role.definition.model ?? null} />
                    : <AutoChip key={glint} glint={glint > 0} />}
                </Chooser>
                <span class="new-task-where">
                  <Chooser width={300} sections={folderChoices} tactile="plain" label="Folder">
                    <span class="folder-choice"><Glyph kind="folder" size={13} />
                      <span>{s.project === "" ? "No folder" : model.projectName(s.project)}</span></span>
                  </Chooser>
                  {s.projectInfo?.git ? (
                    <Chooser width={300} filterPrompt="Filter branches" sections={branchChoices} tactile="plain" label="Starting branch">
                      <span class="branch-choice"><span>{branch}</span><Icon name="chevronDown" size={8} /></span>
                    </Chooser>
                  ) : null}
                </span>
                <span class="spacer" />
                <Button tactile="solid" class="send" disabled={!sendable(s)} aria-label="Send" onClick={send}>
                  <SendButton on={sendable(s)} />
                </Button>
              </div>
            </div>
          )}
          {s.home && !hasWorkingAccount(s.home) ? (
            <ConnectLines model={model} />
          ) : s.project !== "" && s.projectInfo?.setup ? (
            <FolderSetup model={model} path={s.project} setup={s.projectInfo.setup} busy={s.busy} />
          ) : s.project !== "" && !s.creation && uncommitted > 0 ? (
            <UncommittedNote files={uncommitted} branch={branchKnown ?? null} />
          ) : null}
        </div>
      </div>
    </div>
  );
}

// The CLIs Settings lists, in its order.
const CLIS = ["claude", "codex"];

// Product decision: until one account works, New task lists each CLI under
// the box with the one thing it needs: Connect, its check under way, or its
// problem with the fix to copy. A first run starts here without a trip to
// Settings, which stays the place for accounts.
function ConnectLines({ model }: { model: AppModel }) {
  const s = useStoreKeys(model.store, ["home", "busy", "connectionAsked"]);
  const infos = CLIS.flatMap((provider) => s.home?.connections?.find((c) => c.provider === provider) ?? []);
  return (
    <div class="connect-lines">
      {infos.map((info) => {
        const client = s.home?.clients.find((c) => c.provider === info.provider) ?? null;
        const check = checkForAccount(connectionCheck(s.home, info.provider), client);
        const problem = connectionProblem(s, info.provider, client);
        const connect = () => model.beginConnection(info.provider, client?.account ?? undefined);
        return (
          <div key={info.provider} class="connect-line">
            <ProviderMark provider={info.usage_provider} size={7} />
            <span class="connect-name">{info.cli_name}</span>
            {check && connectionRunning(check) ? <ConnectionRunning model={model} check={check} /> : problem ? (
              <ConnectionProblemLine problem={problem} title={connectionProblemTitle(problem.failure, info.cli_name)} check={connect} disabled={s.busy} />
            ) : (
              <Button tactile="ghost" class="settings-action" disabled={s.busy} onClick={connect}>Connect</Button>
            )}
          </div>
        );
      })}
    </div>
  );
}

// Product decision: a Git folder with uncommitted changes says, under the box,
// that they stay behind: the task's worktree starts from the branch's last
// commit. Quiet and informational; nothing blocks sending.
function UncommittedNote({ files, branch }: { files: number; branch: string | null }) {
  return (
    <div class="folder-setup uncommitted-note" role="note">
      <span><Icon name="doc" size={12} />{`${counted(files, "uncommitted file")} ${files === 1 ? "stays" : "stay"} in your folder. The task starts from ${branch ? `${branch}'s` : "the"} last commit.`}</span>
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
  const name = model.projectName(path);
  if (setup.kind === "nested") {
    return (
      <div class="folder-setup">
        <span>{name} is inside {model.projectName(setup.root)}</span>
        <Button tactile="ghost" class="card-button small" onClick={() => model.selectProject(setup.root)}>Use {model.projectName(setup.root)}</Button>
      </div>
    );
  }
  const holds = setup.files === 0 ? "Makes an empty first commit."
    : `Commits ${count.format(setup.files)} ${setup.files === 1 ? "file" : "files"} (${size(setup.bytes)}). .env files stay out.`;
  const start = () => void showDialog({
    title: `Set up Git in ${name}?`, message: holds,
    buttons: [
      { id: "cancel", label: "Cancel", kind: "secondary", role: "cancel" },
      { id: "go", label: "Set up Git", kind: "primary", role: "default" },
    ],
  }).then((choice) => { if (choice === "go") model.setUpGit(path); });
  return (
    <div class="folder-setup">
      <span>{name} isn't a Git repository</span>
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

// The steps of a worktree creation, as the core reports them.
// In order: the words while it runs, then the words when it fails there.
const STAGES = {
  prepare: ["Preparing the branch", "Couldn't prepare the branch"],
  checkout: ["Writing files", "Couldn't write the files"],
  start_lead: ["Starting Lead", "Couldn't start Lead"],
} as const;
const ORDER = Object.keys(STAGES) as (keyof typeof STAGES)[];

// Product decision: a creation is one line, three short segments for its steps
// and the step in words, with Git's percent while it writes files. A failure is
// a Mark Line named by the step that failed, Git's own message as its words.
function CreationLine({ creation }: { creation: TaskCreation }) {
  const id = useId();
  const stage = creation.progress?.stage ?? "prepare";
  if (creation.state === "failed") {
    const said = creation.git_error ?? creation.error ?? "";
    return (
      <MarkLine title={STAGES[stage][1]} text={said}>
        {said ? <CopyButton text={() => said} tip="Copy error" /> : null}
      </MarkLine>
    );
  }
  const percent = stage === "checkout" ? creation.progress?.percent ?? null : null;
  const at = ORDER.indexOf(stage);
  const words = creation.state === "stopping" ? "Stopping" : `${STAGES[stage][0]}${percent !== null ? ` ${percent}%` : ""}`;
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
