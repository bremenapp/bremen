// The question and approval sheet's rules, kept apart from the sheet so tests
// reach them.
import type { LimitPick } from "./effort";
import { basename } from "./format";
import type { TaskActionName } from "./model";
import { ContractError, validate, type JSONValue } from "../native/schema";
import type { TeamApproval } from "../native/requests";
import { ApprovalRequest, type ApprovalPrompt, type LimitQuestion, type ControlSnapshot, type Effort, type ModelIdentity, type QuestionOption, type RoleReference, type RoleSymbol, type TeamProposal } from "../native/types";

// Reading a provider's loosely typed request detail.
type Loose = { readonly [key: string]: JSONValue } | undefined;
export const at = (value: JSONValue | undefined, key: string): JSONValue | undefined =>
  value && typeof value === "object" && !Array.isArray(value) ? (value as Loose)?.[key] : undefined;
export const text = (value: JSONValue | undefined): string => (typeof value === "string" ? value : "");
export const items = (value: JSONValue | undefined): readonly JSONValue[] => (Array.isArray(value) ? value : []);
export const flag = (value: JSONValue | undefined): boolean => value === true;

// How the approval sheet shows a request: its title, the provider's reason,
// one row per line (a fog label and the text), and the text Copy gives.
export type ApprovalRow = { label: string; text: string; clamp: boolean };
export type ApprovalView = { title: string; reason: string | null; rows: ApprovalRow[]; copy: string };
const approvalTitles = { command: "Run a command", file: "Change a file", access: "Allow access", tool: "Allow this action?" };
// A request the screen cannot read still asks: the provider's params as they
// came (else the whole detail), so the user can read them and allow or deny.
export function approvalView(detail: JSONValue): ApprovalView {
  let request: ApprovalRequest;
  try {
    request = validate(ApprovalRequest, at(detail, "request"));
  } catch (error) {
    if (!(error instanceof ContractError)) throw error;
    const raw = JSON.stringify(at(detail, "params") ?? detail, null, 2);
    return { title: approvalTitles.tool, reason: null, rows: [{ label: "", text: raw, clamp: true }], copy: raw };
  }
  const said = (line: { kind: string; target: string }) => [line.kind, line.target].filter(Boolean).join(" ");
  if (request.kind === "command") {
    const folder = basename(request.cwd ?? "");
    const command = request.lines.map((line) => line.target).join("\n");
    return { title: approvalTitles.command, reason: request.reason, copy: command,
      rows: [{ label: folder ? `${folder} $` : "", text: command, clamp: true }] };
  }
  const rows = request.lines.map((line) => ({ label: line.kind, text: line.target, clamp: false }));
  if (request.input) rows.push({ label: "", text: request.input, clamp: true });
  return { title: approvalTitles[request.kind], reason: request.reason, rows,
    copy: [...request.lines.map(said), request.input ?? ""].filter(Boolean).join("\n") };
}

// The draft a question shows: only the selected option's. With no selection,
// including while an answer is typed, the first draft offered.
export function questionDraft(options: readonly QuestionOption[], chosen: number | null): string | null {
  const draft = chosen !== null ? options[chosen]?.preview : options.find((o) => o.preview != null)?.preview;
  return draft ?? null;
}

// ---- Drafts ------------------------------------------------------------------

// What the user has chosen and written on a sheet, kept by the app per task
// while that sheet's request stands, so hiding the sheet, opening a role
// conversation or another task keeps it. Never saved.
export type FieldValue =
  | { kind: "text"; text: string } | { kind: "flag"; flag: boolean } | { kind: "choice"; value: string }
  | { kind: "choices"; values: readonly string[] };
export class SheetDraft {
  // A platform form's fields or questions, by name or question ID.
  values = new Map<string, FieldValue>();
  // An MCP link the user opened.
  opened = false;
  // The chosen row, and the user's own words.
  chosen: number | null = null;
  typed = "";
  // A team proposal's rows once edited, and whether its push line is Ask me.
  team: TeamRow[] | null = null;
  askPush = false;
  // A usage limit question's pick and the effort for another model.
  pick: LimitPick | null = null;
  effort: Effort | null = null;
  // The limit answer also goes to the tasks stopped by the same cause (E40).
  sameCause = true;
  // The sheet is folded under its head.
  collapsed = false;
  constructor(readonly key: string) {}
  // A row and the user's own words exclude each other.
  choose(index: number): void {
    this.chosen = index;
    this.typed = "";
  }
  type(text: string): void {
    this.typed = text;
    if (text) this.chosen = null;
  }
}

