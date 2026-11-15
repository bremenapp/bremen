// Under each finished Lead turn: how long it took, a copy of its words as
// Markdown, and the files it changed with their line counts, then how many a
// rewind took back. Quiet text on one line, so the next message still reads as
// the next thing. Files the finished task's card lists the same way stay in the card.
import { lineCounts } from "../../app/diff";
import { basename, counted, seconds } from "../../app/format";
import type { TurnFacts } from "../../app/thread";
import type { FileChange } from "../../native/types";
import { CopyButton } from "../../ui/common";
import { FileCounts } from "../../ui/FileRow";

// Product decision: three file names, then a count of the rest.
const NAMED_FILES = 3;

export function TurnFooter({ facts, card }: { facts: TurnFacts; card: readonly FileChange[] | null }) {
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
    </div>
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
