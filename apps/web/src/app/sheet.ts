// The question and approval sheet's rules, kept apart from the sheet so tests
// reach them.
import type { JSONValue } from "../native/schema";
import type { QuestionOption } from "../native/types";

// Reading a provider's loosely typed request detail.
type Loose = { readonly [key: string]: JSONValue } | undefined;
export const at = (value: JSONValue | undefined, key: string): JSONValue | undefined =>
  value && typeof value === "object" && !Array.isArray(value) ? (value as Loose)?.[key] : undefined;
export const text = (value: JSONValue | undefined): string => (typeof value === "string" ? value : "");
export const items = (value: JSONValue | undefined): readonly JSONValue[] => (Array.isArray(value) ? value : []);
export const flag = (value: JSONValue | undefined): boolean => value === true;

// A Claude tool's input: under params in can_use_tool requests, at the top in older records.
export function toolInput(detail: JSONValue): JSONValue | undefined {
  const params = at(detail, "params");
  return at(params, "input") ?? at(detail, "input");
}
// Why the platform asks: its own reason or the tool's description.
export function approvalReason(detail: JSONValue): string | null {
  const said = [text(at(at(detail, "params"), "reason")), text(at(toolInput(detail), "description"))].find((t) => t !== "") ?? null;
  // Claude runs sandboxed Bash without asking, so its Bash approvals are retries outside the sandbox.
  if (!flag(at(toolInput(detail), "dangerouslyDisableSandbox"))) return said;
  return ["Runs outside Claude Code's sandbox.", said].filter(Boolean).join(" ");
}

// The draft a question shows: only the selected option's. With no selection,
// including while an answer is typed, the first draft offered.
export function questionDraft(options: readonly QuestionOption[], chosen: number | null): string | null {
  const draft = chosen !== null ? options[chosen]?.preview : options.find((o) => o.preview != null)?.preview;
  return draft ?? null;
}
