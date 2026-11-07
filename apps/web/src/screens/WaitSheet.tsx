// One sheet for everything that waits for the user, in the composer's place:
// who asks, what, the choices by number, and one Answer. No choice is picked
// ahead of the user. Keys 1–9 choose, ↩ answers.
import type { ComponentChildren } from "preact";
import { useEffect, useRef, useState } from "preact/hooks";
import { AppModel, answersInCard, type ElicitationDraft, type FieldValue } from "../app/model";
import { basename } from "../app/format";
import { DraftPreview } from "../ui/FilePreview";
import { useStore } from "../app/store";
import type { JSONValue } from "../native/schema";
import type { ApprovalPrompt, QuestionOption } from "../native/types";
import { Button, Icon, SendButton } from "../ui/common";
import { modal } from "../ui/Modal";
import { RoleTile } from "../ui/RoleTile";
import { composingKey, sendsOnReturn } from "../ui/sendsOnReturn";
import { native } from "../native/host";
import { autosize } from "../ui/messageBox";
import { LimitCard } from "./LimitCard";

type Loose = { readonly [key: string]: JSONValue } | undefined;
const at = (value: JSONValue | undefined, key: string): JSONValue | undefined =>
  value && typeof value === "object" && !Array.isArray(value) ? (value as Loose)?.[key] : undefined;
const text = (value: JSONValue | undefined): string => (typeof value === "string" ? value : "");
const items = (value: JSONValue | undefined): readonly JSONValue[] => (Array.isArray(value) ? value : []);
const flag = (value: JSONValue | undefined): boolean => value === true;

export function WaitSheet({ model }: { model: AppModel }) {
  const s = useStore(model.store, (state) => state);
  const who = model.askingRole(s);
  const [collapsed, setCollapsed] = useState(false);
  const key = `${s.control?.pending?.id ?? 0}-${s.control?.question ?? ""}`;
  useEffect(() => setCollapsed(false), [key]);
  return (
    <div class="wait-sheet">
      <button type="button" class="wait-head" onClick={() => setCollapsed(!collapsed)}
        aria-label={collapsed ? `Show ${who.name}'s request` : `Hide ${who.name}'s request`}>
        <RoleTile symbol={who.symbol} size={22} />
        <span class="wait-who">{who.name}</span>
        {(s.control?.queued_requests ?? 0) > 0 ? <span class="wait-more">+{s.control?.queued_requests}</span> : null}
        <span class="spacer" />
        <span class={`wait-chevron${collapsed ? " collapsed" : ""}`}><Icon name="chevronDown" size={9} weight={1.2} /></span>
      </button>
      {collapsed ? null : <SheetContent key={key} model={model} />}
    </div>
  );
}

function SheetContent({ model }: { model: AppModel }) {
  const s = useStore(model.store, (state) => state);
  const control = s.control;
  const prompt = control?.pending ?? null;
  const respond = (decision: "accept" | "decline", content?: JSONValue | null) =>
    model.action({ kind: "respondElicitation", decision, content });
  if (prompt && prompt.kind === "mcp_elicitation" && s.selected !== null) {
    return <ElicitationCard detail={prompt.detail} respond={respond} enabled={model.canAct(s)}
      draft={model.elicitationDraft(s.selected, prompt)} />;
  }
  if (prompt && prompt.kind !== "mcp_elicitation" && answersInCard(prompt.kind) && s.selected !== null) {
    return <UserInputCard claude={prompt.kind === "claude_user_input"} detail={prompt.detail} respond={respond}
      enabled={model.canAct(s)} draft={model.elicitationDraft(s.selected, prompt)} />;
  }
  if (prompt && prompt.kind.includes("cleanup")) return <StopChoices model={model} detail={prompt.detail} recovery={false} />;
  if (!prompt && control?.recovery && control.running !== true) {
    return <StopChoices model={model} detail={control.recovery_detail ?? null} recovery />;
  }
  if (prompt) return <ApprovalChoices model={model} prompt={prompt} />;
  if (control?.workspace_conflict != null) return <OutsideChangesChoices model={model} />;
  if (control?.limit_question) return <LimitCard key={JSON.stringify(control.limit_question)} model={model} question={control.limit_question} />;
  if (control?.question != null) return <QuestionChoices model={model} question={control.question} options={control.question_options} />;
  return null;
}

