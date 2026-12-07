// One sheet for everything that waits for the user, in the composer's place:
// who asks, what, the choices by number, and one Answer. No choice is picked
// ahead of the user. Keys 1–9 choose, ↩ answers; an approval answers with
// one press of its buttons or keys 1–9.
import type { ComponentChildren } from "preact";
import { useEffect, useId, useLayoutEffect, useRef, useState } from "preact/hooks";
import { answersInCard, providers } from "../app/model";
import { basename, stamp } from "../app/format";
import { EASE, stillMotion } from "../app/flight";
import {
  answered, approvalAnswer, approvalChoices, approvalLayout, approvalView, at, declineChoice, flag, formContent, items, numberChoice, parseFields,
  numberedQuestion, proposalRows, questionDraft, questionKey, teamApproval, text, userInputContent, userQuestions,
  type Field, type FieldValue, type SheetDraft, type TeamRow,
} from "../app/sheet";
import { DraftPreview } from "../ui/FilePreview";
import { sameJSON, useStore, useStoreKeys } from "../app/store";
import type { JSONValue } from "../native/schema";
import type { ApprovalPrompt, Effort, ModelCapability, ModelIdentity, QuestionOption, RoleSymbol, TeamProposal } from "../native/types";
import { chooserOpen } from "../ui/Chooser";
import { ModelEffortChip, effortLevelsFor } from "../ui/RoleSettings";
import { Button, Copyable, Icon, IconAction, PullRequestGlyph } from "../ui/common";
import { modal } from "../ui/Modal";
import { RoleTile } from "../ui/RoleTile";
import { Segments } from "../ui/Segments";
import { composingKey, sendsOnReturn } from "../ui/sendsOnReturn";
import { native } from "../native/host";
import { autosize } from "../ui/messageBox";
import { LimitCard } from "./LimitCard";
import { useCanAct, useFocusedKey, useSheetDraft } from "./paneHooks";
import type { TaskView } from "../app/taskView";
import { announce } from "../ui/announce";
import { radioKey, radioStop, sheetAnswer } from "../ui/focus";
import { tipped } from "../ui/tips";


export function WaitSheet({ task }: { task: TaskView }) {
  const s = useStoreKeys(task.store, ["control"]);
  // Who asks may be read from the thread's items; only a new asker redraws.
  const who = useStore(task.store, (state) => task.askingRole(state), sameJSON);
  const [{ key, collapsed }, change] = useSheetDraft(task);
  const setCollapsed = (on: boolean) => change((d) => { d.collapsed = on; });
  // A new request is news to VoiceOver; the sheet itself appears silently.
  useEffect(() => { if (key) announce(`${who.name} needs your answer`); }, [key]);
  // The sheet takes the message box's place, and each queued request replaces the
  // last; when that leaves the keyboard nowhere, it lands on the sheet's first
  // answer in the focused pane, not back at the top of the window.
  const sheet = useRef<HTMLDivElement>(null);
  useEffect(() => {
    requestAnimationFrame(() => {
      const now = document.activeElement;
      if ((now && now !== document.body) || task.app.focused() !== task || !sheet.current) return;
      sheetAnswer(sheet.current)?.focus();
    });
  }, [key]);
  const queued = s.control?.queued_requests ?? 0;
  const verb = askVerb(s.control);
  const resets = s.control?.limit_question?.resets_ms;
  const rounds = verb === STOPS_LOOP ? s.control?.question_loop_rounds : null;
  // A team proposal is the whole decision and does not fold (E08).
  const proposing = verb === PROPOSES;
  const only = useStore(task.app.store, (state) => (proposing ? onlyProvider(task.app.modelChoices(state)) : null));
  const head = (
    <>
      <span class="card-dot" />
      <RoleTile symbol={who.symbol} size={14} bare />
      <span class="card-who"><b>{who.name}</b> {verb}</span>
      <span class="spacer" />
      {resets != null ? <span class="card-meta"><Icon name="refresh" size={10} />resets {stamp(resets)}</span> : null}
      {rounds != null ? <span class="card-meta">{rounds} rounds on one point</span> : null}
      {queued > 0 ? <span class="card-meta">1 of {queued + 1}</span> : null}
    </>
  );
  return (
    <div class="wait-sheet" ref={sheet}>
      {proposing ? (
        <div class="wait-head" aria-label={`${who.name} ${verb}${queued > 0 ? `, 1 of ${queued + 1}` : ""}`}>
          {head}
          {/* With one subscription every role runs on it (E80). */}
          {only ? <span class="card-meta" {...tipped(`Only ${only} is connected, so every role runs on it.`)}>All on {only}</span> : null}
        </div>
      ) : (
        <button type="button" class="wait-head" onClick={() => setCollapsed(!collapsed)} aria-expanded={!collapsed}
          aria-label={`${who.name} ${verb}${queued > 0 ? `, 1 of ${queued + 1}` : ""}`}>
          {head}
          <span class={`wait-chevron${collapsed ? " collapsed" : ""}`}><Icon name="chevronDown" size={9} /></span>
        </button>
      )}
      {collapsed && !proposing ? null : <SheetContent key={key} task={task} asker={who.name} />}
    </div>
  );
}

