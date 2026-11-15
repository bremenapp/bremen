// The question and approval sheet's rules, kept apart from the sheet so tests
// reach them.
import { basename } from "./format";
import { validate, type JSONValue } from "../native/schema";
import { ApprovalRequest, type QuestionOption } from "../native/types";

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
export function approvalView(detail: JSONValue): ApprovalView {
  const request = validate(ApprovalRequest, at(detail, "request"));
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
