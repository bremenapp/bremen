// A role's conversation in the center column: the Lead's instructions, what the
// role did, and what it said. Read only: the user talks to the Lead.
import { useEffect, useMemo, useRef, useState } from "preact/hooks";
import {
  canRewind, loadAttemptFiles, missingReason, noAttemptFiles, showsChanges, type AttemptFiles,
} from "../../app/attemptFiles";
import { clock } from "../../app/format";
import type { AppModel } from "../../app/model";
import { useStore, useStoreKeys } from "../../app/store";
import { steps } from "../../app/thread";
import type { ReviewBasis } from "../../app/review";
import type { CommandRecord, FileChange, RunningCommandData as RunningCommand, ThreadRender, TrunkBranch } from "../../native/types";
import { RoleTile } from "../../ui/RoleTile";
import { Button, Icon, IconAction, ProviderMark, Spinner, useNow } from "../../ui/common";
import { FileRow } from "../../ui/FileRow";
import { BlockList } from "./blocks";
import { RowContext, type RowState } from "./context";
import { AuthorRow } from "./rows";

export function RoleConversation({ model, entryID, openFile, back }: {
  model: AppModel; entryID: string; openFile: (file: FileChange, basis: ReviewBasis) => void; back: () => void;
}) {
  useStore(model.store, (s) => s.threadVersion);
  const entry = model.thread.items.find((e) => e.id === entryID);
  const branch = entry && "branch" in entry.value ? entry.value.branch._0 : null;
  if (!entry || !branch) return null;
  return <Conversation model={model} branch={branch} render={entry.render} openFile={openFile} back={back} />;
}

function Conversation({ model, branch, render, openFile, back }: {
  model: AppModel; branch: TrunkBranch; render: ThreadRender; openFile: (file: FileChange, basis: ReviewBasis) => void; back: () => void;
}) {
  const s = useStoreKeys(model.store, ["control", "selected", "connected", "busy", "closing", "workspace", "workspaceRestore"]);
  const control = s.control;
  const files = useAttemptFiles(model, branch.attemptID);
  const [actions, setActions] = useState(true);
  const [opened, setOpened] = useState<ReadonlySet<string>>(new Set());
  const words = useMemo(() => steps(branch.blocks).filter((b) => "prose" in b), [branch.blocks]);
  const commands = render.work.all?.commands ?? [];
  const checkpoint = files.snapshots?.attempt_id === branch.attemptID ? files.snapshots.checkpoint_id : null;
  const rowState: RowState = useMemo(() => ({
    opened,
    toggle: (id) => setOpened((now) => { const next = new Set(now); if (!next.delete(id)) next.add(id); return next; }),
    render,
    doneShown: false,
  }), [opened, render]);
  return (
    <div class="thread">
      <div class="thread-scroll role-scroll">
        <div class="thread-column role-column">
          <Button tactile="ghost" class="role-back" onClick={back} aria-label="Back to Lead">
            <Icon name="chevronLeft" size={9} weight={1.2} />
            <span>Lead</span>
          </Button>
          <div class="role-head">
            <RoleTile symbol={branch.symbol} size={28} working={branch.state === "now"} />
            <span class="role-name">{branch.role}</span>
            <span class="role-model"><ProviderMark provider={branch.provider} size={6} /><span>{branch.model}</span></span>
            <span class="spacer" />
            {model.canRestoreFiles(s) && canRewind(files) && checkpoint != null ? (
              <Button tactile="ghost" class="role-action" tip="Restore files to before this call, including later calls and your edits."
                onClick={() => { model.rewindFiles(branch.attemptID, branch.role, checkpoint); back(); }}>
                Rewind files
              </Button>
            ) : null}
            {control?.running_role?.attempt_id === branch.attemptID ? (
              <IconAction icon="stop" title={`Stop ${branch.role}`} onClick={() => model.action({ kind: "stopRole", attempt: branch.attemptID })} />
            ) : null}
          </div>
          <AuthorRow symbol="compass" name="Lead">
            <div class="role-ask selectable">{branch.title}</div>
          </AuthorRow>
          {render.activity.length > 0 || commands.length > 0 ? (
            <div class="role-actions">
              <button type="button" class="role-actions-toggle" aria-expanded={actions} onClick={() => setActions(!actions)}>
                <span>Actions</span>
                <span class={`role-actions-chevron${actions ? " open" : ""}`}><Icon name="chevronDown" size={8} weight={1.2} /></span>
              </button>
              {actions ? <ActionList render={render} commands={commands} root={s.workspace?.path ?? null}
                running={control?.running_commands?.filter((c) => c.attempt_id === branch.attemptID) ?? []} /> : null}
            </div>
          ) : null}
          {words.length > 0 ? (
            <AuthorRow symbol={branch.symbol} name={branch.role}>
              <RowContext.Provider value={rowState}>
                <BlockList blocks={words} live={branch.state === "now"} />
              </RowContext.Provider>
            </AuthorRow>
          ) : null}
          <AttemptFilesView files={files} open={(file) => {
            const diff = files.diff;
            if (diff) openFile(file, { kind: "call", attempt: diff.attempt_id, role: branch.role, start: diff.start_commit, end: diff.end_commit });
          }} />
        </div>
      </div>
    </div>
  );
}