// The one subscription the models come from, by name; null with none or several.
function onlyProvider(models: readonly ModelCapability[]): string | null {
  const ids = new Set(models.map((m) => m.model.provider));
  return ids.size === 1 ? providers.name([...ids][0]!) : null;
}

const PROPOSES = "proposes this team";
// The Lead stopped roles going back and forth on one point (E24).
const STOPS_LOOP = "stopped a loop";
// The head's verb after the asker's name, for what the sheet holds.
function askVerb(control: TaskView["store"]["state"]["control"]): string {
  const prompt = control?.pending ?? null;
  if (prompt && (prompt.kind === "mcp_elicitation" || answersInCard(prompt.kind))) return "asks";
  if (prompt && prompt.kind.includes("cleanup")) return "needs a check";
  if (!prompt && control?.recovery && control.running !== true) return "needs a check";
  if (prompt) return "needs approval";
  if (control?.workspace_conflict != null) return "found changed files";
  if (control?.limit_question) return "hit a usage limit";
  if (control?.team_proposal) return PROPOSES;
  if (control?.question != null && control.question_loop_rounds != null) return STOPS_LOOP;
  return "asks";
}

function SheetContent({ task, asker }: { task: TaskView; asker: string }) {
  const s = useStoreKeys(task.store, ["control"]);
  const canAct = useCanAct(task);
  const control = s.control;
  const prompt = control?.pending ?? null;
  const respond = (decision: "accept" | "decline", content?: JSONValue | null) =>
    task.action({ kind: "respondElicitation", decision, content });
  if (prompt && prompt.kind === "mcp_elicitation") {
    return <ElicitationCard task={task} detail={prompt.detail} respond={respond} enabled={canAct} />;
  }
  if (prompt && answersInCard(prompt.kind)) {
    return <UserInputCard task={task} claude={prompt.kind === "claude_user_input"} detail={prompt.detail} respond={respond}
      enabled={canAct} />;
  }
  if (prompt && prompt.kind.includes("cleanup")) return <StopChoices task={task} detail={prompt.detail} recovery={false} />;
  if (!prompt && control?.recovery && control.running !== true) {
    return <StopChoices task={task} detail={control.recovery_detail ?? null} recovery />;
  }
  if (prompt) return <ApprovalChoices task={task} prompt={prompt} asker={asker} />;
  if (control?.workspace_conflict != null) return <OutsideChangesChoices task={task} />;
  if (control?.limit_question) return <LimitCard task={task} question={control.limit_question} asker={asker} />;
  if (control?.team_proposal) return <TeamProposalCard task={task} proposal={control.team_proposal} />;
  if (control?.question != null) return <QuestionChoices task={task} question={control.question} options={control.question_options} />;
  return null;
}

// Keys 1–9 pick a row while the sheet, not a text field, a dialog or an open
// chooser, has the keyboard. A held key does not repeat, so it cannot answer
// the next request.
function useNumberKeys(count: number, choose: (index: number) => void): void {
  useFocusedKey((event) => {
    const index = numberKeyFree(event) ? numberChoice(event.key, count) : null;
    if (index === null) return;
    event.preventDefault();
    choose(index);
  });
}
function numberKeyFree(event: KeyboardEvent): boolean {
  const target = event.target as HTMLElement | null;
  if (target?.closest("input, textarea, [contenteditable]") || event.metaKey || event.ctrlKey || event.altKey) return false;
  return !(event.repeat || event.defaultPrevented || composingKey(event) || modal.state.card !== null || chooserOpen());
}

