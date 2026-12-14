import { arr, bool, int, lit, nullable, obj, optional, str, type Infer } from "./schema";
import { ModelIdentity, RoleReference } from "./roles";

// What a failed connection check asks of the user, read beside its prose.
// The core decides the kind from typed errors, never from text.
// cli_missing: no executable was found, or the chosen path does not run.
// signed_out: the CLI is signed out; command signs it in.
// version_unsupported: the CLI's version explains the failure. found is the
// CLI's version and required the newest version Bremen was tested with. With
// cli_newer the CLI is newer than Bremen supports, so Bremen needs the update
// and command is nil; otherwise command updates the CLI.
// wrong_account: signed in to another account than the connected one, or to
// one Bremen cannot run on (an API key or an unsupported plan); command signs in.
// check_failed: anything else, including a stalled CLI and a used-up plan.
// command is the official terminal command, verified against the locked CLIs.
// cli_text is the error the check ran into, masked like diagnostics (accounts,
// tokens and the home folder) and at most 300 characters; it is Bremen's own
// wording when the CLI gave none, such as a timeout, and never the CLI's stderr.
export const ConnectionFailure = obj({
  kind: lit("cli_missing", "signed_out", "version_unsupported", "wrong_account", "check_failed"),
  found: optional(str),
  required: optional(str),
  cli_newer: optional(bool),
  command: optional(str),
  cli_text: optional(str),
});
export type ConnectionFailure = Infer<typeof ConnectionFailure>;

export const ClientConfiguration = obj({
  provider: str,
  executable: str,
  account: optional(str),
  // Display-only email from the last verified official CLI account handshake.
  // Existing usage reads also refresh this value for saved connections.
  // Claude publishes it after verified initialization, before the usage reply;
  // a later usage failure or timeout does not clear the email.
  // nil means unreported or not refreshed; account remains the opaque execution
  // identity. Show label/email separately and never use email as an approval key.
  account_email: optional(str),
  profile: optional(str),
  // Rename changes this display name and catalog.account_label. Execution
  // identity, model choices, permissions, limits and saved history stay intact.
  // A profile without an account is a durable registration awaiting login.
  // It is never an executable model choice. No credential is included here.
  label: optional(str),
  // Why the latest required connection check failed, including the checks the
  // app runs on its own at launch and before a task. nil after a passing check.
  connection_error: optional(str),
  // The kind of connection_error, set and cleared with it. Not saved, so nil
  // beside an error from an earlier run until the launch check finishes.
  // clients holds every saved account of every provider, so an account's
  // state is: account nil, awaiting login; no connection_error, ok;
  // connection_failure.kind signed_out, signed out; otherwise failed.
  connection_failure: optional(ConnectionFailure),
});
export type ClientConfiguration = Infer<typeof ClientConfiguration>;

export const AccountLabel = obj({ provider: str, account: str, product: str, label: str });
export type AccountLabel = Infer<typeof AccountLabel>;

// Current saved settings affected by account removal. Names are for the dialog;
// Role revisions and model identities form the confirmation receipt.
// Account removal lists role settings only. Crews use these definitions; pinned
// task snapshots retain their historical models and never appear in this list.
export const AccountUse = obj({ kind: lit("role_model"), role: RoleReference, name: str, model: ModelIdentity });
export type AccountUse = Infer<typeof AccountUse>;

// Adapter behavior for each source (user_instructions, project_instructions,
// skills, plugins, mcp, hooks). inherited allows the CLI's own loader; it does
// not prove that a particular file was read. isolated always includes a reason.
// Home reflects the setting for new tasks; existing tasks keep their snapshot.
// User/project instructions and settings hooks stay inherited in either mode.
export const CLIInheritance = obj({ item: str, state: lit("inherited", "isolated"), reason: optional(str) });
export type CLIInheritance = Infer<typeof CLIInheritance>;

