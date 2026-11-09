// One sheet for everything that waits for the user, in the composer's place:
// who asks, what, the choices by number, and one Answer. No choice is picked
// ahead of the user. Keys 1–9 choose, ↩ answers.
import type { ComponentChildren } from "preact";
import { useEffect, useLayoutEffect, useRef, useState } from "preact/hooks";
import { answersInCard, type ElicitationDraft, type FieldValue } from "../app/model";
import { basename } from "../app/format";
import { effortLevel, level } from "../app/effort";
import { EASE, SPRING, stillMotion } from "../app/flight";
import { approvalReason, at, flag, items, questionDraft, text, toolInput } from "../app/sheet";
import { DraftPreview } from "../ui/FilePreview";
import { useStore, useStoreKeys } from "../app/store";
import type { JSONValue } from "../native/schema";
import type { ApprovalPrompt, Effort, ModelIdentity, QuestionOption, RoleReference, RoleSymbol, TeamProposal } from "../native/types";
import { Chooser } from "../ui/Chooser";
import { EffortRail, ModelChooser, ModelName, effortLevelsFor } from "../ui/RoleSettings";
import { Button, Copyable, Icon, SendButton } from "../ui/common";
import { modal } from "../ui/Modal";
import { RoleTile } from "../ui/RoleTile";
import { composingKey, sendsOnReturn } from "../ui/sendsOnReturn";
import { native } from "../native/host";
import { autosize } from "../ui/messageBox";
import { LimitCard } from "./LimitCard";
import { useCanAct, useFocusedKey } from "./paneHooks";
import type { TaskView } from "../app/taskView";


export function WaitSheet({ task }: { task: TaskView }) {
  const s = useStore(task.store, (state) => state);
  const who = task.askingRole(s);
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
        <span class={`wait-chevron${collapsed ? " collapsed" : ""}`}><Icon name="chevronDown" size={9} /></span>
      </button>
      {collapsed ? null : <SheetContent key={key} task={task} />}
    </div>
  );
}

function SheetContent({ task }: { task: TaskView }) {
  const s = useStore(task.store, (state) => state);
  const canAct = useCanAct(task);
  const control = s.control;
  const prompt = control?.pending ?? null;
  const respond = (decision: "accept" | "decline", content?: JSONValue | null) =>
    task.action({ kind: "respondElicitation", decision, content });
  if (prompt && prompt.kind === "mcp_elicitation") {
    return <ElicitationCard detail={prompt.detail} respond={respond} enabled={canAct}
      draft={task.app.elicitationDraft(task.id, prompt)} />;
  }
  if (prompt && prompt.kind !== "mcp_elicitation" && answersInCard(prompt.kind)) {
    return <UserInputCard claude={prompt.kind === "claude_user_input"} detail={prompt.detail} respond={respond}
      enabled={canAct} draft={task.app.elicitationDraft(task.id, prompt)} />;
  }
  if (prompt && prompt.kind.includes("cleanup")) return <StopChoices task={task} detail={prompt.detail} recovery={false} />;
  if (!prompt && control?.recovery && control.running !== true) {
    return <StopChoices task={task} detail={control.recovery_detail ?? null} recovery />;
  }
  if (prompt) return <ApprovalChoices task={task} prompt={prompt} />;
  if (control?.workspace_conflict != null) return <OutsideChangesChoices task={task} />;
  if (control?.limit_question) return <LimitCard key={JSON.stringify(control.limit_question)} task={task} question={control.limit_question} />;
  // Each proposal is a new question: edits never carry over to the next one.
  if (control?.team_proposal) return <TeamProposalCard key={control.workflow_revision} task={task} proposal={control.team_proposal} />;
  if (control?.question != null) return <QuestionChoices task={task} question={control.question} options={control.question_options} />;
  return null;
}

// Keys 1–9 pick a row while the sheet, not a text field, has the keyboard.
function useNumberKeys(count: number, choose: (index: number) => void): void {
  useFocusedKey((event) => {
    const target = event.target as HTMLElement | null;
    if (target?.closest("input, textarea, [contenteditable]") || event.metaKey || event.ctrlKey || event.altKey) return;
    const number = Number(event.key);
    if (Number.isInteger(number) && number >= 1 && number <= count) {
      event.preventDefault();
      choose(number - 1);
    }
  });
}