// Keys 1–9 pick a row while the sheet, not a text field, has the keyboard.
function useNumberKeys(count: number, choose: (index: number) => void): void {
  useEffect(() => {
    const key = (event: KeyboardEvent) => {
      const target = event.target as HTMLElement | null;
      if (target?.closest("input, textarea, [contenteditable]") || event.metaKey || event.ctrlKey || event.altKey) return;
      const number = Number(event.key);
      if (Number.isInteger(number) && number >= 1 && number <= count) {
        event.preventDefault();
        choose(number - 1);
      }
    };
    window.addEventListener("keydown", key);
    return () => window.removeEventListener("keydown", key);
  }, [count, choose]);
}

// Product decision: reserve at least one 22pt line plus 22pt padding for the
// question, up to 180pt with scrolling. Give it space before the preview.
function SheetQuestion({ text: words }: { text: string }) {
  return <div class="sheet-question selectable">{words}</div>;
}
function SheetTitle({ children, tip }: { children: ComponentChildren; tip?: string }) {
  return <div class="sheet-title" data-tip={tip}>{children}</div>;
}

// A row on the sheet: its number key, its words and the Recommended tag.
function ChoiceRow({ index, title, note, recommended, selected, action }: {
  index: number; title: string; note?: string; recommended?: boolean; selected: boolean; action: () => void;
}) {
  return (
    <Button class={`choice-row${selected ? " selected" : ""}`} onClick={action} aria-pressed={selected}>
      <ChoiceKey index={index} selected={selected} />
      <span class="choice-words">
        <span class="choice-title">{title}</span>
        {note ? <span class="choice-note">{note}</span> : null}
      </span>
      <span class="spacer" />
      {recommended ? <span class="choice-recommended">Recommended</span> : null}
    </Button>
  );
}
function ChoiceKey({ index, selected }: { index: number; selected: boolean }) {
  return <span class={`choice-key${selected ? " selected" : ""}`}>{index}</span>;
}

// The last row: the user's own words.
function OwnAnswerRow({ index, prompt, value, set, secret, submit }: {
  // Without choices to tell apart, the row has no number.
  index: number | null; prompt: string; value: string; set: (text: string) => void; secret?: boolean; submit: () => void;
}) {
  const field = useRef<HTMLTextAreaElement>(null);
  useEffect(() => {
    const element = field.current;
    if (!element) return;
    autosize(element, 100);
    return sendsOnReturn(element, submit);
  }, [submit]);
  return (
    <label class="own-answer">
      {index !== null ? <ChoiceKey index={index} selected={false} /> : null}
      {secret ? (
        <input type="password" class="own-field" placeholder={prompt} value={value}
          onInput={(event) => set(event.currentTarget.value)}
          onKeyDown={(event) => { if (event.key === "Enter" && !composingKey(event)) submit(); }} />
      ) : (
        <textarea ref={field} rows={1} class="own-field" placeholder={prompt} value={value}
          onInput={(event) => { set(event.currentTarget.value); autosize(event.currentTarget, 100); }} />
      )}
    </label>
  );
}

// Skip, if there is one, and Answer. ↩ answers when no field has the keyboard.
function SheetFooter({ skip, skipTitle = "Skip", title = "Answer", enabled, answer }: {
  skip?: () => void; skipTitle?: string; title?: string; enabled: boolean; answer: () => void;
}) {
  useEffect(() => {
    const key = (event: KeyboardEvent) => {
      const target = event.target as HTMLElement | null;
      // A dialog over the sheet answers its own Return.
      if (event.key !== "Enter" || event.defaultPrevented || modal.state.card !== null || composingKey(event) || event.metaKey || target?.closest("input, textarea, button")) return;
      if (!enabled) return;
      event.preventDefault();
      answer();
    };
    window.addEventListener("keydown", key);
    return () => window.removeEventListener("keydown", key);
  }, [enabled, answer]);
  return (
    <div class="sheet-footer">
      {skip ? <Button tactile="ghost" class="sheet-skip" onClick={skip}>{skipTitle}</Button> : null}
      <span class="spacer" />
      {/* Answering sends, so it is the message box's send arrow; other
          final steps such as Open Link keep their words. */}
      {title === "Answer" || title === "Send" ? (
        <Button tactile="solid" class="send sheet-send" disabled={!enabled} tip={`${title}, ↩`} aria-label={title} onClick={answer}>
          <SendButton on={enabled} />
        </Button>
      ) : (
        <Button tactile="solid" class={`sheet-answer${enabled ? " on" : ""}`} disabled={!enabled} onClick={answer}>
          <span>{title}</span>
          <Icon name="return" size={10} weight={1.3} />
        </Button>
      )}
    </div>
  );
}

