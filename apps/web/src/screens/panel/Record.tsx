// The panel's Record tab: the tokens each role used, as a column over its
// tile in the team's order, then a row per role. Choosing a role fades the
// other columns and lists that role's calls and the files its calls changed;
// choosing it again or Esc goes back. A working role's column follows its
// meters as the usage report updates.
//
// The tab reads only the report and crew the task view already keeps. It asks
// the host for nothing until a role is chosen, then reads that role's ended
// writing calls once each for the task view. Closed, it runs nothing.
import { useEffect, useMemo, useState } from "preact/hooks";
import { loadAttemptFiles, noAttemptFiles, showsChanges } from "../../app/attemptFiles";
import { lineCounts } from "../../app/diff";
import { activeMs, clock, counted, duration, tokenCount } from "../../app/format";
import type { PanelFile } from "../../app/pane";
import { recordRoles, recordScale, roleFiles, workingAttempt, type CallFiles, type RecordCall, type RecordRole, type RoleFile } from "../../app/record";
import { useStore } from "../../app/store";
import type { TaskView } from "../../app/taskView";
import type { TaskUsageReport } from "../../native/types";
import { FileCounts, FileRow } from "../../ui/FileRow";
import { ModelName } from "../../ui/RoleSettings";
import { RoleTile } from "../../ui/RoleTile";
import { providerColors, Spinner, useNow } from "../../ui/common";

// Product decision: the tallest column is 150pt and any column with tokens at least 4pt.
const COLUMN = 150, SHORTEST = 4;

// Ended calls' files never change. null: the call recorded no changes.
// failed holds reads that failed until the role is chosen again.
interface CallCache { readonly files: Map<number, CallFiles | null>; readonly reading: Set<number>; readonly failed: Set<number> }
const caches = new WeakMap<TaskView, CallCache>();

export function RecordPanel({ view, select }: { view: TaskView; select: (file: PanelFile) => void }) {
  const report = useStore(view.store, (s) => s.report);
  const crew = useStore(view.store, (s) => s.taskCrew);
  const working = useStore(view.store, (s) => workingAttempt(s.control, s.report));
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
            <button key={role.id} type="button" role="option" aria-selected={on}
              class={`record-column${chosen && !on ? " dim" : ""}${on ? " on" : ""}`}
              aria-label={`${role.name}, ${tokenCount(role.tokens)} tokens`} onClick={() => choose(role.id)}>
              <span class="record-track">
                <span class="record-rise" style={{ "--rise": `${role.tokens ? Math.max(SHORTEST, (role.tokens / sum.top) * COLUMN) : 0}px` }}>
                  <span class="record-count">{role.tokens ? tokenCount(role.tokens) : ""}</span>
                  <span class={`record-bar${role.working ? " live" : ""}`} style={{ backgroundColor: color(role) }} />
                </span>
              </span>
              <RoleTile symbol={role.symbol ?? "nodes"} size={28} working={role.working} />
            </button>
          );
        })}
      </div>
      {chosen ? <RoleDetail view={view} role={chosen} start={sum.start} files={files.get(chosen.id) ?? []} select={select} />
        : roles.map((role) => (
          <button key={role.id} type="button" class={`record-row${role.calls.length ? "" : " idle"}`} onClick={() => choose(role.id)}>
            <span class="record-name">{role.name}</span>
            {role.model ? <ModelName model={role.model} /> : null}
            <span class="spacer" />
            <FileCounts file={lineCounts((files.get(role.id) ?? []).map((entry) => entry.file))} />
            <span class="record-calls">{role.calls.length ? counted(role.calls.length, "call") : "Waiting"}</span>
          </button>
        ))}
    </div>
  );
}

// Clocks tick only while the window shows; the rest of the tab stays still.
function useClock(view: TaskView, on: boolean): number {
  return useNow(1000, useStore(view.app.store, (s) => s.visible) && on);
}

function ActiveTime({ view, totals }: { view: TaskView; totals: NonNullable<TaskUsageReport["totals"]> }) {
  const active = activeMs(totals, useClock(view, totals.running));
  return active ? <>{duration(active)} · </> : null;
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
      {role.calls.length ? role.calls.map((call) => <CallRow key={call.attempt} view={view} call={call} start={start} most={most} role={role} />)
        : <div class="changes-note">Not called yet</div>}
      {files.length ? (
        <>
          <div class="panel-label record-files-label"><span>Files</span><FileCounts file={lineCounts(files.map((entry) => entry.file))} /></div>
          {files.map((entry) => (
            <FileRow key={entry.file.display_path} file={entry.file} open={() => select({
              call: entry.file,
              basis: { kind: "call", attempt: entry.attempt, role: role.name, start: entry.start, end: entry.end },
            })} />
          ))}
        </>
      ) : null}
    </>
  );
}

function CallRow({ view, call, start, most, role }: { view: TaskView; call: RecordCall; start: number; most: number; role: RecordRole }) {
  return (
    <div class="record-call">
      <span class="record-n">{call.n}</span>
      <span class="record-when">
        {clock(call.started - start)}<span class="record-dot">·</span>
        {call.ended !== null ? duration(call.ended - call.started) : call.working ? "now" : <Since view={view} start={call.started} />}
      </span>
      <span class="record-meter">
        <span class={call.working ? "live" : ""} style={{ "--fill": call.tokens / most, backgroundColor: color(role) }} />
      </span>
      <span class="record-tokens">{call.working ? <Spinner size={9} /> : null}{tokenCount(call.tokens)}</span>
    </div>
  );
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
    let mounted = true;
    for (const attempt of wanted) {
      cache.reading.add(attempt);
      let last = noAttemptFiles;
      void loadAttemptFiles(view.id, session, attempt, noAttemptFiles, (files) => { last = files; }, () => true).then(() => {
        cache.reading.delete(attempt);
        if (last.error !== null) { cache.failed.add(attempt); return; }
        const diff = showsChanges(last) ? last.diff : null;
        // The patch stays out of the cache; the file rows carry their own.
        cache.files.set(attempt, diff && { attempt_id: diff.attempt_id, start_commit: diff.start_commit, end_commit: diff.end_commit, files: diff.files });
        if (mounted) setVersion((v) => v + 1);
      });
    }
    return () => { mounted = false; };
  }, [wanted.join(",")]);
  return useMemo(() => new Map(roles.map((role) => [role.id, roleFiles(role.calls
    .map((call) => cache.files.get(call.attempt))
    .filter((files): files is CallFiles => files != null))])), [roles, version]);
}