// Home's connections is the ordered provider list used by Home and Settings.
// provider is the CLI/request/settings key; usage_provider joins model and quota IDs.
// model_menu_order preserves the model picker order, separately from Settings.
// display_name names the subscription (ChatGPT), cli_name its tool (Codex). brand_key selects a palette;
// unknown brands use a neutral color. multiple_accounts describes the provider;
// sign-in stays with the official CLI. None of these fields grants execution,
// credits or quota permission.
// Bremen's own copy of a provider's CLI, which tasks run. version is the copy
// tasks run now (none until the first download finishes). installing is a
// download in progress, its sizes in bytes. ready passed Bremen's check and
// replaces the copy once no task runs this CLI: on its own when automatic
// updates are on, or after Update (requested). unverified failed the check
// and is never used. failure keeps the current copy; retry_at_ms is when
// Bremen tries again on its own, none after Cancel. new_models are the
// models only the ready or unverified release offers; an unverified release
// whose catalog never arrived lists none.
export const CliCopy = obj({
  version: nullable(str),
  installing: nullable(obj({ version: str, received: int, total: nullable(int) })),
  ready: nullable(str),
  unverified: nullable(str),
  failure: nullable(obj({ version: nullable(str), message: str, retry_at_ms: nullable(int) })),
  new_models: arr(obj({ model: ModelIdentity })),
  requested: bool,
});
export type CliCopy = Infer<typeof CliCopy>;

// Whether Bremen's copy finds a sign-in on this Mac, read with the CLI's own
// status command before the CLI is connected; no model is called. account and
// plan come from Claude Code's status only. Null until the copy is installed
// and read, and for a connected CLI.
export const CliLogin = obj({ signed_in: bool, account: nullable(str), plan: nullable(str) });
export type CliLogin = Infer<typeof CliLogin>;

export const ProviderConnectionInfo = obj({
  provider: str,
  usage_provider: str,
  display_name: str,
  // The CLI's own name ("Claude Code") and the command that signs it in,
  // for messages that send the user to a terminal. The command runs Bremen's
  // copy by its full path once the copy is installed.
  cli_name: str,
  login_command: str,
  cli: optional(CliCopy),
  cli_login: optional(nullable(CliLogin)),
  brand_key: str,
  model_menu_order: int,
  multiple_accounts: bool,
  executable: optional(str),
  inheritance: arr(CLIInheritance),
});
export type ProviderConnectionInfo = Infer<typeof ProviderConnectionInfo>;

// BeginConnection checks the existing official CLI login and returns Home.
// Read Home on native change notifications until terminal.
// stages retains transitions between refreshes; no stage calls a model.
// error explains a failed connection and failure gives its kind; existing
// account bindings stay intact. CancelConnection drops the provider's queued
// check at once and stops its running one when the CLI's current read returns
// (up to that read's timeout), saving nothing; Home then shows cancelled.
// cancelled records interrupted connection metadata. Reconnection preserves
// saved account caps, labels and model permissions. Validation stays in core.
// Only connected, failed and cancelled are terminal (idle).
const ConnectionStage = lit(
  "finding_executable", "checking_login", "signing_in", "loading_models", "connected", "failed", "cancelled",
);
export const CLIConnectionProgress = obj({
  provider: str,
  account: optional(str),
  profile: optional(str),
  label: optional(str),
  stage: ConnectionStage,
  stages: arr(ConnectionStage),
  executable: optional(str),
  error: optional(str),
  failure: optional(ConnectionFailure),
  inheritance: arr(CLIInheritance),
});
export type CLIConnectionProgress = Infer<typeof CLIConnectionProgress>;

// The CLI's own sign-in that Bremen runs, at most one at a time: running
// while the CLI waits for the browser, else the last one that ended without
// signing in, with error saying why. account is the saved account signing in
// again, nil for a CLI not connected yet. adding is Add account's sign-in of
// a new account, which belongs to no account line. A finished sign-in goes
// away and that account's connection check starts.
export const SignInProgress = obj({
  provider: str,
  account: optional(str),
  adding: optional(bool),
  running: bool,
  error: optional(str),
});
export type SignInProgress = Infer<typeof SignInProgress>;
