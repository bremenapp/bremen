// The panel's Record tab: the tokens each role used, as a column over its
// tile in the team's order, then a row per role. Choosing a role fades the
// other columns and lists that role's calls and the files its calls changed;
// choosing it again or Esc goes back. A working role's column follows its
// meters as the usage report updates.
//
// The tab reads only the report and crew the task view already keeps. It asks
// the host for nothing until a role is chosen, then reads that role's ended
// writing calls once each for the task view. Closed, it runs nothing.
import { memo } from "preact/compat";
import { useEffect, useMemo, useState } from "preact/hooks";
import { loadAttemptFiles, showsChanges } from "../../app/attemptFiles";
import { lineCounts } from "../../app/diff";
import { activeMs, clock, counted, duration, tokenCount } from "../../app/format";
import type { PanelFile } from "../../app/pane";
import { recordRoles, recordScale, roleFiles, sameAttempts, workingAttempts, type CallFiles, type RecordRole, type RoleFile } from "../../app/record";
import { useStore } from "../../app/store";
import type { TaskView } from "../../app/taskView";
import type { TaskUsageReport } from "../../native/types";
import { FileCounts, FileRow } from "../../ui/FileRow";
import { ModelName } from "../../ui/RoleSettings";
import { RoleTile } from "../../ui/RoleTile";
import { Button, providerColors, Spinner, useNow } from "../../ui/common";

// Product decision: the tallest column is 150pt and any column with tokens at least 4pt.
const COLUMN = 150, SHORTEST = 4;

// Ended calls' files never change. null: the call recorded no changes. Files
// are kept without their patches; opening one reads its call's diff again.
// failed holds reads that failed until the role is chosen again.
interface CallCache { readonly files: Map<number, CallFiles | null>; readonly reading: Set<number>; readonly failed: Set<number> }
const caches = new WeakMap<TaskView, CallCache>();

export function RecordPanel({ view, select }: { view: TaskView; select: (file: PanelFile) => void }) {
  const report = useStore(view.store, (s) => s.report);
  const crew = useStore(view.store, (s) => s.taskCrew);
  const working = useStore(view.store, (s) => workingAttempts(s.control, s.report), sameAttempts);
  const roles = useMemo(() => recordRoles(report, crew, working, (id) => view.roleLabel(id)), [report, crew, working]);
  const sum = useMemo(() => ({
    calls: roles.reduce((n, role) => n + role.calls.length, 0),
    top: recordScale(roles),
    start: Math.min(...roles.flatMap((role) => role.calls.map((call) => call.started))),
  }), [roles]);
  const chosenID = useStore(view.panel, (p) => p.recordRole);
  const choose = (id: string | null) => {
    caches.get(view)?.failed.clear();
    view.panel.set({ recordRole: id === chosenID ? null : id });
  };
  const chosen = roles.find((role) => role.id === chosenID) ?? null;
  const files = useRoleFiles(view, roles, chosen);
  const totals = report?.totals;
  return (
    <div class="panel-scroll record" onKeyDown={(event) => {
      if (event.key === "Escape" && chosen) { event.stopPropagation(); choose(null); }
    }}>
      <div class="record-sum">
        <span class="record-total">{tokenCount(totals?.total_tokens ?? 0)}{totals?.tokens_incomplete ? "+" : ""}</span>
        <span class="record-unit">tokens</span>
        <span class="record-side">{totals ? <ActiveTime view={view} totals={totals} /> : null}{counted(sum.calls, "call")}</span>
      </div>
      <div class="record-columns" role="listbox" aria-label="Tokens by role">
        {roles.map((role) => {
          const on = role === chosen;
          return (
            <Button key={role.id} tactile="plain" role="option" aria-selected={on}
              class={`record-column${chosen && !on ? " dim" : ""}${on ? " on" : ""}`}
              aria-label={`${role.name}, ${tokenCount(role.tokens)} tokens`} onClick={() => choose(role.id)}>
              <span class="record-track">
                <span class="record-rise" style={{ "--rise": `${role.tokens ? Math.max(SHORTEST, (role.tokens / sum.top) * COLUMN) : 0}px` }}>
                  <span class="record-count">{role.tokens ? tokenCount(role.tokens) : ""}</span>
                  <span class={`record-bar${role.working ? " live" : ""}`} style={{ backgroundColor: color(role) }} />
                </span>
              </span>
              <RoleTile symbol={role.symbol ?? "nodes"} size={28} working={role.working} />
            </Button>
          );
        })}
      </div>
      {chosen ? <RoleDetail view={view} role={chosen} start={sum.start} files={files.get(chosen.id) ?? []} select={select} />
        : roles.map((role) => (
          <Button key={role.id} class={`record-row${role.calls.length ? "" : " idle"}`} onClick={() => choose(role.id)}>
            <span class="record-name">{role.name}</span>
            {role.model ? <ModelName model={role.model} /> : null}
            <span class="spacer" />
            <FileCounts file={lineCounts((files.get(role.id) ?? []).map((entry) => entry.file))} />
            <span class="record-calls">{role.calls.length ? counted(role.calls.length, "call") : "Waiting"}</span>
          </Button>
        ))}
    </div>
  );
}

// Clocks tick only while the window shows; the rest of the tab stays still.
function useClock(view: TaskView, on: boolean): number {
  return useNow(1000, useStore(view.app.store, (s) => s.visible) && on);
}

