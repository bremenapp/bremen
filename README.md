# Sitta

A local-first agentic development environment for working with GPT, Claude, and Gemini.

Sitta is being designed to let you focus on the task while your chosen models plan, implement, and verify the work.

## Status

Sitta is in early development. `sitta-core` stores tasks, enforces assignment and handoff conditions, supervises macOS process groups, and connects to Codex, Claude Code and Antigravity for file work using existing subscriptions. The product adapters have real subscription tests for sequential edits, independent artifact checks and cancellation. Offline handoff tests cover all six provider directions and failure conditions. A real-subscription run also passed all six directions across seven attempts, including database reopen, independent artifact checks and confirmed cleanup. Claude admission was verified both at five-hour exhaustion and after reset. A full repository review added Codex quota persistence and file-tool checks, and disabled Claude automatic model fallback. The core now runs local commands and derives independent verification from their saved results. Managed Git worktrees preserve the original working files while adapters and checks use a separate working directory with shared repository history. Saved teams now provide editable roles, functions and model/effort settings, pinned to each task and enforced at assignment. A resumable orchestration core now lets models propose the next role, model, effort and independent checks, then uses the existing adapters and command verifier to carry out authorized steps. Commit/push/PR integration, automatic bootstrap model ranking and the desktop app remain planned. Provider quota propagation and precise spending cutoffs remain limited by the official interfaces.

## Development documents

- [Product agreements](docs/product-contract.md)
- [Implementation plan](docs/implementation-plan.md)
- [Provider integration findings](docs/integration-notes.md)
- [Contributing and writing changes](CONTRIBUTING.md)

## Planned direction

- A macOS-first desktop workspace for AI-driven software development.
- Configurable orchestrator, role-specific models, and explicit fallback models.
- Subscription-based access where supported, with optional, separately budgeted API use.
- Account-wide usage awareness and user-defined limits, subject to provider capabilities.
- Independent verification, isolated changes, and review before applying work.
- A compact interface with light and dark themes.

## Development

The Rust toolchain is pinned in `rust-toolchain.toml`. The library uses SQLite for atomic state changes. Process supervision and the provider adapters target macOS. Ordinary checks need no provider installation, login or model call.

```sh
cargo test --workspace --locked
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
```

[`sitta-core`](crates/sitta-core/src/lib.rs) contains task/attempt state, checkpoints, workspace ownership, quota admission, usage records and verification gates. Default tests use local SQLite files, temporary projects, actual subprocesses and a protocol peer. The subscription integration tests are ignored unless explicitly selected.

The [macOS supervisor](crates/sitta-core/src/supervisor.rs) registers each process before allowing its command to execute. It rechecks cancellation, admission freshness and workspace contents at that boundary. An OS lock prevents concurrent control of the same attempt. Cleanup persists cancellation before signalling, waits for the owned group, and escalates to a forced stop when necessary. Opening the database does not restart a saved command or release its workspace.

The supervisor keeps the original child unreaped until group cleanup. After observing termination, it enumerates the group again; any newly seen PID prevents release until another cleanup pass. Restart recovery checks saved PID/start-time identities and refuses to signal an unrecognized group. macOS identity lookup and signalling after restart are separate operations, so this is not an atomic process handle or a security sandbox. Detached or remote writers need fresh provider evidence for the same attempt; unknown evidence keeps the workspace blocked.

`RunningProcess::stop` borrows the handle. If saving cancellation fails, it returns an error while retaining the process and ownership claim; callers must retain the handle and retry before acknowledging cancellation. A completed local cleanup releases the claim even if saving the final checkpoint fails, allowing the same handle to retry or restart recovery to reconcile the saved cleanup. Dropping a handle triggers best-effort cleanup and is not a substitute for saving cancellation. Adapters must drain both output pipes while running; the supervisor does not accumulate raw output, arguments or environment in the database.

Schema v10 adds saved orchestration decisions to versioned teams and branch-backed Git worktrees, upgrading product schemas v1–v9 in place, preserving tasks, provider state, quota snapshots, process records, leases and historical verification. Historical independent snapshots and detached snapshot worktrees remain readable through the record APIs and their files remain intact; new execution, managed recovery and diff on those snapshots are blocked. Export any needed files manually and create a new Git task to continue. Existing processes can still be stopped, although legacy workspace validation prevents final checkpoint completion. Older binaries reject v10. Historical JSON records are preserved without conversion. `ProcessRecord` callers must replace `attempt_id` with `owner: ProcessOwner::Attempt { attempt_id }`; existing serialized records remain readable. Persistent lock files are kept beside the database in `<database stem>.process-locks`; they must not be unlinked while a runtime may still use them. The old experimental desktop database is not supported.