// Product decision: reserve at least one 22pt line plus 22pt padding for the
// question, up to 180pt with scrolling. Give it space before the preview.
// `id` lets a group of choices take the question as its name.
function SheetQuestion({ text: words, id }: { text: string; id?: string }) {
  return <Copyable class="sheet-question selectable" text={words}>{id ? <span id={id}>{words}</span> : undefined}</Copyable>;
}
function SheetTitle({ children, tip }: { children: ComponentChildren; tip?: string }) {
  return <div class="sheet-title" {...tipped(tip)}>{children}</div>;
}

// A row on the sheet: its number key, its words and the Recommended tag.
// In a radio group the row is one radio, and `stop` says whether Tab reaches it.
function ChoiceRow({ index, title, note, recommended, selected, action, radio }: {
  index: number; title: string; note?: string; recommended?: boolean; selected: boolean; action: () => void;
  radio?: { stop: boolean };
}) {
  const state = radio ? { role: "radio" as const, "aria-checked": selected, tabIndex: radio.stop ? 0 : -1 } : { "aria-pressed": selected };
  return (
    <Button class={`choice-row${selected ? " selected" : ""}`} onClick={action} {...state}>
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

// The last row: the user's own words. `focus` takes the keyboard when it appears.
function OwnAnswerRow({ index, prompt, value, set, secret, focus, submit }: {
  // Without choices to tell apart, the row has no number.
  index: number | null; prompt: string; value: string; set: (text: string) => void; secret?: boolean; focus?: boolean; submit: () => void;
}) {
  const field = useRef<HTMLTextAreaElement>(null);
  useEffect(() => { if (focus) field.current?.focus(); }, []);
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

// Answer, the field for the user's own words if any, and Skip at the right.
// ↩ answers when no field has the keyboard.
function SheetFooter({ skip, skipTitle = "Skip", title = "Answer", enabled, answer, children }: {
  skip?: () => void; skipTitle?: string; title?: string; enabled: boolean; answer: () => void; children?: ComponentChildren;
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
    <div class="card-actions">
      <Button tactile="solid" class="card-primary" disabled={!enabled} tip={`${title} ↩`} onClick={answer}>
        <span>{title}</span>
        <Icon name="return" size={10} />
      </Button>
      {children}
      {skip ? <Button tactile="ghost" class="card-tertiary" onClick={skip}>{skipTitle}</Button> : null}
    </div>
  );
}

function QuestionChoices({ task, question, options }: { task: TaskView; question: string; options: readonly QuestionOption[] }) {
  const canAct = useCanAct(task);
  const [draft, change] = useSheetDraft(task);
  const { chosen, typed } = draft;
  const own = typed.trim();
  const ready = canAct && (chosen !== null || own !== "");
  const answer = () => {
    if (!ready) return;
    if (chosen !== null && options[chosen]) task.answer(options[chosen]);
    else task.answerText(own);
  };
  const choose = (index: number) => change((d) => d.choose(index));
  useNumberKeys(options.length, choose);
  const root = useStore(task.store, (s) => s.workspace?.path ?? null);
  const preview = questionDraft(options, chosen);
  return (
    <div class="sheet-body">
      <SheetQuestion text={question} />
      {preview && root ? <DraftPreview root={root} path={preview} /> : null}
      {options.map((option, index) => (
        <ChoiceRow key={index} index={index + 1} title={option.label} note={option.description}
          recommended={option.recommended} selected={chosen === index} action={() => choose(index)} />
      ))}
      <SheetFooter skip={() => task.answerText("Skip")} enabled={ready} answer={answer}>
        <OwnAnswerRow index={null} prompt="Answer in your own words" value={typed}
          set={(value) => change((d) => d.type(value))} submit={answer} />
      </SheetFooter>
    </div>
  );
}

// `asker` names the role the words go to, as the sheet head does.
// Product decision: the request is the sheet's main block and one press
// answers it. The first choice that allows is the main button and the
// platform's other allowing choices open from its menu; the refusing choices
// sit beside it. Nothing is chosen in advance, so Return answers only from the
// note field, with the words typed there; number keys answer with the choice
// in the platform's order. Words for the role go with the plain decline.
function ApprovalChoices({ task, prompt, asker }: { task: TaskView; prompt: ApprovalPrompt; asker: string }) {
  const canAct = useCanAct(task);
  const [{ typed }, change] = useSheetDraft(task);
  const [writing, setWriting] = useState(typed !== "");
  const choices = approvalChoices(prompt.detail);
  // The platform's own choices, or plain allow and deny when it gives none.
  const titles = choices.length ? choices.map((c) => c.label) : ["Allow", "Deny"];
  const { allow, refuse } = choices.length ? approvalLayout(choices) : { allow: [0], refuse: [1] };
  const decline = declineChoice(choices);
  const asked = approvalView(prompt.detail);
  const send = (index: number | null, words = "") => {
    const reply = canAct ? approvalAnswer(choices, index, words) : null;
    if (reply) task.action(reply);
  };
  const note = typed.trim();
  // With words written, the plain decline carries them.
  const pick = (index: number) => send(index, choices[index] === decline ? note : "");
  useNumberKeys(titles.length, pick);
  const [main, ...more] = allow;
  // Product decision: a plain push or PR request offers Allow for this task
  // beside the main allow (E11); it answers with that choice and covers the
  // task's later ones.
  const forTask = main !== undefined && choices.length > 0 && flag(at(prompt.detail, "pushes"));
  const allowForTask = () => {
    if (canAct && forTask) task.action({ kind: "respondNative", response: choices[main]!.response, forTask: true });
  };
  return (
    <div class="sheet-body approval">
      <SheetTitle>{asked.title}</SheetTitle>
      <Copyable text={asked.copy}>
        <div class="sheet-block approval-block selectable">
          {asked.rows.map((row, index) => (
            <div key={index} class="access-line">
              {row.label ? <span class="fog">{row.label}</span> : null}
              <span class={row.clamp ? "clamp-6" : undefined}>{row.text}</span>
            </div>
          ))}
        </div>
      </Copyable>
      {asked.reason ? <Copyable class="approval-reason selectable" text={asked.reason} /> : null}
      {decline && writing ? (
        <OwnAnswerRow index={null} focus prompt={`Tell ${asker} what to do instead`} value={typed}
          set={(value) => change((d) => d.type(value))} submit={() => { if (note) send(null, note); }} />
      ) : null}
      {/* Product decision: the first allowing choice is the solid main step,
          the platform's other allowing choices sit beside it outlined, and the
          refusing choices are quiet at the right. */}
      <div class="card-actions">
        {main !== undefined ? (
          <Button tactile="solid" class="card-primary approval-main" disabled={!canAct} why={task.whyNot()} tip={`${titles[main]}, ${main + 1}`}
            onClick={() => pick(main)}>{titles[main]}</Button>
        ) : null}
        {forTask ? (
          <Button tactile="ghost" class="card-secondary" disabled={!canAct} onClick={allowForTask}>Allow for this task</Button>
        ) : null}
        {more.map((index) => (
          <Button key={index} tactile="ghost" class="card-secondary" disabled={!canAct} why={task.whyNot()} tip={`${titles[index]}, ${index + 1}`}
            onClick={() => pick(index)}>{titles[index]}</Button>
        ))}
        <span class="card-quiet">
          {decline && !writing ? (
            <IconAction icon="pencil" title={`Tell ${asker} what to do instead`} onClick={() => setWriting(true)} />
          ) : null}
          {refuse.map((index) => (
            <Button key={index} tactile="ghost" class="card-tertiary" disabled={!canAct} why={task.whyNot()}
              tip={note && choices[index] === decline ? `${titles[index]} with your note` : `${titles[index]}, ${index + 1}`}
              onClick={() => pick(index)}>
              {titles[index]}
            </Button>
          ))}
        </span>
      </div>
    </div>
  );
}

// A run that may still be writing: what was seen running and whether it stopped.
// A blocked recovery has one way on, stopping what is left and checking again.
function StopChoices({ task, detail, recovery }: { task: TaskView; detail: JSONValue; recovery: boolean }) {
  const canAct = useCanAct(task);
  const [{ chosen }, change] = useSheetDraft(task);
  const setChosen = (index: number) => change((d) => d.choose(index));
  const targets = items(at(detail, "targets"));
  const titles = recovery ? ["Stop and check"] : ["It stopped", "Not sure"];
  const title = recovery ? "The last run may still be running"
    : targets.length > 1 ? "Did these commands stop?" : "Did this command stop?";
  const answer = () => {
    if (chosen === null) return;
    task.action(recovery ? { kind: "recover" } : { kind: "respond", accept: chosen === 0 });
  };
  useNumberKeys(titles.length, setChosen);
  const record = (command: string, directory: string, truncated: boolean, reference: { kind: "tool"; id: number } | null, key: number) => {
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
          const reference = tool > 0 ? { kind: "tool" as const, id: tool } : null;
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
  const running = useStore(task.store, (s) => s.control?.running === true);
  const canAct = useCanAct(task);
  const [{ chosen }, change] = useSheetDraft(task);
  const setChosen = (index: number) => change((d) => d.choose(index));
  useNumberKeys(1, setChosen);
  return (
    <div class="sheet-body">
      <SheetTitle tip="Queued messages stay; Resume sends them when you're ready.">Files changed outside this task</SheetTitle>
      <ChoiceRow index={1} title="Use current files" selected={chosen === 0} action={() => setChosen(0)} />
      <SheetFooter enabled={canAct && !running && chosen !== null}
        answer={() => task.action({ kind: "reconcileWorkspace" })} />
    </div>
  );
}

// ---- A platform's question or an MCP server's form --------------------------

// An MCP server asking the user for input mid-task. The server's text is
// untrusted and shown verbatim. A form sends only the fields the user
// entered; defaults are hints, never implicit answers. A link opens only in
// the browser, on the user's click. Decline refuses.
function ElicitationCard({ task, detail, respond, enabled }: {
  task: TaskView; detail: JSONValue; respond: (decision: "accept" | "decline", content?: JSONValue | null) => void; enabled: boolean;
}) {
  const [draft, change] = useSheetDraft(task);
  const params = at(detail, "params");
  const server = text(at(params, "serverName"));
  const url = text(at(params, "url"));
  const link = text(at(params, "mode")) === "url" && /^https?:\/\//i.test(url) ? url : null;
  const fields = parseFields(at(params, "requestedSchema"));
  const complete = fields.every((f) => !f.required || answered(draft.values.get(f.name)));
  const message = text(at(params, "message"));
  const set = (name: string, value: FieldValue) => change((d) => { d.values.set(name, value); });
  const send = () => {
    if (link && !draft.opened) {
      void native.openURL(link);
      change((d) => { d.opened = true; });
      return;
    }
    respond("accept", link ? null : formContent(fields, draft.values));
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
// Each question's options are a radio group: the arrow keys move and choose
// within it, round the ends, and Home and End go to the ends. Keys 1–9 work as on the other sheets, in the question that has
// the keyboard, else the first unanswered one; the number after the options
// takes the keyboard to that question's own answer field. Reaching an option
// with Tab or opening the sheet chooses nothing.
function UserInputCard({ task, claude, detail, respond, enabled }: {
  task: TaskView; claude: boolean; detail: JSONValue; respond: (decision: "accept" | "decline", content?: JSONValue | null) => void;
  enabled: boolean;
}) {
  const [draft, change] = useSheetDraft(task);
  const names = useId();
  const card = useRef<HTMLDivElement>(null);
  const questions = userQuestions(detail, claude);
  const key = (question: JSONValue) => questionKey(question, claude);
  const complete = questions.length > 0 && questions.every((q) => answered(draft.values.get(key(q))));
  const content = () => userInputContent(questions, claude, draft.values);
  const set = (id: string, value: FieldValue) => change((d) => { d.values.set(id, value); });
  // Each question with its options, read once per drawing.
  const asked = questions.map((question) => {
    const options = items(at(question, "options")).map((option) => ({ label: text(at(option, "label")), note: text(at(option, "description")) }));
    return { question, id: key(question), options, own: claude || flag(at(question, "isOther")) || options.length === 0 };
  });
  const choose = (id: string, label: string) => set(id, { kind: "choice", value: label });
  const arrows = (event: KeyboardEvent) => {
    const target = event.target as HTMLElement | null;
    const group = target?.closest<HTMLElement>('[role="radiogroup"]');
    if (!group || !target?.matches('[role="radio"]') || event.metaKey || event.ctrlKey || event.altKey) return;
    const all = [...group.querySelectorAll<HTMLElement>('[role="radio"]')];
    const next = radioKey(event.key, all.indexOf(target), all.length, true);
    if (next === null) return;
    event.preventDefault();
    // The radio's own press chooses, as a click would.
    all[next]?.click();
    all[next]?.focus();
  };
  useFocusedKey((event) => {
    if (!numberKeyFree(event)) return;
    const inside = (event.target as HTMLElement | null)?.closest<HTMLElement>("[data-question]");
    const focused = inside && card.current?.contains(inside) ? Number(inside.dataset.question) : null;
    const index = numberedQuestion(focused, asked.map((entry) => answered(draft.values.get(entry.id))));
    const entry = index === null ? undefined : asked[index];
    if (!entry) return;
    const count = entry.options.length;
    // The own answer row is numbered only after options.
    const number = numberChoice(event.key, count > 0 && entry.own ? count + 1 : count);
    if (number === null) return;
    event.preventDefault();
    const group = card.current?.querySelector(`[data-question="${index}"]`);
    const option = entry.options[number];
    if (!option) {
      group?.querySelector<HTMLElement>(".own-field")?.focus();
      return;
    }
    choose(entry.id, option.label);
    // The keyboard goes to the option, so the arrows go on from there.
    group?.querySelectorAll<HTMLElement>('[role="radio"]')[number]?.focus();
  });
  return (
    <div class="sheet-body" ref={card} aria-disabled={!enabled} onKeyDown={arrows}>
      {asked.map(({ question, id, options, own }, index) => {
        const value = draft.values.get(id);
        const chosen = value?.kind === "choice" ? options.findIndex((option) => option.label === value.value) : -1;
        const stop = radioStop(chosen, options.length);
        return (
          <div key={index} data-question={index}>
            <SheetQuestion id={`${names}-${index}`} text={text(at(question, "question"))} />
            {options.length ? (
              <div role="radiogroup" aria-labelledby={`${names}-${index}`}>
                {options.map((option, i) => (
                  <ChoiceRow key={i} index={i + 1} title={option.label} note={option.note}
                    selected={i === chosen} radio={{ stop: i === stop }} action={() => choose(id, option.label)} />
                ))}
              </div>
            ) : null}
            {own ? (
              <OwnAnswerRow index={options.length ? options.length + 1 : null} prompt="Type your own answer"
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
// roles it lacks, which join this task alone. The Lead's own row comes first,
// then each proposed role with the Lead's reason and its model and effort chip,
// which changes for this task only (E08). Return approves; with words in the
// field, Return sends them to the Lead instead, which rejects the proposal.
// Saving the team and adding roles happen in the panel's Team tab.
const isNew = (row: TeamRow) => row.proposed !== undefined && row.role === null;

// The rows start from the proposal; edits live in the sheet's draft until it is answered.
function TeamProposalCard({ task, proposal }: { task: TaskView; proposal: TeamProposal }) {
  const model = task.app;
  const app = useStoreKeys(model.store, ["crews"]);
  const question = useStore(task.store, (s) => s.control?.question);
  const lead = useStore(task.store, (s) => s.taskCrew?.members.find((m) => m.lead) ?? null, sameJSON);
  useEffect(() => { if (app.crews === null) model.loadCrews(); }, []);
  const [draft, change] = useSheetDraft(task);
  const rows = draft.team ?? proposalRows(proposal);
  const { typed } = draft;
  const setTyped = (value: string) => change((d) => { d.typed = value; });
  const list = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => dealFromLead(task, list.current), []);
  const capabilities = model.modelChoices(app);
  const shown = rows.map((row) => ({ row, levels: effortLevelsFor(capabilities, row.model) }));
  const canAct = useCanAct(task);
  // Only Auto's whole-team proposal sets the push permission (E08).
  const whole = question !== "Add to this team";
  const rowsApproval = teamApproval(rows);
  const team = rowsApproval && whole ? { ...rowsApproval, allow_push: !draft.askPush } : rowsApproval;
  const approvable = canAct && team !== null && shown.every(({ row, levels }) => row.effort !== null || levels.length === 0);
  const changeRow = (key: string, update: Partial<TeamRow>) =>
    change((d) => { d.team = rows.map((row) => (row.key === key ? { ...row, ...update } : row)); });
  const approve = () => {
    if (!approvable) return;
    const landing = fallIntoWhoChip(list.current).then(() => {
      if (task.teamLanding === landing) task.teamLanding = null;
    });
    task.teamLanding = landing;
    task.action({ kind: "approveTeam", team: team! });
  };
  const reject = () => {
    if (canAct && typed.trim() !== "") task.answerText(typed.trim());
  };
  // What the Lead does, as its saved role says it.
  const leadWork = model.roleList(app).find((role) => role.definition.name === "Lead")?.definition.description ?? "";
  // Review on the model Coding writes with is allowed, and said beside its chip.
  const writer = rows.find((row) => row.name === "Coding");
  const sameAsWriter = (row: TeamRow) => row.name === "Review" && writer?.model != null && row.model != null
    && writer.model.provider === row.model.provider && writer.model.model === row.model.model;
  const chip = (name: string, value: { model: ModelIdentity | null; effort: Effort | null },
    choose: (chosen: ModelIdentity, effort: Effort | null) => void, same = false) => (
    <span class="proposal-side">
      {same && writer ? <span class="proposal-same">same as {writer.name}</span> : null}
      <ModelEffortChip capabilities={capabilities} model={value.model} effort={value.effort}
        label={`Model and effort for ${name}`} problem={model.accountProblemTitle}
        waiting={model.waitingModels()} choose={choose} />
    </span>
  );
  return (
    <div class="sheet-body team-proposal">
      <div ref={list} class="proposal-rows">
        {lead ? (
          // The Lead is already working: its chip changes it from its next
          // call, as the Team tab's chip does.
          <div class="proposal-row proposal-lead">
            <RoleTile symbol={lead.symbol} size={14} bare />
            <span class="proposal-name">{lead.name}</span>
            <span class="proposal-reason" {...tipped(leadWork || undefined)}>{leadWork}</span>
            {lead.model ? chip(lead.name, lead, (chosen, effort) => task.setRoleModel(lead.id, chosen, effort ?? undefined)) : null}
          </div>
        ) : null}
        {shown.map(({ row }) => (
          <div key={row.key} class="proposal-row">
            <ProposalTile symbol={row.symbol} fresh={isNew(row)} />
            <span class="proposal-name">{row.name}{isNew(row) ? <span class="proposal-new">New</span> : null}</span>
            <span class="proposal-reason" {...tipped(row.reason || undefined)}>{row.reason}</span>
            {chip(row.name, row, (chosen, effort) => changeRow(row.key, { model: chosen, effort }), sameAsWriter(row))}
          </div>
        ))}
      </div>
      {whole ? (
        <div class="proposal-push">
          <PullRequestGlyph state="open" size={12} />
          <span><b>When the work is done</b> · push the branch and open a PR</span>
          <span class="spacer" />
          <Segments value={draft.askPush ? "ask" : "allow"} choose={(value) => change((d) => { d.askPush = value === "ask"; })}
            options={[["ask", "Ask me"], ["allow", "Allow"]]} />
        </div>
      ) : null}
      {/* The core titles a proposal for a team already working "Add to this team". */}
      <SheetFooter title={whole ? "Start with this team" : "Add to team"} enabled={approvable} answer={approve}>
        <OwnAnswerRow index={null} prompt="Tell Lead what to change" value={typed} set={setTyped}
          submit={() => (typed.trim() !== "" ? reject() : approve())} />
      </SheetFooter>
    </div>
  );
}

// A proposed role's bare mark, as on a task's call rows; the Lead deals it in
// and a new role's mark draws in (E08).
function ProposalTile({ symbol, fresh }: { symbol: RoleSymbol; fresh: boolean }) {
  return <span class={`proposal-tile${fresh ? " fresh" : ""}`}><RoleTile symbol={symbol} size={14} bare /></span>;
}

// Product decision: the Lead deals its team. Each proposed role's mark leaves
// the Lead's mark in the sheet's head and lands in its row, 70ms apart on a
// 0.42s ease; the row's name, reason, model and hairline follow it in. A new
// role's mark lands empty and draws in over 0.64s. The Lead's own row is
// already there. The rows and their order are the proposal's; nothing moves
// with Reduce Motion, and a proposal deals once even if the sheet is hidden
// and shown again.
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
    ], { duration: DEAL_MS, delay, easing: EASE, fill: "backwards" });
    row.querySelectorAll<HTMLElement>(".proposal-name, .proposal-reason, .proposal-side").forEach((words) => words.animate(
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
}

// Product decision: on Approve the proposed marks fall into the "who" chip
// under the composer, 40ms apart on a 0.32s ease. When the last lands, the
// chip's brass plate glints once and Auto becomes Auto team; roles added to a
// set team land in its chip as it is, with no glint. The composer, and its
// chip, replace the sheet only once the core takes the approval, so the marks wait where they were for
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
      ], { duration: FALL_MS, delay: index * FALL_STAGGER_MS, easing: EASE, fill: "both" });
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
