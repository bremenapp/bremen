// Under each finished Lead turn: how long it took, a copy of its words as
// Markdown, and the files it changed. Quiet text on one line, so the next
// message still reads as the next thing.
import { basename, seconds } from "../../app/format";
import type { TurnFacts } from "../../app/thread";
import { CopyButton } from "../../ui/common";

// Product decision: three file names, then a count of the rest.
const NAMED_FILES = 3;

export function TurnFooter({ facts, files }: { facts: TurnFacts; files: boolean }) {
  const changed = files ? facts.files : [];
  if (facts.ms === null && facts.markdown === "" && changed.length === 0) return null;
  const rest = changed.length - NAMED_FILES;
  return (
    <div class="turn-footer">
      {facts.ms !== null ? <span class="turn-time">{seconds(Math.max(1, Math.round(facts.ms / 1000)))}</span> : null}
      {facts.markdown !== "" ? <CopyButton text={() => facts.markdown} tip="Copy as Markdown" label="Copy as Markdown" /> : null}
      {changed.length > 0 ? (
        <span class="turn-files" title={changed.map((f) => f.path).join("\n")}>
          <span>{changed.length === 1 ? "1 file changed" : `${changed.length} files changed`}</span>
          <span class="turn-file-names">
            {changed.slice(0, NAMED_FILES).map((f) => basename(f.path)).join(", ")}{rest > 0 ? ` +${rest}` : ""}
          </span>
        </span>
      ) : null}
    </div>
  );
}