The caller supplies trusted policy and authorizes exact command invocations. Independent review models can propose checks through the orchestration core. The Codex, Claude and Gemini adapters obtain provider observations and cleanup evidence; other integrations must supply their own trusted adapters. The core executes authorized local checks and schedules saved model proposals through the API below. It blocks API billing until budget reservation is implemented. Workspace fingerprints detect content changes at checkpoints and handoff boundaries; they are not a filesystem lock or atomic snapshot, and exclude `.git` metadata and the contents behind symlinks. Large-project fingerprint cost remains to be measured.

### Resumable orchestration

[`orchestration`](crates/sitta-core/src/orchestration.rs) connects the selected team, saved task progress and existing provider adapters. `discover` reads available model metadata without making model calls. The host supplies a supported initial `ModelRequest` for the team's orchestration role and calls `Store::start_workflow`. This bootstrap is explicit; the core does not yet rank an initial automatic choice.

Call `advance` repeatedly while it returns `Advanced`. Each call executes one saved model proposal or check batch, closes its provider process, and saves the next proposal. The active model chooses roles, functions, model, effort and configured fallback candidates; a work call may both plan and edit. There is no fixed role pipeline, extra planning call per tool, background worker or task iteration/time cap. Dispatch refreshes provider capabilities and quota and enforces the team's fixed choices and global policy. Fallback requires a proposed, configured candidate with explicit supported effort and confirmed cleanup of the previous attempt. Cancellation never triggers fallback. Candidate failures are passed separately from user answers and replanning context, so fallback retains those instructions.

Models return a complete structured decision: another model request, independent checks with a repair request, or a user question. Streaming text cannot dispatch work. A fresh read-only review session must propose final checks. The trusted `Host` authorizes each exact command, checks cancellation and supplies fresh evidence for detached or remote work. Passing saved command results complete the task; failed or artifact-changing checks send their evidence to the proposed repair model. A crashed check can also return to repair once cleanup is confirmed. Model claims cannot mark checks as passed. `git_diff` and `report` expose the resulting changes, per-attempt choices and usage.

`AwaitingInput` exposes the saved question; `answer_workflow` saves the response for another model call. `Paused` means a dispatch failed or cleanup needs attention; it is not an automatic retry signal. `Interrupted` preserves explicit cancellation. Workflow revisions and checkpoint checks prevent stale dispatch, including changes during host authorization. Final verification, task completion and workflow state commit atomically against that revision. Reopening the database never replays a claimed action. After confirming provider/command cleanup with the existing recovery APIs, explicitly call `replan_workflow` to inspect current artifacts and choose fresh work. Cancelled tasks also require `resume_task` first. External edits or team changes similarly require explicit replanning.

This is a synchronous core API. The caller owns its outer loop, user interaction, command permissions and cleanup evidence; no desktop UI or publishing workflow is included. Context contains the saved handoff, selected team, model catalog, root directory entries and the latest command's bounded output. Deep directory discovery, large-project context selection and arbitrary repository workflows need further validation.

The default orchestration tests use all three protocol peers for API edits, failed checks, repair, independent review and completion in Git worktrees, reopening the DB between steps. They also cover read-only enforcement, proposed fallback, cancellation, uncertain cleanup, stale dispatch, interruption recovery and v9 migration. The opt-in Codex test exercises actual model decisions with one independently authorized Python check:

```sh
SITTA_CODEX_BIN=/absolute/path/to/codex SITTA_CODEX_MODEL=gpt-6-astra \
  cargo test --workspace --locked --test orchestration live_codex_orchestration_edits_reviews_and_verifies -- --ignored --nocapture
```

The live fixture's deadline, step bound and quota cap limit the test's subscription usage; they are not product limits. `ClaudeEvent` adds `FinalAnswer` for completed result text, so downstream exhaustive matches must handle the new variant.

### Local commands and verification