function QuestionChoices({ model, question, options }: { model: AppModel; question: string; options: readonly QuestionOption[] }) {
  const canAct = useStore(model.store, (s) => model.canAct(s));
  const [chosen, setChosen] = useState<number | null>(null);
  const [typed, setTyped] = useState("");
  const own = typed.trim();
  const ready = canAct && (chosen !== null || own !== "");
  const answer = () => {
    if (!ready) return;
    if (chosen !== null && options[chosen]) model.answer(options[chosen]);
    else model.answerText(own);
  };
  useNumberKeys(options.length, (index) => { setChosen(index); setTyped(""); });
  const root = useStore(model.store, (s) => s.workspace?.path ?? null);
  // Use only the selected option's draft. With no selection, including while
  // typing an answer, show the first draft offered.
  const draft = chosen !== null ? options[chosen]?.preview : options.find((o) => o.preview != null)?.preview;
  return (
    <div class="sheet-body">
      {/* Without choices this is the Lead's reply, already in the thread above. */}
      {options.length > 0 ? <SheetQuestion text={question} /> : <div class="sheet-gap" />}
      {draft && root ? <DraftPreview root={root} path={draft} /> : null}
      {options.map((option, index) => (
        <ChoiceRow key={index} index={index + 1} title={option.label} note={option.description}
          recommended={option.recommended} selected={chosen === index}
          action={() => { setChosen(index); setTyped(""); }} />
      ))}
      <OwnAnswerRow index={options.length ? options.length + 1 : null} prompt="Type your own answer" value={typed}
        set={(value) => { setTyped(value); if (value) setChosen(null); }} submit={answer} />
      <SheetFooter skip={() => model.answerText("Skip")} enabled={ready} answer={answer} />
    </div>
  );
}

// A Claude tool's input: under params in can_use_tool requests, at the top in older records.
function toolInput(detail: JSONValue): JSONValue | undefined {
  const params = at(detail, "params");
  return at(params, "input") ?? at(detail, "input");
}
function reason(detail: JSONValue): string | null {
  const said = [text(at(at(detail, "params"), "reason")), text(at(toolInput(detail), "description"))].find((t) => t !== "") ?? null;
  // Claude runs sandboxed Bash without asking, so its Bash approvals are retries outside the sandbox.
  if (!flag(at(toolInput(detail), "dangerouslyDisableSandbox"))) return said;
  return ["Runs outside Claude Code's sandbox.", said].filter(Boolean).join(" ");
}

