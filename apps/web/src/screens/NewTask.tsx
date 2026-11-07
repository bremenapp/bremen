// New task: the goal, the team and where it works.
import { useEffect, useLayoutEffect, useRef } from "preact/hooks";
import { AppModel, creationActive, type AppState } from "../app/model";
import { useStore } from "../app/store";
import type { TaskCreation } from "../native/types";
import { Chooser, type ChoiceSection } from "../ui/Chooser";
import { Button, Glyph, Icon, SendButton, Spinner } from "../ui/common";
import { ProductMark } from "../ui/ProductMark";
import { sendsOnReturn } from "../ui/sendsOnReturn";
import { AttachmentChips, autosize, ErrorLine, pasteAttachments, RetryNote } from "./Composer";

function sendable(state: AppState): boolean {
  return state.opened && !state.busy && state.home !== null && state.home.clients.length !== 0
    && (state.project === "" || state.projectInfo?.git != null) && state.newRequest.trim() !== "";
}

export function NewTaskScreen({ model, connect }: { model: AppModel; connect: () => void }) {
  const s = useStore(model.store, (state) => state);
  const field = useRef<HTMLTextAreaElement>(null);
  const send = () => { if (sendable(model.store.state)) model.createTask(() => {}); };
  useEffect(() => {
    model.loadCrews();
    field.current?.focus();
  }, [s.opened]);
  useEffect(() => {
    const element = field.current;
    if (!element) return;
    return sendsOnReturn(element, {
      send: () => {
        model.setNewRequest(element.value);
        send();
      },
    });
  }, [s.creation === null]);
  useLayoutEffect(() => {
    const element = field.current;
    if (element && element.value !== s.newRequest && element.dataset.composing !== "true") element.value = s.newRequest;
    autosize(element, 180);
  }, [s.newRequest, s.creation === null]);
  // A creation's retry offer, once the core has said what a retry keeps.
  useEffect(() => {
    const id = s.creation?.retained_task_id;
    if (id != null) model.loadWorkspaceRetry(id);
  }, [s.creation?.retained_task_id]);

  const teams = model.savedTeams(s);
  const team = s.newChoice ? teams.find((t) => t.reference.id === s.newChoice?.team) : undefined;
  const teamName = team?.config.name ?? "Let Lead choose";
  const teamChoices = (): ChoiceSection[] => [
    { choices: [{ id: "lead", title: "Let Lead choose", selected: s.newChoice === null, lead: true, pick: () => model.setNewChoice(null) }] },
    {
      choices: teams.map((t) => ({
        id: String(t.reference.id), title: t.config.name, selected: s.newChoice?.team === t.reference.id, strong: true,
        pick: () => model.setNewChoice({ team: t.reference.id }),
      })),
    },
  ];
  const folderChoices = (): ChoiceSection[] => [
    {
      choices: [
        { id: "none", title: "No folder", selected: s.project === "", pick: () => model.selectNoFolder() },
        ...(s.home?.projects ?? []).map((path) => ({
          id: path, title: model.projectName(path), selected: s.project === path, pick: () => model.selectProject(path),
        })),
      ],
    },
    { choices: [{ id: "pick", title: "Choose folder…", pick: () => void model.pickFolder() }] },
  ];
  const branches = s.projectInfo?.git?.branches ?? [];
  const branch = (s.base === "" ? branches.find((b) => b.default) : branches.find((b) => b.reference === s.base))?.name ?? "Default branch";
  const branchChoices = (): ChoiceSection[] => [{
    choices: branches.map((b) => ({ id: b.reference, title: b.name, selected: b.name === branch, pick: () => model.setBase(b.reference) })),
  }];

  const retryOffer = (creation: TaskCreation) =>
    creation.retained_task_id != null && s.workspaceRetry?.task === creation.retained_task_id ? s.workspaceRetry.info : null;
  return (
    <div class="new-task sheet-screen">
      <div class="new-task-stack">
        <span class="new-task-mark"><ProductMark fill="var(--brass-fill)" /></span>
        <h1 class="new-task-question">What should we work on?</h1>
        <div class="new-task-column">
          <ErrorLine model={model} />
          {s.creation ? (
            <div class="input-card creation">
              {creationActive(s.creation) ? <Spinner size={12} /> : null}
              <span class="creation-words">
                <span>{s.creation.state === "failed" ? "Couldn't create a worktree" : "Creating a worktree"}</span>
                {retryOffer(s.creation) ? <RetryNote retry={retryOffer(s.creation)!} /> : null}
              </span>
              <span class="spacer" />
              <Button tactile="ghost" class="creation-action" onClick={() => {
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
              }}>{creationActive(s.creation) ? "Stop" : "Try again"}</Button>
            </div>
          ) : (
            <div class="input-card new-task-card" data-attach="new">
              <AttachmentChips items={s.newAttachments} remove={(id) => model.removeAttachment(id, true)} />
              <div class="editor new-task-editor">
                {s.newRequest === "" ? <div class="editor-hint">Describe the goal</div> : null}
                <textarea ref={field} rows={2} aria-label="Describe the goal"
                  onInput={(event) => { autosize(event.currentTarget, 180); model.setNewRequest(event.currentTarget.value); }}
                  onKeyDown={(event) => {
                    if (event.key === "Enter" && event.metaKey && !event.isComposing) {
                      event.preventDefault();
                      model.setNewRequest(event.currentTarget.value);
                      send();
                    }
                  }}
                  onPaste={(event) => pasteAttachments(event, model, true)} />
              </div>
              <div class="message-row">
                <Chooser width={372} sections={teamChoices} label={`Team, ${teamName}`}>
                  <span class="chip"><span class="chip-title strong">{teamName}</span><Icon name="chevronDown" size={8} weight={1.2} /></span>
                </Chooser>
                <span class="new-task-where">
                  <Chooser width={300} sections={folderChoices} tactile="plain" label="Folder">
                    <span class="folder-choice"><Glyph kind="folder" size={13} />
                      <span>{s.project === "" ? "No folder" : model.projectName(s.project)}</span></span>
                  </Chooser>
                  {s.projectInfo?.git ? (
                    <Chooser width={300} filterPrompt="Filter branches" sections={branchChoices} tactile="plain" label="Starting branch">
                      <span class="branch-choice"><span>{branch}</span><Icon name="chevronDown" size={8} weight={1.2} /></span>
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
          {s.home?.clients.length === 0 ? (
            <Button tactile="ghost" class="connect-hint" onClick={connect}>Connect Claude or Codex</Button>
          ) : s.project !== "" && s.projectInfo !== null && s.projectInfo.git === null ? (
            <div class="folder-error">Choose a folder that is a Git repository.</div>
          ) : null}
        </div>
      </div>
    </div>
  );
}
