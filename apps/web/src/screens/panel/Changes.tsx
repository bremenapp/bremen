// The panel's Changes tab: the task's changed files, or one role's, and a
// file's diff or the file itself when it is a page, picture, Markdown or patch.
// "Changed by" narrows the list to the files a role's calls changed; such a
// file opens as that role's latest call changed it, its hunks marked with the
// role. Under All, a task file's hunks and comment box name the role whose
// calls wrote its lines, read from the host when the file opens. A workspace
// file the conversation named opens as its text.
//
// The tab asks the host for each ended writing call's files once per task
// view, when Changes first shows, to know which roles changed what.
import type { ComponentChildren } from "preact";
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "preact/hooks";
import { loadAttemptFiles, missingReason } from "../../app/attemptFiles";
import { basename, dirname } from "../../app/format";
import type { PanelFile } from "../../app/pane";
import { previewKind } from "../../app/preview";
import type { ReviewBasis } from "../../app/review";
import { useStore } from "../../app/store";
import type { TaskView } from "../../app/taskView";
import { roleFiles, teamRoles, type RoleFile, type TeamRole } from "../../app/teamRoles";
import { isViewed, marksFor, setViewed, viewed } from "../../app/viewed";
import { call, native } from "../../native/host";
import { requests } from "../../native/requests";
import type { AttemptFileList, FileChange, RoleSymbol } from "../../native/types";
import { DiffView, type LineRole } from "../../ui/DiffView";
import { FileCounts, FileRow } from "../../ui/FileRow";
import { FilePreview, PreviewFailure, usePreview } from "../../ui/FilePreview";
import { RoleTile } from "../../ui/RoleTile";
import { Segments } from "../../ui/Segments";
import { Button, Copyable, CopyButton, Icon } from "../../ui/common";
import { showMenu } from "../../ui/menu";
import { tipped } from "../../ui/tips";

const NO_FILES: readonly FileChange[] = [];

// Who changed what: each role that changed files, with its files.
export interface RoleChanges { readonly role: TeamRole; readonly files: readonly RoleFile[] }

