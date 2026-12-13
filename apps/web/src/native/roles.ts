import { arr, bool, int, lit, nullable, obj, oneOf, optional, record, str, type Infer } from "./schema";

export const ExecutionReference = obj({ id: int, revision: int });
export type ExecutionReference = Infer<typeof ExecutionReference>;

export const ModelIdentity = obj({ provider: str, account: str, product: str, model: str });
export type ModelIdentity = Infer<typeof ModelIdentity>;

export const RoleReference = obj({ id: int, revision: int });
export type RoleReference = Infer<typeof RoleReference>;

export const RoleSymbol = lit(
  "compass", "code", "sparkles", "pen", "brush", "eye", "flask", "book", "bug", "layers", "nodes", "cursor",
  "magnifying_glass", "shield_check", "rocket",
);
export type RoleSymbol = Infer<typeof RoleSymbol>;

export const RoleFunction = obj({ id: str, name: str, instructions: str, calls_model: bool });
export type RoleFunction = Infer<typeof RoleFunction>;

// Only advertised and verified speeds are selectable.
export const Speed = lit("standard", "fast", "ultrafast");
export type Speed = Infer<typeof Speed>;

// A level the model advertises, or the model's own choice. Older records store
// a bare level string.
export const Effort = oneOf(
  str,
  obj({ kind: lit("level"), value: str }),
  obj({ kind: lit("model_defined") }),
);
export type Effort = Infer<typeof Effort>;

export const EffortSupport = oneOf(
  obj({ kind: lit("levels"), values: arr(str) }),
  obj({ kind: lit("model_defined") }),
);
export type EffortSupport = Infer<typeof EffortSupport>;

export const EffortPreference = oneOf(obj({ mode: lit("auto") }), obj({ mode: lit("fixed"), value: Effort }));
export type EffortPreference = Infer<typeof EffortPreference>;

export const ModelPreference = oneOf(obj({ mode: lit("auto") }), obj({ mode: lit("fixed"), value: ModelIdentity }));
export type ModelPreference = Infer<typeof ModelPreference>;

// Edits must preserve hidden execution attributes and function metadata.
export const RoleDefinition = obj({
  // Internal tool requirement, preserved through edits, not a user permission.
  // Missing on historical roles means false.
  requires_computer_use: optional(bool),
  fresh_session: optional(bool),
  speed: Speed,
  model: optional(ModelIdentity),
  effort: optional(Effort),
  name: str,
  // One line on what the role does, which the user can change; a default role
  // starts with Bremen's text. Missing or null when the role has none.
  description: optional(str),
  instructions: str,
  symbol: RoleSymbol,
  functions: arr(RoleFunction),
});
export type RoleDefinition = Infer<typeof RoleDefinition>;

// `built_in` is the default name of a role seeded as a default role, kept
// when the user renames it; null for a role the user made. `default` is what
// Bremen wrote for that default role, which Teams compares the role with and
// Reset to default brings back; null for a role the user made.
export const RoleRevision = obj({
  reference: RoleReference,
  definition: RoleDefinition,
  built_in: optional(str),
  default: optional(obj({ name: str, description: nullable(str), instructions: str })),
});
export type RoleRevision = Infer<typeof RoleRevision>;

// A saved team's own values for one role. `added` instructions follow the
// shared role's; `instructions`, saved before `added` existed, replace them
// until the user switches them to `added`. At most one of the two is set. The
// model and its effort change together as `run`. The host drops values equal
// to the shared role's and blank added instructions.
export const RoleOverride = obj({
  instructions: optional(str),
  added: optional(str),
  run: optional(obj({ model: ModelIdentity, effort: Effort })),
});
export type RoleOverride = Infer<typeof RoleOverride>;

export const ModelCapability = obj({
  model: ModelIdentity,
  effort: EffortSupport,
  // CLI-advertised default; absent when the CLI or older settings omit it.
  default_effort: optional(Effort),
  // Excluded efforts/speeds stay in core admission; only selectable values cross Native.
  speeds: arr(Speed),
  // User-chosen connection name, for display only. Identity always includes account.
  account_label: optional(str),
});
export type ModelCapability = Infer<typeof ModelCapability>;

