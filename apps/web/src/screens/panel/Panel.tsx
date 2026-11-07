// The panel on the right: the plan and what changed. A changed file opens its
// diff, or the file itself when it is a page, picture, Markdown or patch.
import { useEffect, useState } from "preact/hooks";
import { basename, dirname } from "../../app/format";
import type { AppModel } from "../../app/model";
import { togglePane } from "../../app/pane";
import { previewKind } from "../../app/preview";
import { useStore } from "../../app/store";
import { native } from "../../native/host";
import type { FileChange, TaskPlanData } from "../../native/types";
import { DiffView } from "../../ui/DiffView";
import { FileCounts, FileRow } from "../../ui/FileRow";
import { FilePreview } from "../../ui/FilePreview";
import { RoleTile } from "../../ui/RoleTile";
import { Button, Glyph, Icon, Spinner } from "../../ui/common";
import { showMenu } from "../../ui/menu";

const NO_FILES: readonly FileChange[] = [];

// What the panel's Changes tab shows: the list, a task file, or a role call's file.
export type PanelFile = { readonly path: string } | { readonly call: FileChange } | null;

// The button at the right end of the header opens and closes the panel: on the
// task's header while the panel is closed, on the panel's while it is open, so it
// does not move.
export function PaneButton({ open }: { open: boolean }) {
  return (
    <Button tactile="plain" class={`pane-button${open ? " open" : ""}`} onClick={togglePane}
      tip={open ? "Hide panel, ⌥⌘0" : "Show panel, ⌥⌘0"} aria-label={open ? "Hide Panel" : "Show Panel"}>
      <Glyph kind="panel" size={16} />
    </Button>
  );
}

type Tab = "plan" | "changes";

export function TaskPanel({ model, file, select }: {
  model: AppModel; file: PanelFile; select: (file: PanelFile) => void;
}) {
  const files = useStore(model.store, (s) => s.changes?.files) ?? NO_FILES;
  const root = useStore(model.store, (s) => model.openWorkspacePath(s));
  const [chosen, setChosen] = useState<Tab>("changes");
  // An open file shows Changes.
  const tab = file ? "changes" : chosen;
  const open = file && "path" in file ? files.find((f) => f.display_path === file.path) : undefined;
  let body;
  if (tab === "plan") {
    body = <PlanPanel model={model} />;
  } else if (file && "call" in file) {
    // The call patch is historical; a live workspace preview could show later edits.
    body = <FileDiff file={file.call} root={null} context="Call changes" back={() => select(null)} />;
  } else if (open) {
    body = <FileDiff key={open.display_path} file={open} root={root} back={() => select(null)} />;
  } else {
    body = <ChangesList model={model} root={root} open={(f) => select({ path: f.display_path })} />;
  }
  const tabButton = (title: string, value: Tab, count = 0) => (
    <button type="button" class={`panel-tab${tab === value ? " on" : ""}`} aria-selected={tab === value} role="tab"
      onClick={() => { setChosen(value); select(null); }}>
      <span>{title}</span>
      {count > 0 ? <span class="panel-tab-count">{count}</span> : null}
    </button>
  );
  return (
    <aside class={`panel sheet-screen${file ? " reading" : ""}`} aria-label="Panel">
      <header class="panel-bar" data-tauri-drag-region="deep" role="tablist">
        {tabButton("Plan", "plan")}
        {tabButton("Changes", "changes", files.length)}
        <span class="spacer" />
        <PaneButton open />
      </header>
      {body}
    </aside>
  );
}

function PlanPanel({ model }: { model: AppModel }) {
  const plan = useStore(model.store, (s) => s.taskPlan);
  const request = useStore(model.store, (s) => model.taskRows(s).find((r) => r.id === s.selected)?.request ?? "");
  useEffect(() => model.refreshPlan(), []);
  const goal = plan?.goal ? plan.goal : request;
  const decisions = (plan?.decisions ?? []).map((d) => typeof d === "string" ? { text: d, source_role: null } : d);
  return (
    <div class="panel-scroll plan selectable">
      <div class="panel-label">Goal</div>
      <div class="plan-goal">{goal}</div>
      {plan && plan.items.length > 0 ? (
        <>
          <div class="panel-label">To-do</div>
          {plan.items.map((item) => <PlanItem key={item.id} item={item} />)}
        </>
      ) : null}
      {decisions.length > 0 ? (
        <>
          <div class="panel-label">Decisions</div>
          {decisions.map((decision, index) => (
            <div key={index} class="plan-decision">
              {decision.source_role ? <RoleTile symbol={decision.source_role.symbol} size={18} /> : null}
              <span>{decision.text}</span>
            </div>
          ))}
        </>
      ) : null}
    </div>
  );
}