// Product decision: reserve at least one 22pt line plus 22pt padding for the
// question, up to 180pt with scrolling. Give it space before the preview.
function SheetQuestion({ text: words }: { text: string }) {
  return <Copyable class="sheet-question selectable" text={words} />;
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
  useFocusedKey((event) => {
    const target = event.target as HTMLElement | null;
    // A dialog over the sheet answers its own Return.
    if (event.key !== "Enter" || event.defaultPrevented || modal.state.card !== null || composingKey(event) || event.metaKey || target?.closest("input, textarea, button")) return;
    if (!enabled) return;
    event.preventDefault();
    answer();
  });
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
          <Icon name="return" size={10} />
        </Button>
      )}
    </div>
  );
}

function QuestionChoices({ task, question, options }: { task: TaskView; question: string; options: readonly QuestionOption[] }) {
  const canAct = useCanAct(task);
  const [chosen, setChosen] = useState<number | null>(null);
  const [typed, setTyped] = useState("");
  const own = typed.trim();
  const ready = canAct && (chosen !== null || own !== "");
  const answer = () => {
    if (!ready) return;
    if (chosen !== null && options[chosen]) task.answer(options[chosen]);
    else task.answerText(own);
  };
  useNumberKeys(options.length, (index) => { setChosen(index); setTyped(""); });
  const root = useStore(task.store, (s) => s.workspace?.path ?? null);
  const draft = questionDraft(options, chosen);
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
      <SheetFooter skip={() => task.answerText("Skip")} enabled={ready} answer={answer} />
    </div>
  );
}

function ApprovalChoices({ task, prompt }: { task: TaskView; prompt: ApprovalPrompt }) {
  const s = useStore(task.store, (state) => state);
  const canAct = useCanAct(task);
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
    if (decline && own) return task.action({ kind: "respondNative", response: decline.response, instructions: own });
    if (chosen === null) return;
    if (choices.length === 0) task.action({ kind: "respond", accept: chosen === 0 });
    else task.action({ kind: "respondNative", response: choices[chosen]!.response });
  };
  useNumberKeys(titles.length, (index) => { setChosen(index); setTyped(""); });
  const said = approvalReason(prompt.detail);
  const listed = !command && !file && access.length > 0;
  const asked = listed ? access.map((line) => `${line.kind} ${line.target}`).join("\n") : command ?? file ?? JSON.stringify(prompt.detail, null, 2);
  return (
    <div class="sheet-body">
      <SheetTitle>{title}</SheetTitle>
      {said ? <Copyable class="sheet-reason selectable" text={said} /> : null}
      <Copyable text={asked}>
        <div class="sheet-block selectable">
          {listed ? access.map((line, index) => (
            <div key={index} class="access-line"><span class="fog">{line.kind}</span><span>{line.target}</span></div>
          )) : (
            <div class="access-line">
              {command && folder ? <span class="fog">{folder} $</span> : null}
              <span class="clamp-6">{asked}</span>
            </div>
          )}
        </div>
      </Copyable>
      {titles.map((label, index) => (
        <ChoiceRow key={index} index={index + 1} title={label} selected={chosen === index} action={() => setChosen(index)} />
      ))}
      {decline ? (
        <OwnAnswerRow index={titles.length + 1} prompt={`Tell ${task.askingRole(s).name} what to do instead`} value={typed}
          set={(value) => { setTyped(value); if (value) setChosen(null); }} submit={answer} />
      ) : null}
      <SheetFooter enabled={canAct && (chosen !== null || own !== "")} answer={answer} />
    </div>
  );
}