[`commands::RunningCommand`](crates/sitta-core/src/commands.rs) runs an absolute executable with explicit arguments and a workspace-relative directory. `start` requires a trusted `CommandPermission`; the core records its policy revision and reason. Call `poll` while active to drain stdout and stderr, then `finish` after the leader exits. Stdin receives EOF. There is no task-duration limit, background polling thread or additional model call. Commands have their own records and share workspace exclusion with provider attempts; they do not add model token usage.

`Store::commands` and `command_output` expose saved invocations, actual exit results and raw output. Each stream retains its last 256 KiB, total byte count and EOF status. Arguments and output are stored locally; environment values are not recorded. Commands inherit the host environment and run without an OS sandbox. The trusted caller must authorize the exact invocation and supply fresh `CommandStop` evidence for any detached or remote work. Model text and exit code zero cannot supply that evidence. Directory checks do not confine filesystem or network access.

`cancel` saves cancellation before signalling and retains the handle if that write fails. `request_command_stop` can persist cancellation through another connection; the owner honors it when polled. Unknown cleanup keeps the workspace blocked. After a host crash or dropped handle, `commands::recover` checks saved process identities without replaying the command. It preserves stored output and cancellation, but recovered commands cannot become passing checks. Lost pipe data remains incomplete. Explicit `resume_task` is required after cancellation.

`record_command_verification(task_id, command_ids, verifier)` builds checks from saved process exit codes. Checks must finish normally with confirmed cleanup and complete pipe draining, examine the same current checkpoint without changing it, and include the latest command. Nonzero exits produce failed verification; cancellation, recovery, incomplete output and changed artifacts cannot produce passing evidence. Starting another command invalidates earlier verification even if its files stay unchanged. `complete_task` rechecks the current artifacts. The existing `record_verification` API remains for trusted external verifiers and must not receive model-reported results.

Fingerprints include generated and untracked files outside `.git`. Checks that create caches or build output inside the workspace therefore need a subsequent stable check, or an explicit command configuration that places those outputs outside it. Git-aware artifact selection is planned. Tests use actual subprocesses for output pressure, cancellation, exec failure, host SIGKILL and recovery. Each provider protocol peer also covers edit → failed command check → repair → passing command check → completion; this flow makes no real model calls.

### Managed Git workspaces