// The task's working time, as the clock under the message box shows it.
function ActiveTime({ view, totals }: { view: TaskView; totals: NonNullable<TaskUsageReport["totals"]> }) {
  const active = activeMs(totals, useClock(view, totals.running));
  return active ? <>{clock(active)} · </> : null;
}

function RoleDetail({ view, role, start, files, select }: {
  view: TaskView; role: RecordRole; start: number; files: readonly RoleFile[]; select: (file: PanelFile) => void;
}) {
  const most = Math.max(1, ...role.calls.map((call) => call.tokens));
  return (
    <>
      <div class="record-head">
        <span class="record-name">{role.name}</span>
        {role.model ? <ModelName model={role.model} /> : null}
        <span class="spacer" />
        <span>{tokenCount(role.tokens)}</span>
      </div>
      <div class="panel-label">Calls</div>
      {role.calls.length ? role.calls.map((call, index) => (
        <CallRow key={call.attempt} view={view} n={index + 1} started={call.started - start} ran={call.ended === null ? null : call.ended - call.started}
          since={call.started} tokens={call.tokens} working={call.working} fill={call.tokens / most} color={color(role)} />
      ))
        : <div class="changes-note">Not called yet</div>}
      {files.length ? (
        <>
          <div class="panel-label record-files-label"><span>Files</span><FileCounts file={lineCounts(files.map((entry) => entry.file))} /></div>
          {files.map((entry) => (
            <FileRow key={entry.file.display_path} file={entry.file} open={() => void openFile(view, role, entry, select)} />
          ))}
        </>
      ) : null}
    </>
  );
}

// One call; drawn again only when its own numbers change.
const CallRow = memo(function CallRow({ view, n, started, ran, since, tokens, working, fill, color }: {
  view: TaskView; n: number; started: number; ran: number | null; since: number; tokens: number; working: boolean; fill: number; color: string;
}) {
  return (
    <div class="record-call">
      <span class="record-n">{n}</span>
      <span class="record-when">
        {clock(started)}<span class="record-dot">·</span>
        {ran !== null ? duration(ran) : working ? "now" : <Since view={view} start={since} />}
      </span>
      <span class="record-meter">
        <span class={working ? "live" : ""} style={{ "--fill": fill, backgroundColor: color }} />
      </span>
      <span class="record-tokens">{working ? <Spinner size={9} /> : null}{tokenCount(tokens)}</span>
    </div>
  );
});

// The file as its latest call changed it, read again for its patch.
async function openFile(view: TaskView, role: RecordRole, entry: RoleFile, select: (file: PanelFile) => void): Promise<void> {
  const session = view.store.state.control?.session;
  if (!session) return;
  const read = await loadAttemptFiles(view.id, session, entry.attempt);
  const file = read.diff?.files.find((f) => f.display_path === entry.file.display_path);
  if (!file) return;
  select({ call: file, basis: { kind: "call", attempt: entry.attempt, role: role.name, start: entry.start, end: entry.end } });
}

// A Lead call waiting on a role it called: how long it has been open.
function Since({ view, start }: { view: TaskView; start: number }) {
  return <>{duration(useClock(view, true) - start)}</>;
}

// Usage meters may take the provider's color (theme.css).
function color(role: RecordRole): string {
  return role.model ? providerColors(role.model.provider)[0]! : "var(--fog)";
}

// Each role's files from the calls read so far. Choosing a role reads its
// ended writing calls not yet known, together, and keeps each reply as it
// lands; a failed read is tried again the next time the role is chosen.
function useRoleFiles(view: TaskView, roles: readonly RecordRole[], chosen: RecordRole | null): Map<string, RoleFile[]> {
  let cache = caches.get(view);
  if (!cache) caches.set(view, cache = { files: new Map(), reading: new Set(), failed: new Set() });
  const [version, setVersion] = useState(0);
  const wanted = (chosen?.calls ?? []).filter((call) => call.writes && call.ended !== null
    && !cache.files.has(call.attempt) && !cache.reading.has(call.attempt) && !cache.failed.has(call.attempt)).map((call) => call.attempt);
  useEffect(() => {
    const session = view.store.state.control?.session;
    if (!session) return;
    for (const attempt of wanted) {
      cache.reading.add(attempt);
      void loadAttemptFiles(view.id, session, attempt).then((read) => {
        cache.reading.delete(attempt);
        if (read.error !== null) { cache.failed.add(attempt); return; }
        const diff = showsChanges(read) ? read.diff : null;
        cache.files.set(attempt, diff && {
          attempt_id: diff.attempt_id, start_commit: diff.start_commit, end_commit: diff.end_commit,
          files: diff.files.map((file) => ({ ...file, patch: null })),
        });
        setVersion((v) => v + 1);
      });
    }
  }, [wanted.join(",")]);
  // The lists change only when a read lands or a call is added, not on every report.
  const calls = roles.map((role) => `${role.id}:${role.calls.map((call) => call.attempt).join(",")}`).join(" ");
  return useMemo(() => new Map(roles.map((role) => [role.id, roleFiles(role.calls
    .map((call) => cache.files.get(call.attempt))
    .filter((files): files is CallFiles => files != null))])), [calls, version]);
}
