// A unified diff, one column: the line's number and its text on the added or
// removed tint. The first hunk starts the list; a later one marks the lines
// skipped with its context, or ⋯.
import { memo } from "preact/compat";
import { useMemo } from "preact/hooks";
import { diffLines } from "../app/diff";

export const DiffView = memo(function DiffView({ patch }: { patch: string }) {
  const lines = useMemo(() => diffLines(patch), [patch]);
  const first = lines[0]?.id ?? 0;
  return (
    <div class="diff selectable">
      {lines.map((line) => {
        if (line.kind === "hunk") {
          if (line.id <= first + 3 && line.text === "") return null;
          return <div key={line.id} class="diff-hunk">{line.text === "" ? "⋯" : line.text}</div>;
        }
        return (
          <div key={line.id} class={`diff-line ${line.kind}`}>
            <span class="diff-number">{line.new ?? line.old}</span>
            <span class="diff-text">{line.text === "" ? " " : line.text}</span>
          </div>
        );
      })}
    </div>
  );
});