`Store::create_git_task(request, source)` starts a unique `sitta/task-…` branch at the source HEAD in a locked [Git worktree](https://git-scm.com/docs/git-worktree) beside the task database. `create_git_task_from(request, source, base)` selects another local revision, resolved once to a commit. The source branch, index and working files stay untouched. Uncommitted, untracked and ignored source files are not carried over. Git creates the branch and worktree registration; Sitta creates no snapshot commit or private baseline ref. A source that is itself a linked worktree is supported.

Worktree creation is an explicit API choice. Continue the same task and worktree after a pause or provider handoff; do not create one per turn. `create_task` can instead use an existing directory. The intended delivery flow is task branch → verified changes → authorized commit/push/PR → review/merge. No copy-back or cherry-pick into the original working directory is required. The core does not yet automate publishing or PR creation.

Worktrees share objects, ordinary refs, configuration, remotes and hooks. Authorized local commands can affect shared metadata; a worktree is not a security sandbox. Sitta's preparation and diff operations disable hooks, executable filters, external diff drivers and fsmonitor. Automatic Git operations disable lazy fetching and all transport protocols, including on system Git versions that ignore the lazy-fetch setting, so missing promisor objects cannot invoke repository-configured transport helpers. Missing objects fail locally; fetch them through an authorized command before creating a task. Built-in Git attributes such as EOL and encoding conversion still apply. Filter-backed content such as Git LFS remains in its unfiltered representation; fetching or running project extensions requires an authorized command. The worktree lock prevents ordinary pruning/removal, not concurrent file writes.

Managed Git operations disable global/system configuration but retain `HOME` for repository-local includes such as `~/shared.config`. Source discovery and registration use the source's standard configuration with executable extensions disabled. Operations share `<database stem>.git-lock`, inherited by Git children so host death cannot release an unfinished operation. Normal completion unlocks after the Git child stops. Keep this lock file and the database's `.workspaces` directory intact. Provider and local-command cancellation retain their existing supervision rules.

`git_workspace(task_id)` reads the saved location and initially created branch. `recover_git_workspace` validates the directory identities, Git connection, ownership marker and starting commit. It can finish a sealed preparation whose final DB transaction failed. An interrupted checkout stays blocked with its files retained; reopening never retries it or releases a running command's lease. Legacy snapshot tasks require manual export and a new task. Keep repository/worktree paths in place; automatic move/repair and cleanup are not implemented. For manual retirement, preserve needed work and stop all writers before using Git worktree unlock/remove and retiring the task branch. Sitta blocks further use of a removed worktree.

`git_diff(task_id)` compares current files with the selected starting commit, including task commits, staged/unstaged edits and non-ignored new files. It handles binary files, executable bits and file/directory replacements without changing the task index. Git stages the selected paths in one batch using a temporary index and object directory; repeated previews leave no preview objects in the shared repository. The temporary index preserves tracked conversion and mode metadata, including existing CRLF blobs and emulated symlinks, without trusting stat-cache or assume-unchanged flags; custom clean filters remain disabled. This is a working-files preview, not the remote PR comparison, which depends on its base branch and published commits. The patch retains at most 1 MiB and reports full byte count/truncation. Reading it requires no active or unconfirmed writer and checks for concurrent file changes.

Creation requires an existing commit, UTF-8 paths, ordinary files and relative symlinks contained within the worktree. Committed submodules, escaping/absolute links and unsupported paths are rejected; unrelated source index conflicts or untracked nested repositories are not checkout inputs. Task diffs reject conflicted indexes, submodules, nested repositories and special files. Ignored dependencies and local configuration need separate preparation. Source content copying, source-wide hashing and repeated Git hashing processes have been removed. Checkpoints still hash task files to detect changes; this is neither an OS lock nor an atomic snapshot. Large-project and long-running application resource use remain to be measured.

### Model and effort selection

`ExecutionPreferences` gives model and effort independent `Preference::Sitta` or `Preference::Fixed` choices. Both default to Sitta, the core representation of the planned **Default (Recommended)** setting. The task planner supplies a concrete model, effort and reason; `ExecutionSelection::resolve` validates them against the user's choices and the adapter's `capabilities()`. It does not rank models, call another model, or delegate selection to a provider CLI default. The orchestration core supplies later proposals from the active model; initial automatic model ranking and the settings UI remain to be connected.

Adapter catalogs combine equivalent rows for the same provider, account, product and concrete model. Effort-list order does not make equivalent aliases ambiguous; differing capability sets remain blocked. Gemini keeps distinct effort-suffixed model IDs separate and ignores repeated rows for the exact same ID.

Every new `Assignment` requires `selection: Some(...)`. Admission preserves fixed choices and still enforces model, quota, billing and workspace policy. The attempt and task report retain the preferences, selected model, resolved effort and reason across database reopen. Codex and Claude `connect` now read effort from that saved assignment instead of a separate argument and check it against discovery before launching. Codex's unsupported `ultra` level is excluded. Gemini currently selects a concrete model ID with `Effort::ModelDefined`; an independent effort level is rejected. Levels retain provider-specific meanings. These records describe the requested execution configuration, not unobservable internal reasoning.

Model and effort selection does not add a schema migration. Historical assignments without `selection` deserialize as `None` and remain readable; they do not acquire an invented default and cannot authorize new execution. Their existing ownership and cleanup requirements still apply. Callers constructing assignments must supply a resolved selection and remove the old effort argument from Codex/Claude `connect` calls.

### Teams and task selection

[`teams`](crates/sitta-core/src/teams.rs) stores reusable `TeamConfig` revisions with editable roles, functions, orchestration instructions and model/effort preferences. Opening a new or upgraded database creates one recommended default team. `TeamConfig::recommended(name, recommendations, catalog)` supplies starter roles and Align/expression functions; without concrete recommendations, each inherits Sitta model and effort selection. Supplied `TeamRecommendation` values are checked against the caller's discovered model catalog. The core does not discover accounts, rank recommendations or make model calls during team creation. Stored configurations remain independent of later recommendations.

The current store is a single local SQLite database without Sitta user ownership or synchronization. Team IDs and revisions are local to that database; `ModelId.account` identifies a provider account, not a Sitta user. Future product login can retain SQLite, with explicit ownership, account separation and data migration added before multi-user use. Synchronization is a separate decision; the [account design boundaries](docs/implementation-plan.md#로그인-확장을-위한-저장-경계) describe external identities, portable settings and device-local execution state. These boundaries are not implemented account features.

Use `create_team`, `copy_team`, `update_team`, `delete_team` and `set_default_team` to manage configurations. Edits and deletion require the expected `TeamRef` to prevent stale changes. At least one active team must remain; deleting the default requires a replacement in the same transaction. Deletion hides a team from new selections while preserving its revisions. Role and function IDs are independent of their display names; the starter roles are editable data, not required execution stages. A function with `execution: None` needs no model settings and cannot be selected for a model assignment. Function definitions do not install tools, invoke skills or grant execution permissions.

`create_task_with_team(request, workspace, team_id)` and `create_git_task_with_team(request, source, base, team_id)` select a team's current revision; `None` chooses the app default atomically. The existing creation methods also use that default. Each task pins its revision, so later team edits, deletion or default changes do not alter its execution. `select_task_team(task_id, team_id)` explicitly applies the latest active revision while preserving progress and cancellation. It requires a ready, waiting or interrupted task, no active or unconfirmed writer, and unchanged checkpointed artifacts; it creates a checkpoint and invalidates previous verification. An interrupted task still requires explicit resume. Upgraded tasks remain unbound until a team is explicitly selected and retain the existing assignment policy.

`resolve_team_assignment` binds a concrete proposal to its task, role, optional function and optional configured fallback, then checks adapter capabilities. Model and effort resolve independently from function to role to team. `None` inherits, `Some(Preference::Sitta)` explicitly selects automatic mode, and an empty fallback override disables inherited alternatives. The caller chooses a fallback by its saved ID; automatic fallback scheduling remains planned. `start_attempt` checks the saved team again, so omitting or forging proposal preferences cannot bypass fixed settings. An omitted team binding uses the primary configuration for `Assignment.role` in the task's pinned team. Explicit proposal choices may narrow automatic settings and remain recorded, but cannot relax fixed team choices. Existing quota, billing, workspace and adapter checks still apply.

Configurations are stored once per revision. Tasks, checkpoints and assignments retain references; `handoff` loads the pinned configuration for the future planner. Historical JSON gains no invented team. Rust callers constructing `Assignment`, `Task`, `Checkpoint` or `Handoff` must supply the new optional `team` field; missing fields in saved JSON still deserialize. Team management and selection UI, automatic orchestration and tool/skill bindings remain to be connected. The [team tests](crates/sitta-core/tests/teams.rs) cover persistence, concurrent deletion, inheritance, assignment enforcement, cancellation and v8 migration; the provider peer tests check that saved team model/effort choices reach all three adapters without external model calls.

### Codex adapter

[`codex`](crates/sitta-core/src/codex.rs) supports Codex CLI 0.159.0 and 0.159.2 with the validated app-server protocol and managed ChatGPT login. It records the observed CLI version; other versions require validation. Discovery reads account identity, available models and reported quota windows. `CodexDiscovery::read` now takes `&mut Store` first to persist account quota evidence. Same-window high-water marks and rejection evidence survive reconnection and database reopen; missing active windows retain their original observation time. Valid window observations are saved even when included usage is denied or unavailable. Bucket events preserve the latest account permission; only a new account response can restore it. A changed reset blocks until the original window expires, and rejection without reset evidence remains blocked. Each admitted attempt owns one process/thread, reused for sequential turns; each new turn refreshes quota and checks cancellation before submission. Only the `codex` product bucket is mapped. Missing required windows, new unmapped buckets, account changes and unsupported versions block work. The adapter does not invent a five-hour window when the provider reports only a weekly window. Provider-internal calls and delayed quota updates prevent a precise per-call spending cutoff.

Native shell, delegation, plugins, hooks, external notifications and MCP servers are disabled per process and checked before the first turn. Native file access is read-only; writes go through Sitta. The internal dynamic-tool host stays enabled. Sitta's synchronous tools read or replace UTF-8 files up to 256 KiB in existing workspace directories, reject symlinks, parent traversal and `.git` paths, and check the previous file hash before replacement. New files honor the caller's umask; replacements retain their mode. File-tool calls check quota freshness and policy before execution; a rejection saves a stop and interrupts the turn. Writes are serialized with cancellation and checkpoint storage. These checks do not exclude concurrent edits by another application or replace Git isolation. Provider file tools do not expose command execution, directory creation, deletion, binary files or interactive approvals.

Callers must pump `next_event`, save cancellation through `interrupt`, observe the terminal turn, then call `close`. Interruption acknowledgement alone is insufficient: closing checks thread idleness, background-terminal cleanup, protocol state, output EOF and the owned process group. Unknown writers or lost connections keep the lease blocked. Saved state supports inspection and handoff, not automatic replay or resumption of an ephemeral provider thread. Text streams are bounded and are not persisted; usage is cumulative, unreported values stay unknown, and provider completion does not complete the task.

To opt into the real subscription test, set an absolute path to the supported official client and explicitly choose an available model. This consumes subscription usage and checks only a small temporary project:

```sh
SITTA_CODEX_BIN=/absolute/path/to/codex SITTA_CODEX_MODEL=gpt-6-astra \
  cargo test --workspace --locked codex::tests::live_subscription_edit_reuse_and_cancel -- --ignored --nocapture
```

Current results and limits are recorded in [integration findings](docs/integration-notes.md).

### Claude adapter

[`claude`](crates/sitta-core/src/claude.rs) supports Claude Code 2.1.286 with its existing first-party Pro/Max login. Rust speaks the CLI's SDK control protocol directly; the product does not bundle Node or the Agent SDK. The public SDK 0.3.286 types and actual CLI frames are the compatibility reference. Account discovery, model/effort selection, experimental quota reads, streaming events, SDK-hosted MCP file tools and cancellation connect to the same task store and macOS supervisor as Codex. Only Pro was tested on a real account.

Quota traffic remains enabled; automatic updates, error reporting and telemetry are disabled separately. The broad `CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC` flag suppresses quota reads in the supported CLI and is not set. Both five-hour and weekly caps are required. Server `limits` rows are accepted only for the same unscoped session and weekly meters; unknown scopes block admission, and `is_active=false` does not waive a limit. Every turn refreshes observations; account snapshots preserve the highest observed use across connections until reset. A changed reset identity, an unsupported active window, or observed overage enabled/unknown blocks admission. Rejection evidence retains its original expiry across refreshed windows, so cached reads cannot clear it early or extend it indefinitely. A missing overage field retains its previous timestamp and expires under policy. These timestamps measure receipt time: the CLI does not provide source freshness, and other clients or internal calls can advance usage before an event arrives. There is no verified per-run switch that prevents extra billing on an overage-enabled account, so those accounts are rejected.

The CLI runs with native tools, customizations, the two observed built-in plugins, hooks, external MCP, Chrome, prompt suggestions and automatic memory disabled. Automatic model switching and fallback chains are disabled with `switchModelsOnFlag=false` and `fallbackModel=[]`; the adapter verifies these effective settings before any turn. It also checks the emitted tool/plugin lists. Only Sitta's two synchronous file tools are allowed; they share the path, hash, cancellation and checkpoint checks described above. A failed quota check at a file-tool boundary saves a stop and interrupts the turn before replying; a later assignment obtains new evidence through preflight. Unexpected tools, background tasks, another model or protocol errors retain ownership after local cleanup. This is a file-only capability contract, not an OS security sandbox.

Call `next_event` while running, `interrupt` to save cancellation before sending it, and `close` after a terminal result or confirmed queue cancellation. Release requires cancellation of queued work, output EOF and physical process cleanup, with no contrary writer evidence. Saved state supports inspection and handoff, not session replay. Cumulative `modelUsage` replaces earlier readings; cache reads and creation are input details, estimated API prices are not subscription invoices, and missing/failed reports stay incomplete. Helpers outside the provider's reported pipeline are not accounted for by this meter.

```sh
SITTA_CLAUDE_BIN=/absolute/path/to/claude SITTA_CLAUDE_MODEL=claude-sonnet-5-5 \
  cargo test --workspace --locked claude::tests::live_subscription_edit_reuse_and_cancel -- --ignored --nocapture
```

This opt-in test consumes subscription usage in a temporary project. Its caps and timeouts bound the fixture; they are not product task limits. See [the observed results](docs/integration-notes.md#제품-claude-어댑터-검증).

### Gemini adapter

[`gemini`](crates/sitta-core/src/gemini.rs) supports Antigravity CLI 1.2.14 with its existing personal subscription login. Discovery reads the live Gemini model list, `/config` and `/usage`. It compares a digest of the CLI's consumer-authentication diagnostic across discovery, quota reads and the execution process. The raw email and diagnostics are not persisted. Missing identity, other authentication methods, unknown quota windows and account changes block work. The reported `gemini-weekly` bucket is separate from third-party models; a five-hour window is not invented when absent. Same-window high-water marks and unsupported-window rejections survive reconnection. A cached supported response cannot clear a rejection before all reported windows expire; missing reset evidence prevents automatic clearance.

Each attempt uses a private configuration and empty working directory, with `useG1Credits=false`, no external MCP, and a custom agent restricted to `finish`. A macOS `sandbox-exec` profile prevents writes outside private runtime data, protects configuration and the empty working directory, and denies executable launches except the pinned CLI and its Keychain helper. This is a write/exec boundary, not a general network or confidential-data sandbox. The undocumented `--gemini_dir`/`--app_data_dir` flags and authentication diagnostic format are pinned compatibility dependencies. The CLI's initial tool list is global and does not prove the custom agent's effective tools; the immutable agent definition, version check and runtime checks provide that contract.

The model returns structured read/write proposals. Sitta executes them through the same synchronous file tools used by the other adapters, then the caller invokes `continue_turn` for the tool results. If a combined reply exceeds the transport limit, selected reads return an explicit smaller-batch retry error; retained contents and write receipts stay complete. Each submission and file batch refreshes quota; no additional orchestration model is involved. `next_event` emits text, usage, quota, file changes and terminal turns. Wait for a terminal turn before submitting another prompt. `interrupt` persists the stop before signalling or discarding pending results; `close` requires a terminal result, drained output and owned process cleanup. A separate quota lookup failure after a valid terminal result stops file work and permits fallback after cleanup. Protocol loss or unexpected tools keep the workspace blocked. Provider completion does not complete the task.

Usage replaces a single cumulative session meter. The CLI's net input plus cache reads becomes Sitta's total input; thinking is already included in output. Missing cancellation usage remains unknown. The CLI can make internal calls before the next quota refresh, so the configured cap is an admission threshold rather than an exact spending cutoff. Temporary provider conversation data is removed with the connection; saved Sitta state supports handoff, not automatic session replay.

```sh
SITTA_GEMINI_BIN=/absolute/path/to/agy SITTA_GEMINI_MODEL=gemini-3.8-flash-low \
  cargo test --workspace --locked gemini::tests::live_subscription_edit_reuse_and_cancel -- --ignored --nocapture
```

This opt-in test consumes subscription usage in a temporary project. Its policy and deadlines bound the fixture, not product tasks. See [the observed results](docs/integration-notes.md#제품-gemini-어댑터-검증).

### Provider handoff tests

[`provider_handoff`](crates/sitta-core/tests/provider_handoff.rs) exercises the three product adapters through child-process protocol peers. The default suite checks all six directed transitions, database reopen, file and checkpoint continuity, per-attempt usage, quota fallback, explicit resume after cancellation, and blocked reassignment when provider cleanup is unconfirmed. Codex and Claude reuse their existing Python peers; the Gemini peer is compiled with the macOS Command Line Tools so its real executable sandbox remains enabled. These peers make no model calls.

The opt-in test checks metadata from all three providers before the first model request, then uses seven fresh provider processes in this order: Codex → Gemini → Claude → Codex → Claude → Gemini → Codex. Each extends the same Python expression through Sitta file tools. The caller reopens the database between attempts, checks the generated AST without executing it, and binds final verification to the checked workspace revision. See [observed results and remaining validation](docs/integration-notes.md#세-제품-어댑터의-인계-검증).

```sh
SITTA_CODEX_BIN=/absolute/path/to/codex SITTA_CODEX_MODEL=gpt-6-astra \
SITTA_GEMINI_BIN=/absolute/path/to/agy SITTA_GEMINI_MODEL=gemini-3.8-flash-low \
SITTA_CLAUDE_BIN=/absolute/path/to/claude SITTA_CLAUDE_MODEL=claude-sonnet-5-5 \
  cargo test --workspace --locked --test provider_handoff live_all_six_adapter_handoffs -- --ignored --nocapture
```

This test consumes all three subscriptions. Its fixed route, 80% admission caps and deadlines belong to the fixture; they do not select models or limit tasks in the product. It checks explicit handoff, not automatic scheduling or host-crash recovery.

## Name

Sitta takes its name from the nuthatch genus: a small, agile bird.

## License

A license has not yet been selected.