// What the role did: its steps, then its commands with how long a running one has taken.
function ActionList({ render, commands, root, running }: {
  render: ThreadRender; commands: readonly CommandRecord[]; root: string | null; running: readonly RunningCommand[];
}) {
  // Paths read from the task's folder, and a reply's first line reads as words, not markdown.
  const folder = root ? root.replace(/\/?$/, "/") : null;
  const shown = (line: ThreadRender["activity"][number]) => {
    const text = line.mono ? line.text : line.text.replace(/[*_`]+/g, "");
    return folder ? text.replaceAll(folder, "") : text;
  };
  return (
    <div class="role-action-list">
      {render.activity.map((line) => (
        <div key={line.id} class="role-action-line">
          <span class="role-action-mark"><Icon name="checkmark" size={9} weight={1.2} /></span>
          <span class="role-action-text">
            <span class={line.failed ? "failed" : ""}>{line.verb}</span>{" "}
            <span class={line.mono ? "mono" : ""}>{shown(line)}</span>
          </span>
        </div>
      ))}
      {commands.map((record) => {
        const started = running.find((c) => c.record_id === record.id)?.started_ms;
        return (
          <div key={record.id} class="role-action-line">
            <span class="role-action-mark">
              {record.running ? <Spinner size={11} />
                : <span class={record.failed ? "failed" : ""}><Icon name={record.failed ? "xmark" : "checkmark"} size={9} weight={1.2} /></span>}
            </span>
            <span class="role-action-text selectable">
              {record.running ? "Running" : "Ran"} <span class="mono">{record.command ?? "a command"}</span>
            </span>
            {started != null ? <CommandClock since={started} /> : null}
          </div>
        );
      })}
    </div>
  );
}

function CommandClock({ since }: { since: number }) {
  const now = useNow(1000);
  return <span class="elapsed">{clock(now - since)}</span>;
}

// The call's files load again when its run, the task's session or the workflow moves on.
function useAttemptFiles(model: AppModel, attempt: number): AttemptFiles {
  const [files, setFiles] = useState<AttemptFiles>(noAttemptFiles);
  const latest = useRef(files);
  latest.current = files;
  const key = useStore(model.store, (s) =>
    `${s.selected}:${s.control?.session ?? ""}:${s.control?.running === true}:${s.control?.workflow_revision ?? 0}`);
  useEffect(() => {
    const { selected, control } = model.store.state;
    if (selected === null || !control) return;
    let current = true;
    void loadAttemptFiles(selected, control.session, attempt, latest.current, setFiles, () => current);
    return () => { current = false; };
  }, [attempt, key]);
  return files;
}

function AttemptFilesView({ files, open }: { files: AttemptFiles; open: (file: FileChange) => void }) {
  if (!showsChanges(files)) return null;
  const reason = missingReason(files);
  return (
    <div class="attempt-files">
      {reason !== null ? (
        <div class="changes-note" data-tip={reason}>{files.error === null ? "Changes not recorded" : "Couldn't load changes"}</div>
      ) : files.diff ? (
        <>
          {files.diff.files.length === 0 ? <div class="changes-note">No changed files</div> : null}
          {files.diff.files.map((file) => <FileRow key={file.display_path} file={file} open={() => open(file)} />)}
        </>
      ) : files.loading ? <div class="changes-note">Loading changes…</div> : null}
    </div>
  );
}