export type QuestionKey = "question" | "id";
export function answerFormat(kind: string): "schema" | QuestionKey | null {
  switch (kind) {
    case "mcp_elicitation": return "schema";
    case "codex_user_input": return "id";
    case "claude_user_input": return "question";
    default: return null;
  }
}

// The first request owns the sheet. Keep the others in order so their drafts
// survive while a higher-priority request is in front of them.
export type ActiveSheet =
  | { kind: "form"; format: "schema" | QuestionKey; prompt: ApprovalPrompt }
  | { kind: "approval" | "cleanup"; prompt: ApprovalPrompt }
  | { kind: "recovery"; detail: JSONValue }
  | { kind: "conflict" }
  | { kind: "limit"; limit: LimitQuestion }
  | { kind: "team"; proposal: TeamProposal; whole: boolean }
  | { kind: "question"; question: string; options: readonly QuestionOption[]; rounds: number | null };

function* requests(control: ControlSnapshot): Generator<ActiveSheet> {
  const prompt = control.pending;
  if (prompt) {
    const format = answerFormat(prompt.kind);
    if (format) yield { kind: "form", format, prompt };
    else yield { kind: prompt.kind.includes("cleanup") ? "cleanup" : "approval", prompt };
  }
  if (control.recovery && !control.running) yield { kind: "recovery", detail: control.recovery_detail };
  if (control.workspace_conflict != null) yield { kind: "conflict" };
  if (control.limit_question) yield { kind: "limit", limit: control.limit_question };
  if (control.team_proposal) yield { kind: "team", proposal: control.team_proposal, whole: control.awaiting_team };
  else if (control.question != null && control.question_options.length) {
    yield { kind: "question", question: control.question, options: control.question_options, rounds: control.question_loop_rounds ?? null };
  }
}

export function activeSheet(control: ControlSnapshot | null): ActiveSheet | null {
  if (control) for (const request of requests(control)) return request;
  return null;
}

// Only a change of request resets the draft. Usage figures can change while
// the same role, model and window wait for the same limit.
function draftKey(control: ControlSnapshot, request: ActiveSheet): string {
  switch (request.kind) {
    case "form": case "approval": case "cleanup":
      return `pending ${request.prompt.kind} ${request.prompt.id} ${JSON.stringify(request.prompt.detail)}`;
    case "recovery": return `recovery ${JSON.stringify(control.recovery)}`;
    case "conflict": return `conflict ${control.workspace_conflict}`;
    case "limit": return `limit ${request.limit.role} ${JSON.stringify(request.limit.model)} ${request.limit.window ?? ""}`;
    case "team": return `team ${control.workflow_revision}`;
    case "question": return `question ${control.workflow_revision} ${request.question}`;
  }
}

export function sheetKey(control: ControlSnapshot): string | null {
  const request = activeSheet(control);
  return request && draftKey(control, request);
}
export function sheetKeys(control: ControlSnapshot): string[] {
  return Array.from(requests(control), (request) => draftKey(control, request));
}

// ---- Approvals ----------------------------------------------------------------

