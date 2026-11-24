// What keeps an account from connecting, as one Mark Line: the kind's short
// name, the words after it, the CLI command that fixes it as a chip to copy
// (else the words to copy), and the check run again. Settings and the usage
// popover show the same line; each places it.
import { useState } from "preact/hooks";
import type { AppModel, ConnectionProblem } from "../app/model";
import { CONNECTION_STAGE, connectionProblemText } from "../app/text";
import type { CLIConnectionProgress } from "../native/types";
import { CopyButton, IconAction, Spinner } from "./common";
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

// A provider's check under way: its step in words and Cancel. A running check
// stops once the CLI's current read returns, so Cancelling holds until then;
// the line goes when the check ends, and its state with it.
export function ConnectionRunning({ model, check }: { model: AppModel; check: CLIConnectionProgress }) {
  const [cancelling, setCancelling] = useState(false);
  return (
    <span class="connection-running">
      <Spinner size={11} />
      <span>{cancelling ? "Cancelling" : CONNECTION_STAGE[check.stage] ?? "Connecting"}</span>
      <IconAction icon="xmark" title="Cancel" disabled={cancelling} onClick={() => { setCancelling(true); model.cancelConnection(check.provider); }} />
    </span>
  );
}