export function ChangesList({ view, open, changedBy, select }: {
  view: TaskView; open: (file: FileChange) => void; changedBy: readonly RoleChanges[]; select: (file: PanelFile) => void;
}) {
  const marks = useStore(viewed, (v) => marksFor(view.id, v.marks));
  const changes = useStore(view.store, (s) => s.changes);
  const error = useStore(view.store, (s) => s.changesError);
  const gitError = useStore(view.store, (s) => s.control?.running ? null : s.gitError);
  const chosen = useStore(view.panel, (p) => p.changedBy);
  const mine = changedBy.find((c) => c.role.id === chosen) ?? null;
  return (
    <div class="panel-changes">
      <div class="panel-scroll">
        {/* A failed read keeps the last list and says so in one line; the reason is its tip. */}
        {error ? <div class="changes-note" {...tipped(error, true)}><Icon name="triangle" size={11} /> Couldn't refresh</div> : null}
        {gitError && <div class="changes-note">{gitError.text}
          <Button tactile="ghost" onClick={() => view.retryGit()}>{gitError.sync ? "Retry Git sync" : "Retry merge check"}</Button>
        </div>}
        {mine ? <RoleFiles key={mine.role.id} view={view} changes={mine} select={select} /> : (
          <>
            {changes && !changes.baseline_available ? <div class="changes-note">No saved starting point to compare against.</div> : null}
            {changes && changes.files.length === 0 ? <div class="changes-note">No changed files</div> : null}
            {changes?.files.map((file) => (
              <FileRow key={file.display_path} file={file} path open={() => open(file)} viewed={isViewed(marks, file)} />
            ))}
          </>
        )}
      </div>
    </div>
  );
}

// Product decision: "Changed by" shows once a role's call has changed a file,
// over the list and over an open diff: All with the task's count, then each
// role that changed files with its own.
export function ChangedBy({ view, changedBy, total }: { view: TaskView; changedBy: readonly RoleChanges[]; total: number }) {
  const chosen = useStore(view.panel, (p) => p.changedBy);
  if (changedBy.length === 0) return null;
  const choose = (id: string | null) => view.panel.set({ changedBy: id, file: null });
  return (
    <div class="changed-by">
      <span class="fog">Changed by</span>
      <span class="changed-by-chips" role="radiogroup" aria-label="Changed by">
        <button type="button" role="radio" aria-checked={chosen === null} class={`changed-by-chip${chosen === null ? " on" : ""}`}
          onClick={() => choose(null)}>All<span class="count">{total}</span></button>
        {changedBy.map(({ role, files }) => (
          <button key={role.id} type="button" role="radio" aria-checked={chosen === role.id}
            class={`changed-by-chip${chosen === role.id ? " on" : ""}`} onClick={() => choose(role.id)}>
            <RoleTile symbol={role.symbol ?? "nodes"} size={12} bare />{role.name}<span class="count">{files.length}</span>
          </button>
        ))}
      </span>
    </div>
  );
}

// The file as the role's latest call changed it, read again for its patch.
function RoleFiles({ view, changes, select }: {
  view: TaskView; changes: RoleChanges; select: (file: PanelFile) => void;
}) {
  const session = useSession(view);
  const request = useRef(0);
  const [failure, fail] = useState<{ entry: RoleFile; reason: string } | null>(null);
  useLayoutEffect(() => {
    fail(null);
    return () => { request.current++; };
  }, [view, session]);
  async function open(entry: RoleFile) {
    const id = ++request.current;
    const current = () => id === request.current;
    fail(null);
    if (!session) return fail({ entry, reason: "Task disconnected." });
    const read = await loadAttemptFiles(view.id, session, entry.attempt, undefined, undefined, current);
    if (!current()) return;
    const file = read.diff?.files.find(f => f.display_path === entry.file.display_path);
    if (!file) return fail({ entry, reason: read.error ?? missingReason(read) ?? "No changes found for this file." });
    select({ call: file, basis: { kind: "call", attempt: entry.attempt, role: changes.role.name, start: entry.start, end: entry.end } });
  }
  return <>
    {failure && <div class="changes-note" role="alert">
      {failure.entry.file.display_path} — {failure.reason}
      <Button tactile="ghost" onClick={() => void open(failure.entry)}>Retry</Button>
    </div>}
    {changes.files.map(entry => (
      <FileRow key={entry.file.display_path} file={entry.file} path open={() => void open(entry)} />
    ))}
  </>;
}

// Ended calls' files never change. null: the call recorded no changes. Files
// are kept without their patches; opening one reads its call's diff again.
const caches = new WeakMap<TaskView, Map<number, AttemptFileList | null>>();

function useSession(view: TaskView) {
  return useStore(view.store, (s) => s.connected ? s.control?.session : undefined);
}

// Each role that changed files, in the team's order, with its files from the
// ended writing calls read so far. Reads the ones not yet known, together,
// and keeps each reply as it lands.
export function useRoleChanges(view: TaskView, on: boolean): readonly RoleChanges[] {
  const report = useStore(view.store, (s) => s.report);
  const crew = useStore(view.store, (s) => s.taskCrew);
  const roles = useMemo(() => teamRoles(report, crew, [], (id) => view.roleLabel(id)), [report, crew]);
  const session = useSession(view);
  let cache = caches.get(view);
  if (!cache) caches.set(view, cache = new Map());
  const [version, setVersion] = useState(0);
  // Retry failed or unfinished reads when Changes reopens or the view reattaches.
  const requested = useMemo(() => new Set<number>(), [view, session, on]);
  useEffect(() => {
    if (!on || !session) return;
    for (const role of roles) {
      for (const { attempt, writes, ended } of role.calls) {
        if (!writes || ended === null || cache.has(attempt) || requested.has(attempt)) continue;
        requested.add(attempt);
        void call(requests.attemptFileList(view.id, session, attempt)).then((list) => {
          cache.set(attempt, list);
          setVersion((v) => v + 1);
        }, () => {});
      }
    }
  }, [roles, requested, on, session]);
  // The lists change only when a read lands or a call is added, not on every report.
  const calls = roles.map((role) => `${role.id}:${role.calls.map((call) => call.attempt).join(",")}`).join(" ");
  return useMemo(() => roles.map((role) => ({
    role,
    files: roleFiles(role.calls.map((call) => cache.get(call.attempt)).filter((files): files is AttemptFileList => files != null)),
  })).filter((entry) => entry.files.length > 0), [calls, version]);
}

const MODES = [["preview", "Preview"], ["diff", "Diff"]] as const;

// Product decision: while the task works, Changes refreshes every second, so
// a file's writers are read again only once its patch has stayed the same
// this long.
const OWNERS_SETTLE_MS = 5000;

// The role that wrote each line of a task file, by line number. Read when the
// file opens and when its patch changes; while the task works, only once the
// patch settles. A changed patch drops the old names at once, since its line
// numbers no longer match. Empty until the read lands and when it fails: the
// diff then names no role.
export function useLineOwners(view: TaskView, file: FileChange | undefined): ReadonlyMap<number, LineRole> | undefined {
  const report = useStore(view.store, (s) => s.report);
  const crew = useStore(view.store, (s) => s.taskCrew);
  const [attempts, setAttempts] = useState<readonly (number | null)[] | null>(null);
  const path = file?.display_path;
  const patch = file?.patch;
  const session = useSession(view);
  const opened = useRef<{ path: string; session: string } | null>(null);
  useEffect(() => {
    setAttempts(null);
    if (!path || !session || patch == null) {
      opened.current = null;
      return;
    }
    let live = true;
    const read = () => call(requests.lineOwners(view.id, session, path)).then((got) => { if (live) setAttempts(got); }, () => {});
    // A file just opened reads at once; a working task's later patches wait.
    const first = opened.current?.path !== path || opened.current.session !== session;
    opened.current = { path, session };
    const working = view.store.state.control?.running === true;
    const timer = first || !working ? null : setTimeout(read, OWNERS_SETTLE_MS);
    if (timer === null) void read();
    return () => { live = false; if (timer !== null) clearTimeout(timer); };
  }, [path, patch, session]);
  return useMemo(() => {
    if (!attempts) return undefined;
    const roles = teamRoles(report, crew, [], (id) => view.roleLabel(id));
    const byAttempt = new Map<number, LineRole>();
    for (const role of roles) {
      for (const c of role.calls) byAttempt.set(c.attempt, { name: role.name, symbol: role.symbol ?? "nodes" });
    }
    const out = new Map<number, LineRole>();
    attempts.forEach((attempt, index) => {
      const role = attempt === null ? undefined : byAttempt.get(attempt);
      if (role) out.set(index + 1, role);
    });
    return out;
  }, [attempts, report, crew]);
}

// A page, image, Markdown or patch still in the workspace opens as itself, with
// its diff on the other side of a Preview | Diff switch; everything else opens
// as its diff. `by`: the role whose call this diff is, named on its hunks and
// in the comment box. `owners`: in the task's diff, the role that wrote each
// line. `place`: the file's place in the list, as "1/5".
export function FileDiff({ file, root, context, back, line, review, marks, next, by, owners, place }: {
  file: FileChange; root: string | null; context?: string; back: () => void; line?: number;
  review?: { task: number; path: string; basis: ReviewBasis };
  // Whether the file takes a viewed mark; a call's file does not.
  marks?: boolean;
  // Opens what follows a file just marked viewed.
  next?: () => void;
  by?: { name: string; symbol: RoleSymbol } | null;
  owners?: ReadonlyMap<number, LineRole>;
  place?: string;
}) {
  const previewable = root !== null && file.status !== "deleted" && previewKind(file.display_path) !== null;
  // A path with a line opens on that line of the diff.
  const [previewing, setPreviewing] = useState(previewable && line === undefined);
  const task = review?.task ?? 0;
  const seen = useStore(viewed, (v) => marks === true && isViewed(marksFor(task, v.marks), file));
  return (
    <div class="file-diff">
      <FileBar path={file.display_path} context={context} back={back} patch={file.patch_omitted ? null : file.patch}>
        <FileCounts file={file} />
        {place ? <span class="file-place">{place}</span> : null}
        {previewable ? (
          <Segments options={MODES} value={previewing ? "preview" : "diff"} choose={(mode) => setPreviewing(mode === "preview")} />
        ) : null}
        {marks ? (
          <label class="viewed-toggle" {...tipped("Clears when the file changes again")}>
            <input type="checkbox" checked={seen} onChange={(event) => {
              const on = event.currentTarget.checked;
              setViewed(task, file, on);
              if (on) next?.();
            }} />
            <span class="viewed-box" aria-hidden="true"><Icon name="checkmark" size={8} /></span>
            <span class="viewed-label">Viewed</span>
          </label>
        ) : null}
      </FileBar>
      {previewing && root !== null ? (
        <div class="file-preview"><FilePreview root={root} path={file.display_path} /></div>
      ) : (
        <div class="panel-scroll diff-scroll">
          {file.patch != null && !file.patch_omitted ? <DiffView patch={file.patch} review={review} line={line} by={by ?? undefined} owners={owners} />
            : <div class="changes-note padded">Can't preview a binary or large file.</div>}
        </div>
      )}
    </div>
  );
}

// Opens the work folder in another app: each item carries that app's own icon.
// Its tip names the task's branch.
export function WorkspaceOpenMenu({ path, branch }: { path: string | null; branch: string }) {
  const open = (using: "finder" | "editor" | "terminal") => { if (path) void native.openPath(path, using); };
  return (
    <Button tactile="ghost" class="open-menu" disabled={path === null} tip={branch ? `Open ${branch} in…` : "Open the work folder"}
      aria-label="Open the work folder in"
      onClick={(event) => showMenu(event, [
        { title: "Finder", app: "finder", run: () => open("finder") },
        { title: "Editor", app: "editor", run: () => open("editor") },
        { title: "Terminal", app: "terminal", run: () => open("terminal") },
      ])}>
      <Icon name="external" size={13} />
    </Button>
  );
}

// A file's header: back to the list, then the file's path, then its controls.
// With a diff, the one copy button offers the path or the diff.
function FileBar({ path, context, back, patch, children }: {
  path: string; context?: string; back: () => void; patch?: string | null; children?: ComponentChildren;
}) {
  const folder = dirname(path);
  return (
    <div class="file-diff-bar">
      <button type="button" class="file-back" onClick={back} aria-label="Back to changes">
        <Icon name="chevronLeft" size={9} />
        {context ? <span class="fog small">{context}</span> : null}
        <span class="file-path">{folder ? <span class="file-folder">{folder}/</span> : null}<span class="file-name">{basename(path)}</span></span>
      </button>
      {patch == null ? <CopyButton text={() => path} tip="Copy path" /> : (
        <Button tactile="ghost" class="copy-button" tip="Copy path or diff" aria-label="Copy"
          onClick={(event) => showMenu(event, [
            { title: "Copy path", run: () => void native.copy(path) },
            { title: "Copy diff", run: () => void native.copy(patch) },
          ])}>
          <Icon name="copy" size={12} />
        </Button>
      )}
      <span class="spacer" />
      {children}
    </div>
  );
}

// A workspace file the conversation named that this task did not change: as
// itself when it is a page, picture, Markdown or patch, otherwise its text with
// line numbers, opened at the line the path named.
export function FileView({ root, path, line, back }: { root: string; path: string; line: number | null; back: () => void }) {
  return (
    <div class="file-diff">
      <FileBar path={path} back={back} />
      {previewKind(path) !== null && line === null
        ? <div class="file-preview"><FilePreview root={root} path={path} /></div>
        : <TextView root={root} path={path} line={line} />}
    </div>
  );
}

function TextView({ root, path, line }: { root: string; path: string; line: number | null }) {
  const { value, failure, retry } = usePreview(root, path, "lines");
  const text = value?.text;
  const target = useRef<HTMLDivElement>(null);
  useEffect(() => target.current?.scrollIntoView({ block: "center" }), [text]);
  if (failure) return <PreviewFailure reason={failure} retry={retry} root={root} path={path} />;
  if (text === undefined) return <div class="panel-scroll" />;
  // Two columns of one text each, so a long file stays a few nodes; the line
  // named is marked by a band at its row.
  const count = text.replace(/\n$/, "").split("\n").length;
  return (
    <div class="panel-scroll diff-scroll">
      <Copyable class="text-view" text={text}>
        {line !== null && line <= count ? <div class="text-line" ref={target} style={{ top: `calc(${line - 1} * var(--text-row))` }} /> : null}
        <pre class="text-numbers">{Array.from({ length: count }, (_, i) => i + 1).join("\n")}</pre>
        <pre class="text-body selectable">{text}</pre>
      </Copyable>
    </div>
  );
}

export { NO_FILES };
