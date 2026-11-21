// Under each finished Lead turn: how long it took, a copy of its words as
// Markdown, and the files it changed with their line counts, then how many a
// rewind took back. Quiet text on one line, so the next message still reads as
// the next thing. Files the finished task's card lists the same way stay in the card.
// Under a turn of one role working alone, the line ends with Rewind files:
// that role has no call to open, where a team's role keeps the button.
import { lineCounts } from "../../app/diff";
import { basename, counted, seconds } from "../../app/format";
import type { ComponentChildren } from "preact";
import { useStoreKeys } from "../../app/store";
import type { TaskView } from "../../app/taskView";
import type { TurnFacts } from "../../app/thread";
import type { FileChange } from "../../native/types";
import { Button, CopyButton } from "../../ui/common";
import { useCanAct } from "../paneHooks";
import { FileCounts } from "../../ui/FileRow";

// Product decision: three file names, then a count of the rest.
const NAMED_FILES = 3;

export function TurnFooter({ facts, card, children }: { facts: TurnFacts; card: readonly FileChange[] | null; children?: ComponentChildren }) {
  const changed = repeats(facts.files, card) ? [] : facts.files;
  const taken = facts.rewound;
  if (facts.ms === null && facts.markdown === "" && changed.length === 0 && taken === 0) return null;
  const rest = changed.length - NAMED_FILES;
  return (
    <div class="turn-footer">
      {facts.ms !== null ? <span class="turn-time">{seconds(Math.max(1, Math.round(facts.ms / 1000)))}</span> : null}
      {facts.markdown !== "" ? <CopyButton text={() => facts.markdown} tip="Copy as Markdown" /> : null}
      {changed.length > 0 ? (
        <span class="turn-files" title={changed.map((f) => f.path).join("\n")}>
          <span>{changed.length === 1 ? "1 file changed" : `${changed.length} files changed`}</span>
          <span class="turn-file-names">
            {changed.slice(0, NAMED_FILES).map((f) => basename(f.path)).join(", ")}{rest > 0 ? `, ${rest} more` : ""}
          </span>
          <FileCounts file={lineCounts(changed)} />
        </span>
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
    <Button tactile="ghost" class="turn-rewind" tip="Restore files to before this turn, including later turns and your edits."
      aria-label={named} onClick={() => task.rewindTurn(attempt, role)}>
      Rewind files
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