function ApprovalChoices({ model, prompt }: { model: AppModel; prompt: ApprovalPrompt }) {
  const s = useStore(model.store, (state) => state);
  const [chosen, setChosen] = useState<number | null>(null);
  const [typed, setTyped] = useState("");
  const choices = items(at(prompt.detail, "choices")).map((c) => ({ label: text(at(c, "label")), response: at(c, "response") ?? null }));
  // The platform's own choices, or plain allow and deny when it gives none.
  const titles = choices.length ? choices.map((c) => c.label) : ["Allow", "Deny"];
  // Words for the role go with the platform's plain decline, never a stop. A
  // permission request declines by granting nothing.
  const decline = choices.find((c) => {
    const response = c.response;
    const permissions = at(response, "permissions");
    return text(at(response, "decision")) === "decline"
      || (text(at(response, "behavior")) === "deny" && !flag(at(response, "interrupt")))
      || (permissions !== undefined && typeof permissions === "object" && permissions !== null && !Array.isArray(permissions)
        && Object.keys(permissions).length === 0);
  });
  const params = at(prompt.detail, "params");
  const permissions = at(params, "permissions");
  const files = at(permissions, "fileSystem") ?? at(permissions, "file_system");
  // What a permission request would open up: each path with its kind of access.
  const access = ["write", "read"].flatMap((kind) => items(at(files, kind)).map((target) => ({ kind, target: text(target) })));
  if (at(permissions, "network") != null) access.push({ kind: "network", target: "" });
  const command = [text(at(params, "command")), text(at(toolInput(prompt.detail), "command"))].find((t) => t !== "") ?? null;
  const file = [text(at(toolInput(prompt.detail), "file_path")), text(at(params, "path"))].find((t) => t !== "") ?? null;
  const folder = basename(text(at(params, "cwd")));
  const title = command ? "Run a command" : file ? "Change a file" : access.length ? "Allow access" : "Allow this action?";
  const own = typed.trim();
  const answer = () => {
    if (decline && own) return model.action({ kind: "respondNative", response: decline.response, instructions: own });
    if (chosen === null) return;
    if (choices.length === 0) model.action({ kind: "respond", accept: chosen === 0 });
    else model.action({ kind: "respondNative", response: choices[chosen]!.response });
  };
  useNumberKeys(titles.length, (index) => { setChosen(index); setTyped(""); });
  const said = reason(prompt.detail);
  return (
    <div class="sheet-body">
      <SheetTitle>{title}</SheetTitle>
      {said ? <div class="sheet-reason selectable">{said}</div> : null}
      <div class="sheet-block selectable">
        {!command && !file && access.length ? access.map((line, index) => (
          <div key={index} class="access-line"><span class="fog">{line.kind}</span><span>{line.target}</span></div>
        )) : (
          <div class="access-line">
            {command && folder ? <span class="fog">{folder} $</span> : null}
            <span class="clamp-6">{command ?? file ?? JSON.stringify(prompt.detail, null, 2)}</span>
          </div>
        )}
      </div>
      {titles.map((label, index) => (
        <ChoiceRow key={index} index={index + 1} title={label} selected={chosen === index} action={() => setChosen(index)} />
      ))}
      {decline ? (
        <OwnAnswerRow index={titles.length + 1} prompt={`Tell ${model.askingRole(s).name} what to do instead`} value={typed}
          set={(value) => { setTyped(value); if (value) setChosen(null); }} submit={answer} />
      ) : null}
      <SheetFooter enabled={model.canAct(s) && (chosen !== null || own !== "")} answer={answer} />
    </div>
  );
}

