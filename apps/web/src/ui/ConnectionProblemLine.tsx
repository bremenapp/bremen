// What keeps an account from connecting, as one Mark Line: the kind's short
// name, the words after it, the CLI command that fixes it as a chip to copy
// (else the words to copy), and the check run again. Settings and the usage
// popover show the same line; each places it.
import type { ConnectionProblem } from "../app/model";
import { connectionProblemText } from "../app/text";
import { CopyButton, IconAction } from "./common";
import { MarkLine } from "./MarkLine";

export function ConnectionProblemLine({ problem, title, check, disabled = false }: {
  problem: ConnectionProblem; title: string; check: () => void; disabled?: boolean;
}) {
  const command = problem.failure?.command;
  return (
    <MarkLine title={title} text={connectionProblemText(problem.failure, problem.text)}>
      {command ? (
        <CopyButton text={() => command} tip="Copy command" label={`Copy ${command}`} class="command-copy"><code>{command}</code></CopyButton>
      ) : problem.text ? <CopyButton text={() => problem.text} tip="Copy error" /> : null}
      {/* Bremen itself needs the update; checking again can't help. */}
      {problem.failure?.cli_newer ? null : <IconAction icon="refresh" title="Check again" disabled={disabled} onClick={check} />}
    </MarkLine>
  );
}
