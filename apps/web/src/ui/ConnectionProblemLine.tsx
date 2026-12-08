// What keeps an account from connecting, as one Mark Line: the kind's short
// name, the words after it, and the fix: Sign in when the account needs a
// sign-in (Bremen runs the CLI's own), else the CLI command that fixes it as
// a chip to copy (else the words to copy), and the check run again. Settings,
// New task and the usage popover show the same line; each places it.
import { useState } from "preact/hooks";
import type { AppModel, ConnectionProblem } from "../app/model";
import { CONNECTION_STAGE, connectionProblemText } from "../app/text";
import type { CLIConnectionProgress, SignInProgress } from "../native/types";
import { Button, CopyButton, IconAction, Spinner } from "./common";
import { MarkLine } from "./MarkLine";

export function ConnectionProblemLine({ problem, title, check, signIn, disabled = false }: {
  problem: ConnectionProblem; title: string; check: () => void; signIn?: () => void; disabled?: boolean;
}) {
  const command = problem.failure?.command;
  const kind = problem.failure?.kind;
  return (
    <MarkLine title={title} text={connectionProblemText(problem.failure, problem.text)}>
      {signIn && (kind === "signed_out" || kind === "wrong_account") ? (
        <Button tactile="ghost" class="settings-action" disabled={disabled} onClick={signIn}>Sign in</Button>
      ) : command ? (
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

// E85: the CLI's sign-in waits for the browser. Open again asks the CLI to
// open the page again; Cancel stops it. E86: a sign-in that ended without
// signing in says so, with Try again.
export function SignInLine({ model, progress, disabled = false }: { model: AppModel; progress: SignInProgress; disabled?: boolean }) {
  const again = () => progress.adding ? model.addAccount(progress.provider)
    : model.signIn(progress.provider, progress.account ?? undefined);
  if (progress.running) {
    return (
      <span class="connection-running sign-in-running">
        <Spinner size={11} />
        <span>Finish signing in in your browser</span>
        <Button tactile="ghost" class="settings-action" disabled={disabled} onClick={again}>Open again</Button>
        <Button tactile="ghost" class="settings-action" disabled={disabled} onClick={() => model.cancelSignIn(progress.provider)}>Cancel</Button>
      </span>
    );
  }
  return (
    <MarkLine title="Sign-in didn't finish" text={progress.error ?? ""}>
      <Button tactile="ghost" class="settings-action" disabled={disabled} onClick={again}>Try again</Button>
    </MarkLine>
  );
}
