// Under each finished Lead turn: how long it took, a copy of its words as
// Markdown, and the files it changed as one chip, then how many a rewind took
// back. Quiet on one line, so the next message still reads as the next thing.
// Files the finished task's card lists the same way stay in the card.
// Under a turn of one role working alone, the line ends with the rewind icon:
// that role has no call to open, where a team's role keeps the button.
//
// Product decision: the chip shows a document mark, the file count and line
// counts; the names live in its tip, and pressing it opens the one file's diff
// or, for several, the Changes tab. Rewound files stay quiet text, a state
// with no mark, so they never read as the rewind action.
import { lineCounts } from "../../app/diff";
import { basename, counted, seconds } from "../../app/format";
import type { ComponentChildren } from "preact";
import { useStoreKeys } from "../../app/store";
import type { TaskView } from "../../app/taskView";
import type { TurnFacts } from "../../app/thread";
import type { FileChange } from "../../native/types";
import { Button, CopyButton, Icon } from "../../ui/common";
import { PaneContext, useCanAct } from "../paneHooks";
import { showPaneChanges } from "../../app/pane";
import { useContext } from "preact/hooks";
import { FileCounts } from "../../ui/FileRow";

// Product decision: three file names, then a count of the rest.
const NAMED_FILES = 3;

export function TurnFooter({ facts, card, children }: { facts: TurnFacts; card: readonly FileChange[] | null; children?: ComponentChildren }) {
  const pane = useContext(PaneContext);
  const changed = repeats(facts.files, card) ? [] : facts.files;
  const taken = facts.rewound;
  if (facts.ms === null && facts.markdown === "" && changed.length === 0 && taken === 0) return null;
  const rest = changed.length - NAMED_FILES;
  const names = `${changed.slice(0, NAMED_FILES).map((f) => basename(f.path)).join(", ")}${rest > 0 ? `, ${rest} more` : ""}`;
  return (
    <div class="turn-footer">
      {facts.ms !== null ? <span class="turn-time">{seconds(Math.max(1, Math.round(facts.ms / 1000)))}</span> : null}
      {facts.markdown !== "" ? <CopyButton text={() => facts.markdown} tip="Copy as Markdown" /> : null}
      {changed.length > 0 ? (
        <Button class="turn-files" tip={names} aria-label={`${counted(changed.length, "file")} changed`} onClick={() => pane && showPaneChanges(pane.panel, changed.length === 1 ? changed[0]!.path : null)}>
          <Icon name="doc" size={12} />
          <span>{changed.length}</span>
          <FileCounts file={lineCounts(changed)} />
        </Button>
      ) : null}
      {taken > 0 ? <span class="turn-rewound">{`${counted(taken, "file")} rewound`}</span> : null}
      {children}
    </div>
  );
}

// Product decision: a turn's button is named by up to 60 characters of its message.
const NAMED = 60;

// Restores the work folder to before a turn of one role working alone. Shown
// while the task is idle in its own worktree, as a role call's button is, and
// not on the turn the files already stand rewound to. It reads the task's
// state itself, so the thread is not redrawn when that changes. `asked` is the
// turn's message, which tells one turn's button from another's.
export function RewindTurn({ task, attempt, role, asked }: { task: TaskView; attempt: number; role: string; asked: string | null }) {
  const s = useStoreKeys(task.store, ["control", "connected", "busy", "workspace", "workspaceRestore", "snapshotless"]);
  useCanAct(task);
  if (!task.canRestoreFiles(s) || !task.rewindsTurn(attempt, s)) return null;
  const named = asked ? `Rewind files to before your message: ${asked.length > NAMED ? `${asked.slice(0, NAMED)}…` : asked}` : undefined;
  return (
    <Button tactile="ghost" class="line-icon" tip="Rewind files to before this turn, including later turns and your edits"
      aria-label={named ?? "Rewind files"} onClick={() => task.rewindTurn(attempt, role)}>
      <Icon name="rewind" size={12} />
    </Button>
  );
}

// The turn changed exactly what the task's card lists, with the same counts.
function repeats(files: TurnFacts["files"], card: readonly FileChange[] | null): boolean {
  if (!card || card.length !== files.length) return false;
  const paths = new Set(card.map((f) => f.display_path));
  const mine = lineCounts(files);
  const theirs = lineCounts(card);
  return files.every((f) => paths.has(f.path)) && mine.additions === theirs.additions && mine.deletions === theirs.deletions;
}