// A run that may still be writing: what was seen running and whether it stopped.
// A blocked recovery has one way on, stopping what is left and checking again.
function StopChoices({ task, detail, recovery }: { task: TaskView; detail: JSONValue; recovery: boolean }) {
  const canAct = useCanAct(task);
  const [chosen, setChosen] = useState<number | null>(null);
  const targets = items(at(detail, "targets"));
  const titles = recovery ? ["Stop and check"] : ["It stopped", "Not sure"];
  const title = recovery ? "The last run may still be running"
    : targets.length > 1 ? "Did these commands stop?" : "Did this command stop?";
  const answer = () => {
    if (chosen === null) return;
    task.action(recovery ? { kind: "recover" } : { kind: "respond", accept: chosen === 0 });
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
      ? <Button key={key} class="sheet-record" onClick={() => task.inspect(reference)} aria-description="Opens the record">{block}</Button>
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
function OutsideChangesChoices({ task }: { task: TaskView }) {
  const s = useStore(task.store, (state) => state);
  const canAct = useCanAct(task);
  const [chosen, setChosen] = useState<number | null>(null);
  useNumberKeys(1, setChosen);
  return (
    <div class="sheet-body">
      <SheetTitle tip="Queued messages stay; Resume sends them when you're ready.">Files changed outside this task</SheetTitle>
      <ChoiceRow index={1} title="Use current files" selected={chosen === 0} action={() => setChosen(0)} />
      <SheetFooter enabled={canAct && s.control?.running !== true && chosen !== null}
        answer={() => task.action({ kind: "reconcileWorkspace" })} />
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
      {link ? <Copyable text={link}><div class="sheet-block selectable"><span class="clamp-2">{link}</span></div></Copyable> : (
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

// ---- Team proposals ----
// Auto's Lead proposes the whole team; once a team is set, any Lead may propose
// roles it lacks, which join this task alone. Each role shows the Lead's reason,
// model and effort. Edit team changes models and efforts, removes and adds
// roles; Approve fixes them. Typing what to change and sending it rejects the
// proposal. Nothing is approved by Return alone.
interface TeamRow {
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
function proposalRows(proposal: TeamProposal): TeamRow[] {
  return proposal.roles.map((role, index) => ({
    key: `p${index}`, proposed: index, role: role.role, name: role.name, symbol: role.symbol,
    reason: role.reason, model: role.model, effort: role.effort,
  }));
}
const isNew = (row: TeamRow) => row.proposed !== undefined && row.role === null;

// The sheet is keyed by the proposal's revision, so rows start from it once.
function TeamProposalCard({ task, proposal }: { task: TaskView; proposal: TeamProposal }) {
  const model = task.app;
  const app = useStoreKeys(model.store, ["crews"]);
  const adding = useStore(task.store, (s) => s.control?.awaiting_team !== true);
  const members = useStore(task.store, (s) => s.taskCrew?.members);
  useEffect(() => { if (app.crews === null) model.loadCrews(); }, []);
  const [rows, setRows] = useState<TeamRow[]>(() => proposalRows(proposal));
  const [editing, setEditing] = useState(false);
  const [typed, setTyped] = useState("");
  const list = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => dealFromLead(task, list.current), []);
  const capabilities = model.modelChoices(app);
  const shown = rows.map((row) => ({ row, levels: effortLevelsFor(capabilities, row.model) }));
  const canAct = useCanAct(task);
  const approvable = canAct && rows.length > 0
    && shown.every(({ row, levels }) => row.model !== null && (row.effort !== null || levels.length === 0));
  const change = (key: string, update: Partial<TeamRow>) =>
    setRows((current) => current.map((row) => (row.key === key ? { ...row, ...update } : row)));
  const approve = () => {
    if (!approvable) return;
    const landing = fallIntoWhoChip(list.current).then(() => {
      if (task.teamLanding === landing) task.teamLanding = null;
    });
    task.teamLanding = landing;
    task.action({
      kind: "approveTeam",
      team: {
        roles: rows.map((row) => ({
          // The core finds a proposed role by its index alone.
          proposed: row.proposed, role: row.proposed === undefined ? row.role ?? undefined : undefined,
          model: row.model!, effort: row.effort ?? { kind: "model_defined" },
        })),
      },
    });
  };
  const reject = () => {
    if (canAct && typed.trim() !== "") task.answerText(typed.trim());
  };
  const taken = new Set(rows.flatMap((row) => (row.role ? [row.role.id] : [])));
  // Saved role names are unique, so a member's name finds its saved role.
  const onTeam = new Set(adding ? members?.map((member) => member.name) : []);
  const library = model.roleList(app).filter((role) => role.definition.name !== "Lead"
    && !taken.has(role.reference.id) && !onTeam.has(role.definition.name));
  return (
    <div class="sheet-body team-proposal">
      <SheetTitle>{adding ? "Add to this team" : "Team for this task"}</SheetTitle>
      <div ref={list} class="proposal-rows">
        {shown.map(({ row, levels }) => (
          <div key={row.key} class={`proposal-row${editing ? " editing" : ""}`}>
            <ProposalTile symbol={row.symbol} fresh={isNew(row)} />
            <span class="proposal-words">
              <span class="proposal-name">{row.name}{isNew(row) ? <span class="proposal-new">New</span> : null}</span>
              {row.reason ? <span class="proposal-reason" title={row.reason}>{row.reason}</span> : null}
            </span>
            <span class="proposal-side">
              {editing ? (
                <ModelChooser capabilities={capabilities} model={row.model} effort={row.effort} label={`Model for ${row.name}`}
                  choose={(chosen, effort) => change(row.key, { model: chosen, effort })} />
              ) : <ModelName model={row.model} />}
              {levels.length > 1 ? (
                <EffortRail width={72} compact levels={levels} model={row.model} value={effortLevel(row.effort)}
                  choose={editing ? (value) => change(row.key, { effort: level(value) }) : undefined} />
              ) : <span class="proposal-rail-space" />}
              {editing ? (
                <Button tactile="ghost" class="proposal-remove" disabled={rows.length === 1}
                  onClick={() => setRows((current) => current.filter((r) => r.key !== row.key))}>Remove</Button>
              ) : null}
            </span>
          </div>
        ))}
        {editing && library.length > 0 ? (
          <Chooser width={260} filterPrompt="Filter roles" tactile="row" label="Add role"
            sections={() => [{
              choices: library.map((role) => ({
                id: String(role.reference.id), title: role.definition.name,
                pick: () => setRows((current) => [...current, {
                  key: `r${role.reference.id}`, role: role.reference, name: role.definition.name,
                  symbol: role.definition.symbol, reason: "",
                  model: role.definition.model ?? null, effort: role.definition.effort ?? null,
                }]),
              })),
            }]}>
            <span class="proposal-add"><span class="proposal-plus"><Icon name="plus" size={10} /></span>Add role</span>
          </Chooser>
        ) : null}
      </div>
      {editing ? null : (
        <OwnAnswerRow index={null} prompt="Tell Lead what to change" value={typed} set={setTyped} submit={reject} />
      )}
      <div class="proposal-actions">
        {editing ? (
          <Button tactile="ghost" class="proposal-quiet" onClick={() => { setRows(proposalRows(proposal)); setEditing(false); }}>Cancel edits</Button>
        ) : (
          <Button tactile="ghost" class="proposal-edit" disabled={!canAct} onClick={() => setEditing(true)}>Edit team</Button>
        )}
        <span class="spacer" />
        <Button tactile="solid" class={`sheet-answer${approvable ? " on" : ""}`} disabled={!approvable} onClick={approve}>Approve</Button>
      </div>
    </div>
  );
}

// A new role's tile has a dashed brass edge, drawn in after its mark when the
// proposal arrives.
function ProposalTile({ symbol, fresh }: { symbol: RoleSymbol; fresh: boolean }) {
  return (
    <span class={`proposal-tile${fresh ? " fresh" : ""}`}>
      <RoleTile symbol={symbol} size={28} />
      {fresh ? (
        <svg class="proposal-edge" width="28" height="28" viewBox="0 0 28 28" aria-hidden="true">
          <rect x="0.6" y="0.6" width="26.8" height="26.8" rx="6.6" />
        </svg>
      ) : null}
    </span>
  );
}

// Product decision: the Lead deals its team. Each proposed role's tile leaves
// the Lead's tile in the sheet's head and lands in its row, 70ms apart on a
// 0.42s spring; the row's name, reason, model and hairline follow it in. A new
// role lands as an empty tile, its mark draws in over 0.64s, then its dashed
// brass edge. The rows and their order are the proposal's; nothing moves with
// Reduce Motion, and a proposal deals once even if the sheet is hidden and
// shown again.
const DEAL_MS = 420;
const DEAL_STAGGER_MS = 70;
const DRAW_MS = 640;
function dealFromLead(task: TaskView, rows: HTMLElement | null): void {
  const revision = task.store.state.control?.workflow_revision ?? null;
  if (!rows || task.dealtProposal === revision || stillMotion()) return;
  const lead = rows.closest(".wait-sheet")?.querySelector<HTMLElement>(".wait-head .role-tile");
  if (!lead) return;
  task.dealtProposal = revision;
  // Every place is read before any animation starts, so layout runs once.
  const from = lead.getBoundingClientRect();
  const landings = [...rows.querySelectorAll<HTMLElement>(".proposal-row")].flatMap((row) => {
    const tile = row.querySelector<HTMLElement>(".proposal-tile");
    return tile ? [{ row, tile, to: tile.getBoundingClientRect() }] : [];
  });
  landings.forEach(({ row, tile, to }, index) => {
    const delay = index * DEAL_STAGGER_MS;
    const follow = delay + DEAL_MS * 0.6;
    const dx = from.left + from.width / 2 - (to.left + to.width / 2);
    const dy = from.top + from.height / 2 - (to.top + to.height / 2);
    // Backwards fill only: each piece waits hidden, then returns to its own style.
    tile.animate([
      { transform: `translate(${dx}px, ${dy}px) scale(0.6)`, opacity: 0 },
      { opacity: 1, offset: 0.25 },
      { transform: "none", opacity: 1 },
    ], { duration: DEAL_MS, delay, easing: SPRING, fill: "backwards" });
    row.querySelectorAll<HTMLElement>(".proposal-words, .proposal-side").forEach((words) => words.animate(
      [{ opacity: 0, transform: "translateX(-6px)" }, { opacity: 1, transform: "none" }],
      { duration: 260, delay: follow, easing: EASE, fill: "backwards" }));
    if (index > 0) {
      row.animate([{ boxShadow: "inset 0 1px 0 transparent" }, { boxShadow: "inset 0 1px 0 var(--hair)" }],
        { duration: 200, delay: follow, fill: "backwards" });
    }
    if (tile.classList.contains("fresh")) drawNewRole(tile, delay + DEAL_MS);
  });
}

function drawNewRole(tile: HTMLElement, delay: number): void {
  tile.querySelectorAll<SVGGeometryElement>(".role-tile svg :is(path, circle, rect)").forEach((shape) => {
    // A unit path length lets one dash cover any shape while it draws.
    shape.setAttribute("pathLength", "1");
    shape.style.strokeDasharray = "1 1";
    const draw = shape.animate([
      { strokeDashoffset: 1, fillOpacity: 0 },
      { strokeDashoffset: 0, fillOpacity: 0, offset: 0.8 },
      { strokeDashoffset: 0, fillOpacity: 1 },
    ], { duration: DRAW_MS, delay, easing: "cubic-bezier(0.4, 0, 0.2, 1)", fill: "backwards" });
    draw.finished.catch(() => {}).finally(() => {
      shape.removeAttribute("pathLength");
      shape.style.strokeDasharray = "";
    });
  });
  tile.querySelector(".proposal-edge rect")?.animate(
    [{ strokeDashoffset: 30, opacity: 0 }, { strokeDashoffset: 0, opacity: 1 }],
    { duration: 900, delay: delay + DRAW_MS * 0.7, easing: EASE, fill: "backwards" });
}

// Product decision: on Approve the tiles fall into the "who" chip under the
// composer, 40ms apart on a 0.32s spring, and a new role's dashed edge turns
// solid on the way. When the last lands, the chip's brass plate glints once
// and Auto becomes Auto team; roles added to a set team land in its chip as it
// is, with no glint. The composer, and its chip, replace the sheet
// only once the core takes the approval, so the tiles wait where they were for
// up to 1.5s; without the pane's chip by then they fade where they are. With
// Reduce Motion nothing moves and the chip changes at once.
const FALL_MS = 320;
const FALL_STAGGER_MS = 40;
const CHIP_WAIT_MS = 1500;
function fallIntoWhoChip(rows: HTMLElement | null): Promise<void> {
  const pane = rows?.closest<HTMLElement>("[data-pane]");
  if (!rows || !pane || stillMotion()) return Promise.resolve();
  // Every place is read before the first ghost joins the page, so layout runs once.
  const ghosts = [...rows.querySelectorAll<HTMLElement>(".proposal-tile")].map((tile) => ({ tile, from: tile.getBoundingClientRect() }))
    .map(({ tile, from }) => {
      const ghost = tile.cloneNode(true) as HTMLElement;
      ghost.classList.add("proposal-ghost");
      Object.assign(ghost.style, { left: `${from.left}px`, top: `${from.top}px`, width: `${from.width}px`, height: `${from.height}px` });
      return { ghost, from };
    });
  for (const { ghost } of ghosts) document.body.appendChild(ghost);
  return paneChip(pane).then((chip) => {
    const target = chip?.getBoundingClientRect();
    const falls = ghosts.map(({ ghost, from }, index) => {
      if (!target) return ghost.animate([{ opacity: 1 }, { opacity: 0 }], { duration: 200, easing: EASE, fill: "both" }).finished.finally(() => ghost.remove());
      const to = `translate(${target.left + 6 + index * 6 - from.left}px, ${target.top + (target.height - from.height) / 2 - from.top}px)`;
      const fall = ghost.animate([
        { transform: "none", opacity: 1 },
        { transform: `${to} scale(0.72)`, opacity: 0.85, offset: 0.8 },
        { transform: `${to} scale(0.6)`, opacity: 0 },
      ], { duration: FALL_MS, delay: index * FALL_STAGGER_MS, easing: "cubic-bezier(0.34, 1.36, 0.64, 1)", fill: "both" });
      return fall.finished.finally(() => ghost.remove());
    });
    // A cancelled fall still lands the team.
    return Promise.allSettled(falls).then(() => {});
  });
}

// The pane's who chip, once the composer under the sheet shows it.
function paneChip(pane: HTMLElement): Promise<HTMLElement | null> {
  const started = performance.now();
  return new Promise((found) => {
    const look = () => {
      const chip = pane.querySelector<HTMLElement>("[data-who-chip]");
      if (chip || performance.now() - started > CHIP_WAIT_MS) found(chip);
      else requestAnimationFrame(look);
    };
    look();
  });
}