export type ApprovalChoice = { label: string; response: JSONValue | null };
export function approvalChoices(detail: JSONValue): ApprovalChoice[] {
  return items(at(detail, "choices")).map((c) => ({ label: text(at(c, "label")), response: at(c, "response") ?? null }));
}
// The platform's plain decline, which carries the user's words to the role;
// never a choice that stops the turn. A permission request declines by
// granting nothing.
export function declineChoice(choices: readonly ApprovalChoice[]): ApprovalChoice | undefined {
  return choices.find((c) => {
    const response = c.response ?? undefined;
    const permissions = at(response, "permissions");
    return text(at(response, "decision")) === "decline"
      || (text(at(response, "behavior")) === "deny" && !flag(at(response, "interrupt")))
      || (permissions !== undefined && typeof permissions === "object" && permissions !== null && !Array.isArray(permissions)
        && Object.keys(permissions).length === 0);
  });
}
// How the approval sheet lays out the platform's choices: the ones that allow
// (the first is the main button, the rest open from its menu) and the ones that
// refuse as buttons beside it. A choice refuses as the core reads it (cancel,
// decline, no permissions granted, a denying network rule) or as Claude's deny.
// Indices into the choices, in the platform's order.
export function approvalLayout(choices: readonly ApprovalChoice[]): { allow: number[]; refuse: number[] } {
  const refuses = (c: ApprovalChoice) => {
    const response = c.response ?? undefined;
    const decision = text(at(response, "decision"));
    const permissions = at(response, "permissions");
    return decision === "decline" || decision === "cancel" || text(at(response, "behavior")) === "deny"
      || (permissions !== null && typeof permissions === "object" && !Array.isArray(permissions) && Object.keys(permissions).length === 0)
      || text(at(at(at(at(response, "decision"), "applyNetworkPolicyAmendment"), "network_policy_amendment"), "action")) === "deny";
  };
  const indices = choices.map((_, index) => index);
  return { allow: indices.filter((i) => !refuses(choices[i]!)), refuse: indices.filter((i) => refuses(choices[i]!)) };
}
// The action an approval sheet sends: the user's words with the decline, else
// the chosen platform choice, else plain allow or deny when the platform gave
// no choices. Null until there is something to send.
export function approvalAnswer(choices: readonly ApprovalChoice[], chosen: number | null, typed: string): TaskActionName | null {
  const own = typed.trim();
  const decline = declineChoice(choices);
  if (decline && own) return { kind: "respondNative", response: decline.response, instructions: own };
  if (chosen === null) return null;
  if (choices.length === 0) return { kind: "respond", accept: chosen === 0 };
  const choice = choices[chosen];
  return choice ? { kind: "respondNative", response: choice.response } : null;
}

// ---- Platform forms and questions ----------------------------------------------

export interface Field {
  readonly name: string;
  readonly title: string;
  readonly note: string;
  readonly required: boolean;
  readonly kind: "text" | "number" | "integer" | "flag" | "choice" | "choices";
  readonly options: readonly { value: string; title: string }[];
  readonly hint: string;
}

export function answered(value: FieldValue | undefined): boolean {
  if (!value) return false;
  switch (value.kind) {
    case "text": return value.text.trim() !== "";
    case "choices": return value.values.length > 0;
    default: return true;
  }
}
// Only what the user entered; the core checks types, ranges and choices.
function fieldJSON(value: FieldValue | undefined, field: Field): JSONValue | undefined {
  if (!value || !answered(value)) return undefined;
  switch (value.kind) {
    case "text": {
      const trimmed = value.text.trim();
      if (field.kind === "integer" && /^[+-]?\d+$/.test(trimmed)) return Number(trimmed);
      if (field.kind === "number" && trimmed !== "" && Number.isFinite(Number(trimmed))) return Number(trimmed);
      // The core names the field it rejects.
      return field.kind === "number" || field.kind === "integer" ? trimmed : value.text;
    }
    case "flag": return value.flag;
    case "choice": return value.value;
    case "choices": return field.options.map((o) => o.value).filter((v) => value.values.includes(v));
  }
}
function options(schema: JSONValue | undefined): Field["options"] {
  const titles = items(at(schema, "enumNames")).map(text);
  const plain = items(at(schema, "enum")).map((value, index) => ({ value: text(value), title: titles[index] ?? text(value) }));
  const named = [...items(at(schema, "oneOf")), ...items(at(schema, "anyOf"))].map((option) => ({
    value: text(at(option, "const")), title: text(at(option, "title")) || text(at(option, "const")),
  }));
  return [...plain, ...named];
}
// Required fields first in the server's order, then the rest by name.
export function parseFields(schema: JSONValue | undefined): Field[] {
  const properties = at(schema, "properties");
  if (!properties || typeof properties !== "object" || Array.isArray(properties)) return [];
  const all = properties as { readonly [key: string]: JSONValue };
  const required = items(at(schema, "required")).map(text);
  const names = [...required.filter((n) => n in all), ...Object.keys(all).filter((n) => !required.includes(n)).sort()];
  return names.map((name) => {
    const field = all[name];
    const choices = options(field);
    const type = text(at(field, "type"));
    const kind: Field["kind"] = type === "boolean" ? "flag" : type === "number" ? "number" : type === "integer" ? "integer"
      : type === "array" ? "choices" : choices.length ? "choice" : "text";
    const fallback = at(field, "default");
    return {
      name, title: text(at(field, "title")) || name, note: text(at(field, "description")), required: required.includes(name), kind,
      options: kind === "choices" ? options(at(field, "items")) : choices,
      hint: typeof fallback === "string" || typeof fallback === "number" ? String(fallback) : "",
    };
  });
}