const Preferences = obj({ model: ModelPreference, effort: EffortPreference });

// Shared by a single role, a saved team and an ad-hoc role composition.
export const ExecutionSnapshot = obj({
  reference: ExecutionReference,
  config: obj({
    name: str,
    instructions: str,
    // Historical snapshots may be unbound or use a different lead. Current saved crews use Lead.
    orchestrator: optional(str),
    preferences: optional(Preferences),
    roles: arr(obj({
      id: str,
      definition: optional(RoleReference),
      name: str,
      instructions: str,
      symbol: RoleSymbol,
      required: bool,
      // A model/effort mismatch blocks new tasks until the user selects a supported value.
      effort_requires_selection: bool,
      // The team's own values; `instructions` already includes them. Absent
      // when the role runs with its shared values.
      custom: optional(RoleOverride),
      // Present only in a task snapshot; a saved crew uses its role definition.
      execution: optional(obj({
        model: optional(ModelPreference),
        effort: optional(EffortPreference),
        // The role speed pinned when the task started; older snapshots may omit it.
        speed: optional(Speed),
      })),
    })),
    // auto: started by Auto; the Lead alone until the user approves its team.
    composition: lit("saved_team", "ad_hoc", "auto"),
    // Explicit limit-answer changes for this task; the original configuration stays pinned.
    runtime_models: optional(record(Preferences)),
  }),
  // A task snapshot only: the saved team this task's team was saved as, while
  // the task's team has not changed since.
  saved_as: optional(nullable(obj({ team_id: int, name: str }))),
  // When the saved team was first saved, with any of its revisions. Absent for
  // a task's private team and for teams saved before Bremen recorded it.
  saved_ms: optional(int),
  // A task snapshot only, by role id: where the role's model comes from.
  // task: changed in this task or given when its team was approved; team:
  // the saved team's own; role: the role's own.
  model_sources: optional(record(lit("role", "team", "task"))),
});
export type ExecutionSnapshot = Infer<typeof ExecutionSnapshot>;

// One pickable team: a single role or a saved team. Screens call it a team;
// "crew" is the code and wire name.
export const Crew = oneOf(
  obj({ kind: lit("role"), value: RoleRevision }),
  obj({ kind: lit("team"), value: ExecutionSnapshot }),
);
export type Crew = Infer<typeof Crew>;

export const CrewsReply = obj({
  crews: arr(Crew),
  models: arr(ModelCapability),
});
export type CrewsReply = Infer<typeof CrewsReply>;

// What saved roles and teams have done, counted by the core from saved calls
// with no model call. Calls from deleted tasks stay as numbers. A call whose
// pinned team no longer names its role counts nowhere.
export const CallTotals = obj({
  calls: int,
  failed: int,
  // Start to end of every finished call, summed; running calls add nothing.
  active_ms: int,
  // The reported sum; null when no call reported. incomplete means some call
  // did not report, so the sum is a lower bound and is never filled with 0.
  tokens: optional(int),
  tokens_incomplete: bool,
});
export type CallTotals = Infer<typeof CallTotals>;

export const RecordBook = obj({
  roles: arr(obj({
    role_id: int,
    tasks: int,
    // Per provider and model, in the order the role first used them.
    models: arr(obj({ model: ModelIdentity, totals: CallTotals })),
    // Start of every call, oldest first: the role's call count and calendar.
    starts: arr(int),
  })),
  // Saved teams count only tasks that ran with them, not Auto or single roles.
  teams: arr(obj({
    team_id: int,
    tasks: int,
    // Start of each member's calls in this team, oldest first.
    members: arr(obj({ role_id: int, starts: arr(int) })),
  })),
});
export type RecordBook = Infer<typeof RecordBook>;

// The AGENTS.md and CLAUDE.md at the root of the folder a saved team last ran
// in, which the CLIs read themselves; null for a team that never ran in a folder.
export const RepoFiles = nullable(obj({ folder: str, files: arr(str) }));
export type RepoFiles = Infer<typeof RepoFiles>;