function PlanItem({ item }: { item: TaskPlanData["items"][number] }) {
  return (
    <div class="plan-item">
      <span class="plan-mark">
        {item.done ? <span class="plan-done"><Icon name="checkmark" size={8} weight={1} /></span>
          : item.running === true ? <Spinner size={10.5} /> : <span class="plan-open" />}
      </span>
      <span class={`plan-text${item.done ? " done" : ""}${item.running === true ? " running" : ""}`}>{item.text}</span>
      {item.role ? <RoleTile symbol={item.role.symbol} size={22} /> : null}
    </div>
  );
}

function ChangesList({ model, root, open }: { model: AppModel; root: string | null; open: (file: FileChange) => void }) {
  const branch = useStore(model.store, (s) => s.workspace?.branch ?? "");
  const changes = useStore(model.store, (s) => s.changes);
  const error = useStore(model.store, (s) => s.changesError);
  return (
    <div class="panel-changes">
      <div class="changes-branch">
        <Glyph kind="branch" size={13} />
        <span class="changes-branch-name">{branch}</span>
        <span class="spacer" />
        <WorkspaceOpenMenu path={root} />
      </div>
      <div class="panel-scroll">
        {/* A failed read keeps the last list and says so in one line; the reason is its tip. */}
        {error ? <div class="changes-note" data-tip={error}><Icon name="triangle" size={11} /> Couldn't refresh</div> : null}
        {changes && !changes.baseline_available ? <div class="changes-note">No saved starting point to compare against.</div> : null}
        {changes && changes.files.length === 0 ? <div class="changes-note">No changed files</div> : null}
        {changes?.files.map((file) => <FileRow key={file.display_path} file={file} open={() => open(file)} />)}
      </div>
    </div>
  );
}

// A page, image, Markdown or patch still in the workspace opens as itself, with
// its diff one word away; everything else opens as its diff.
function FileDiff({ file, root, context, back }: { file: FileChange; root: string | null; context?: string; back: () => void }) {
  const previewable = root !== null && file.status !== "deleted" && previewKind(file.display_path) !== null;
  const [previewing, setPreviewing] = useState(previewable);
  return (
    <div class="file-diff">
      <div class="file-diff-bar">
        <button type="button" class="file-back" onClick={back} aria-label="Back to changes">
          <Icon name="chevronLeft" size={9} weight={1.2} />
          {context ? <span class="fog small">{context}</span> : null}
          <span class="file-name">{basename(file.display_path)}</span>
          <span class="file-folder">{dirname(file.display_path)}</span>
        </button>
        <span class="spacer" />
        {previewable ? (
          <Button tactile="ghost" class="file-mode" onClick={() => setPreviewing(!previewing)}>{previewing ? "Diff" : "Preview"}</Button>
        ) : null}
        <FileCounts file={file} />
      </div>
      {previewing && root !== null ? (
        <div class="file-preview"><FilePreview root={root} path={file.display_path} /></div>
      ) : (
        <div class="panel-scroll diff-scroll">
          {file.patch != null && !file.patch_omitted ? <DiffView patch={file.patch} />
            : <div class="changes-note padded">No preview. The file is binary or too large.</div>}
        </div>
      )}
    </div>
  );
}

function WorkspaceOpenMenu({ path }: { path: string | null }) {
  const open = (using: "finder" | "editor" | "terminal") => { if (path) void native.openPath(path, using); };
  return (
    <Button tactile="ghost" class="open-menu" disabled={path === null} onClick={(event) => showMenu(event, [
      { title: "Finder", run: () => open("finder") },
      { title: "Editor", run: () => open("editor") },
      { title: "Terminal", run: () => open("terminal") },
    ])}>
      <span>Open</span>
      <Icon name="chevronDown" size={7} weight={1.2} />
    </Button>
  );
}