// A run that may still be writing: what was seen running and whether it stopped.
// A blocked recovery has one way on, stopping what is left and checking again.
function StopChoices({ model, detail, recovery }: { model: AppModel; detail: JSONValue; recovery: boolean }) {
  const canAct = useStore(model.store, (s) => model.canAct(s));
  const [chosen, setChosen] = useState<number | null>(null);
  const targets = items(at(detail, "targets"));
  const titles = recovery ? ["Stop and check"] : ["It stopped", "Not sure"];
  const title = recovery ? "The last run may still be running"
    : targets.length > 1 ? "Did these commands stop?" : "Did this command stop?";
  const answer = () => {
    if (chosen === null) return;
    model.action(recovery ? { kind: "recover" } : { kind: "respond", accept: chosen === 0 });
  };
  useNumberKeys(titles.length, setChosen);
  const record = (command: string, directory: string, truncated: boolean, reference: { kind: "tool" | "command"; id: number } | null, key: number) => {
    const folder = basename(directory);
    const block = (
      <div class="sheet-block" title={directory}>
        <div class="access-line">
          {folder ? <span class="fog">{folder} $</span> : null}
          <span class={`clamp-3${command ? "" : " fog"}`}>{command ? (truncated ? `${command} …` : command) : "Not recorded"}</span>
        </div>
      </div>
    );
    // A recorded command opens its record; the folder alone stands for where it ran.
    return reference
      ? <Button key={key} class="sheet-record" onClick={() => model.inspect(reference)} aria-description="Opens the record">{block}</Button>
      : <div key={key}>{block}</div>;
  };
  return (
    <div class="sheet-body">
      <SheetTitle tip="Files a run still writes could mix with the next one.">{title}</SheetTitle>
      {/* Product decision: up to two records show whole; more scroll within 150pt,
          so the choices stay in view. */}
      <div class={`sheet-records${targets.length > 2 ? " scrolls" : ""}`}>
        {targets.length === 0 ? record("", "", false, null, -1) : null}
        {targets.map((target, index) => {
          const tool = Number(at(target, "tool_id") ?? 0);
          const commandID = Number(at(target, "command_id") ?? 0);
          const reference = tool > 0 ? { kind: "tool" as const, id: tool } : commandID > 0 ? { kind: "command" as const, id: commandID } : null;
          return record(text(at(target, "command")), text(at(target, "working_directory")), flag(at(target, "truncated")), reference, index);
        })}
        {flag(at(detail, "targets_omitted")) ? <div class="sheet-note">More commands aren't shown. See the task history.</div> : null}
      </div>
      {titles.map((label, index) => (
        <ChoiceRow key={index} index={index + 1} title={label} selected={chosen === index} action={() => setChosen(index)} />
      ))}
      <SheetFooter enabled={canAct && chosen !== null} answer={answer} />
    </div>
  );
}

// Files changed outside the task since its last checkpoint. The Changes panel
// shows them; using them keeps queued messages for the next run.
function OutsideChangesChoices({ model }: { model: AppModel }) {
  const s = useStore(model.store, (state) => state);
  const [chosen, setChosen] = useState<number | null>(null);
  useNumberKeys(1, setChosen);
  return (
    <div class="sheet-body">
      <SheetTitle tip="Queued messages stay; Resume sends them when you're ready.">Files changed outside this task</SheetTitle>
      <ChoiceRow index={1} title="Use current files" selected={chosen === 0} action={() => setChosen(0)} />
      <SheetFooter enabled={model.canAct(s) && s.control?.running !== true && chosen !== null}
        answer={() => model.action({ kind: "reconcileWorkspace" })} />
    </div>
  );
}

// ---- A platform's question or an MCP server's form --------------------------

interface Field {
  readonly name: string;
  readonly title: string;
  readonly note: string;
  readonly required: boolean;
  readonly kind: "text" | "number" | "integer" | "flag" | "choice" | "choices";
  readonly options: readonly { value: string; title: string }[];
  readonly hint: string;
}

function answered(value: FieldValue | undefined): boolean {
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
function parseFields(schema: JSONValue | undefined): Field[] {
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

// An MCP server asking the user for input mid-task. The server's text is
// untrusted and shown verbatim. A form sends only the fields the user
// entered; defaults are hints, never implicit answers. A link opens only in
// the browser, on the user's click. Decline refuses.
function ElicitationCard({ detail, respond, enabled, draft }: {
  detail: JSONValue; respond: (decision: "accept" | "decline", content?: JSONValue | null) => void; enabled: boolean;
  draft: ElicitationDraft;
}) {
  const [, redraw] = useState(0);
  const params = at(detail, "params");
  const server = text(at(params, "serverName"));
  const url = text(at(params, "url"));
  const link = text(at(params, "mode")) === "url" && /^https?:\/\//i.test(url) ? url : null;
  const fields = parseFields(at(params, "requestedSchema"));
  const complete = fields.every((f) => !f.required || answered(draft.values.get(f.name)));
  const message = text(at(params, "message"));
  const set = (name: string, value: FieldValue) => {
    draft.values.set(name, value);
    redraw((n) => n + 1);
  };
  const send = () => {
    if (link && !draft.opened) {
      void native.openURL(link);
      draft.opened = true;
      redraw((n) => n + 1);
      return;
    }
    const content: Record<string, JSONValue> = {};
    for (const field of fields) {
      const value = fieldJSON(draft.values.get(field.name), field);
      if (value !== undefined) content[field.name] = value;
    }
    respond("accept", link ? null : content);
  };
  return (
    <div class="sheet-body" aria-disabled={!enabled}>
      <div class="sheet-question clamp-4">{message || (link ? "Link requested" : "Input requested")}</div>
      {server ? <div class="sheet-from">From the {server} MCP server</div> : null}
      {link ? <div class="sheet-block selectable"><span class="clamp-2">{link}</span></div> : (
        <div class="form-fields">
          {fields.map((field) => <FormField key={field.name} field={field} value={draft.values.get(field.name)} set={(v) => set(field.name, v)} />)}
        </div>
      )}
      <SheetFooter skip={() => respond("decline")} skipTitle="Decline"
        title={link ? (draft.opened ? "Done" : "Open Link") : "Send"} enabled={enabled && (link !== null || complete)} answer={send} />
    </div>
  );
}

function FormField({ field, value, set }: { field: Field; value: FieldValue | undefined; set: (value: FieldValue) => void }) {
  const chip = (title: string, on: boolean, action: () => void, check = false) => (
    <Button key={title} class={`form-chip${on && !check ? " on" : ""}`} onClick={action} aria-pressed={on}>
      {check ? <Icon name={on ? "checkSquare" : "square"} size={11} /> : null}
      {title}
    </Button>
  );
  const chosen = value?.kind === "choices" ? value.values : [];
  return (
    <div class="form-field">
      <div class="form-label">
        <span>{field.title}</span>
        {field.required ? null : <span class="fog">Optional</span>}
      </div>
      {field.note ? <div class="form-note">{field.note}</div> : null}
      {field.kind === "text" || field.kind === "number" || field.kind === "integer" ? (
        <input class="text-field" aria-label={field.title} placeholder={field.hint}
          value={value?.kind === "text" ? value.text : ""}
          onInput={(event) => set({ kind: "text", text: event.currentTarget.value })} />
      ) : field.kind === "flag" ? (
        <div class="form-chips">
          {chip("Yes", value?.kind === "flag" && value.flag, () => set({ kind: "flag", flag: true }))}
          {chip("No", value?.kind === "flag" && !value.flag, () => set({ kind: "flag", flag: false }))}
        </div>
      ) : field.kind === "choice" ? (
        <div class="form-chips">
          {field.options.map((o) => chip(o.title, value?.kind === "choice" && value.value === o.value, () => set({ kind: "choice", value: o.value })))}
        </div>
      ) : (
        <div class="form-chips">
          {field.options.map((o) => chip(o.title, chosen.includes(o.value), () => set({
            kind: "choices", values: chosen.includes(o.value) ? chosen.filter((v) => v !== o.value) : [...chosen, o.value],
          }), true))}
        </div>
      )}
    </div>
  );
}

// A platform's own question: Codex's requestUserInput or Claude's
// AskUserQuestion. Answers belong to this live request's draft; no option is
// selected by the app. Codex keys answers by question ID, Claude by question text.
function UserInputCard({ claude, detail, respond, enabled, draft }: {
  claude: boolean; detail: JSONValue; respond: (decision: "accept" | "decline", content?: JSONValue | null) => void;
  enabled: boolean; draft: ElicitationDraft;
}) {
  const [, redraw] = useState(0);
  const params = at(detail, "params");
  const questions = items(at(claude ? at(params, "input") : params, "questions"));
  const key = (question: JSONValue) => text(at(question, claude ? "question" : "id"));
  const complete = questions.length > 0 && questions.every((q) => answered(draft.values.get(key(q))));
  const content = (): JSONValue => {
    const answers: Record<string, JSONValue> = {};
    for (const question of questions) {
      const id = key(question);
      const value = draft.values.get(id);
      const answer = value?.kind === "text" ? value.text : value?.kind === "choice" ? value.value : null;
      if (answer !== null) answers[id] = claude ? answer : { answers: [answer] };
    }
    return { answers };
  };
  const set = (id: string, value: FieldValue) => {
    draft.values.set(id, value);
    redraw((n) => n + 1);
  };
  return (
    <div class="sheet-body" aria-disabled={!enabled}>
      {questions.map((question, index) => {
        const id = key(question);
        const choices = items(at(question, "options"));
        const value = draft.values.get(id);
        return (
          <div key={index}>
            <SheetQuestion text={text(at(question, "question"))} />
            {choices.map((option, i) => {
              const label = text(at(option, "label"));
              return <ChoiceRow key={i} index={i + 1} title={label} note={text(at(option, "description"))}
                selected={value?.kind === "choice" && value.value === label} action={() => set(id, { kind: "choice", value: label })} />;
            })}
            {claude || flag(at(question, "isOther")) || choices.length === 0 ? (
              <OwnAnswerRow index={choices.length ? choices.length + 1 : null} prompt="Type your own answer"
                value={value?.kind === "text" ? value.text : ""} secret={flag(at(question, "isSecret"))}
                set={(t) => set(id, { kind: "text", text: t })} submit={() => { if (complete) respond("accept", content()); }} />
            ) : null}
          </div>
        );
      })}
      <SheetFooter skip={() => respond("decline")} enabled={enabled && complete} answer={() => respond("accept", content())} />
    </div>
  );
}