// The content an MCP form sends: only the fields the user entered.
export function formContent(fields: readonly Field[], values: ReadonlyMap<string, FieldValue>): Record<string, JSONValue> {
  const content: Record<string, JSONValue> = {};
  for (const field of fields) {
    const value = fieldJSON(values.get(field.name), field);
    if (value !== undefined) content[field.name] = value;
  }
  return content;
}

// A platform's own questions: Codex's requestUserInput or Claude's
// AskUserQuestion. Codex keys answers by question ID, Claude by question text.
export function userQuestions(detail: JSONValue, key: QuestionKey): readonly JSONValue[] {
  const params = at(detail, "params");
  return items(at(key === "question" ? at(params, "input") : params, "questions"));
}
export function questionKey(question: JSONValue, key: QuestionKey): string {
  return text(at(question, key));
}
export function userInputContent(questions: readonly JSONValue[], key: QuestionKey, values: ReadonlyMap<string, FieldValue>): JSONValue {
  const answers: Record<string, JSONValue> = {};
  for (const question of questions) {
    const id = questionKey(question, key);
    const value = values.get(id);
    const answer = value?.kind === "text" ? value.text : value?.kind === "choice" ? value.value : null;
    if (answer !== null) answers[id] = key === "question" ? answer : { answers: [answer] };
  }
  return { answers };
}

// ---- Team proposals ---------------------------------------------------------------

export interface TeamRow {
  readonly key: string;
  // Index into the proposal, for a role the Lead proposed.
  readonly proposed?: number;
  // A saved role; a proposed role without one is new.
  readonly role: RoleReference | null;
  readonly name: string;
  readonly symbol: RoleSymbol;
  readonly reason: string;
  readonly model: ModelIdentity | null;
  readonly effort: Effort | null;
}
export function proposalRows(proposal: TeamProposal): TeamRow[] {
  return proposal.roles.map((role, index) => ({
    key: `p${index}`, proposed: index, role: role.role, name: role.name, symbol: role.symbol,
    reason: role.reason, model: role.model, effort: role.effort,
  }));
}
// The team Approve sends; the core finds a proposed role by its index alone.
// Null while a row has no model.
export function teamApproval(rows: readonly TeamRow[]): TeamApproval | null {
  if (rows.length === 0 || rows.some((row) => row.model === null)) return null;
  return {
    roles: rows.map((row) => ({
      proposed: row.proposed, role: row.proposed === undefined ? row.role ?? undefined : undefined,
      model: row.model!, effort: row.effort ?? { kind: "model_defined" },
    })),
  };
}

// Keys 1–9: the option a number key chooses among `count`, or null.
export function numberChoice(key: string, count: number): number | null {
  return /^[1-9]$/.test(key) && Number(key) <= count ? Number(key) - 1 : null;
}
// The question keys 1–9 answer: the one that has the keyboard, else the first
// unanswered one, else the first; null when there is none.
export function numberedQuestion(focused: number | null, answers: readonly boolean[]): number | null {
  if (focused !== null && focused >= 0 && focused < answers.length) return focused;
  if (answers.length === 0) return null;
  const open = answers.indexOf(false);
  return open === -1 ? 0 : open;
}
