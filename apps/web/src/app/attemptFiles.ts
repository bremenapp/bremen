// What one role call changed, for its conversation and the Changed by filter. Only
// those read immutable call snapshots and patches, and only while they show;
// the task's changes stay in the app state and this never replaces them.
import { call } from "../native/host";
import { requests } from "../native/requests";
import type { AttemptDiffReply, AttemptSnapshotsReply, ControlSnapshot } from "../native/types";
import { message } from "./model";

export interface AttemptFiles {
  readonly snapshots: AttemptSnapshotsReply | null;
  readonly diff: AttemptDiffReply | null;
  readonly error: string | null;
  readonly loading: boolean;
}
export const noAttemptFiles: AttemptFiles = { snapshots: null, diff: null, error: null, loading: false };

export function showsChanges(files: AttemptFiles): boolean {
  const s = files.snapshots;
  if (!s || s.running || !s.writes_workspace) return false;
  return s.start?.workspace_snapshot != null || s.end?.workspace_snapshot != null;
}
export function canRewind(files: AttemptFiles): boolean {
  return files.snapshots?.start?.workspace_snapshot?.commit != null;
}
// Why the call's changes cannot show, when they cannot.
export function missingReason(files: AttemptFiles): string | null {
  const s = files.snapshots;
  if (!showsChanges(files) || !s) return null;
  if (files.error) return files.error;
  const error = s.start?.workspace_snapshot?.error ?? s.end?.workspace_snapshot?.error;
  if (error) return error;
  if (s.start?.workspace_snapshot?.commit == null) return "This call has no start snapshot.";
  if (s.end?.workspace_snapshot?.commit == null) return "This call has no end snapshot.";
  return null;
}

// What makes an open call read its files again: another task or session, the
// run starting or stopping, or a saved workflow update while the Lead runs.
export function attemptFilesKey(state: { control: ControlSnapshot | null }): string {
  const control = state.control;
  return `${control?.session ?? ""}:${control?.running === true}:${control?.workflow_revision ?? 0}`;
}

// Reads the call's boundaries, then its patch unless the same one is shown,
// and resolves with the last state it reached. `update` gets each step;
// `current` says whether the reply still applies.
export async function loadAttemptFiles(
  task: number, session: string, attempt: number, previous: AttemptFiles = noAttemptFiles,
  update: (files: AttemptFiles) => void = () => {}, current: () => boolean = () => true,
): Promise<AttemptFiles> {
  const kept = previous.snapshots?.attempt_id === attempt ? previous : noAttemptFiles;
  let last: AttemptFiles = { ...kept, error: null, loading: true };
  const step = (files: AttemptFiles) => { last = files; if (current()) update(files); };
  step(last);
  let snapshots: AttemptSnapshotsReply;
  try {
    snapshots = await call(requests.attemptSnapshots(task, session, attempt));
  } catch (error) {
    step({ ...kept, error: message(error), loading: false });
    return last;
  }
  if (!current()) return last;
  const next: AttemptFiles = { snapshots, diff: kept.diff, error: null, loading: false };
  if (!showsChanges(next) || missingReason(next) !== null) {
    step({ ...next, diff: null });
    return last;
  }
  const start = snapshots.start?.workspace_snapshot?.commit;
  const end = snapshots.end?.workspace_snapshot?.commit;
  if (kept.diff && kept.diff.start_commit === start && kept.diff.end_commit === end) {
    step(next);
    return last;
  }
  step({ ...next, loading: true });
  try {
    step({ ...next, diff: await call(requests.attemptDiff(task, session, attempt)) });
  } catch (error) {
    step({ ...next, error: message(error) });
  }
  return last;
}
