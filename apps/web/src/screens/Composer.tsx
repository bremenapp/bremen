// The message box under a task, and the lines that sit with it: queued
// follow-ups, attachments, the Lead's stop reason, servers a role left
// running, and how long the task worked.
import { useEffect, useLayoutEffect, useRef, useState } from "preact/hooks";
import { replyFlight, stillMotion } from "../app/flight";
import { activeMs, clock, countdown, counted, dayTime, duration, modelTitle, serverEndpoints, tokenCount } from "../app/format";
import { callByAttempt, type RoleCallEntry } from "../app/directChat";
import { pickModel } from "../ui/RoleSettings";
import { effortForModel, limitWindow } from "../app/effort";
import { recall, startAction, STATUS_LABEL } from "../app/text";
import { canStopCreation, creationActive } from "../app/creation";
import { leadMember } from "../app/teamRoles";
import { canEditQueued, signInFor, type QueuedMessage } from "../app/model";
import { providers } from "../app/usage";
import type { Receipt } from "../app/drafts";
import type { TaskView } from "../app/taskView";
import { useStore, useStoreKeys } from "../app/store";
import { Chooser, modelSections } from "../ui/Chooser";
import { Button, Copyable, CopyButton, Glyph, Icon, ProblemMark, ProviderMark, SendButton, Spinner, IconAction, providerLetter } from "../ui/common";
import { SignInLine } from "../ui/ConnectionProblemLine";
import { focusMessageBox } from "../ui/dropTarget";
import { AttachmentChips, autosize, BackToComposer, pasteAttachments, RetryNote } from "../ui/messageBox";
import { useMentions } from "../ui/Mentions";
import { RoleMark, RoleTile } from "../ui/RoleTile";
import { AutoChip, RoleChip } from "../ui/Who";
import { showPaneTab } from "../app/pane";
import type { ControlSnapshot, Effort, LeadStopReason, ModelIdentity, RoleIdentity, TaskStatus } from "../native/types";
import { canRewind } from "../app/attemptFiles";
import { useAttemptFiles } from "./thread/RoleConversation";
import { composing, composingKey, sendsOnReturn } from "../ui/sendsOnReturn";
import { useCanAct, useClock, useFocusedKey, usePushing } from "./paneHooks";
import { tipped } from "../ui/tips";
import { ContextMeter } from "./ContextMeter";

// The message box. Who works sits on the line under it; where lives in the panel.
// Given `to`, the box in a role's tab, it writes to that role call directly.
export function Composer({ task, to = null, openCall, back }: {
  task: TaskView; to?: RoleCallEntry | null; openCall: (entry: string) => void; back: () => void;
}) {
  const { queued, queueEdit } = useStoreKeys(task.store, ["queued", "queueEdit"]);
  const recovering = useStore(task.store, (s) => s.control?.recovering);
  const pending = useStore(task.store, s => s.outgoing);
  const running = useStore(task.store, s => s.control?.running);
  const outgoing = pending.filter(item => to ? item.to === to.attempt : running && item.to === null);
  if (recovering) return <div class="composer" role="status">Checking whether the last run stopped…</div>;
  return (
    <div class="composer">
      {to && outgoing.length > 0 && <div class="queue-tray"><OutgoingMessages task={task} outgoing={outgoing} /></div>}
      {!to && (queueEdit || queued.length > 0 || outgoing.length) ? <QueueTray task={task} queued={queued} outgoing={outgoing} /> : null}
      <HandBack task={task} to={to} back={back} />
      <MessageField task={task} to={to} openCall={openCall} />
    </div>
  );
}

// Product decision: once a role answers the user directly, this box stays
// until the conversation goes to the Lead. The app never guesses when the
// conversation is over. A conversation that stopped the Lead's work says so,
// in the role's conversation and in the Lead's.
function HandBack({ task, to, back }: { task: TaskView; to: RoleCallEntry | null; back: () => void }) {
  const control = useStore(task.store, (s) => s.control);
  const canAct = useCanAct(task);
  const pushing = usePushing(task);
  const paused = control?.paused_for ?? null;
  const call = to ?? (paused === null ? null : callByAttempt(task, paused));
  if (!control || !call) return null;
  const unsent = control.direct_exchanges.some((e) => e.call === call.attempt);
  if (!unsent && paused !== call.attempt) return null;
  const messages = control.direct_exchanges.find((e) => e.call === call.attempt)?.messages ?? 0;
  return (
    <div class="hand-back">
      {/* Product decision: one box over the message box (E23): what the Lead
          has not seen, then Send to Lead with the Lead's mark. */}
      <span class="hand-back-text">
        {paused === call.attempt
          ? <>Lead paused for {call.role} and waits until you send this conversation.</>
          : <>{counted(messages, "message")} Lead hasn't seen.</>}
      </span>
      <Button tactile="ghost" class="hand-back-send" disabled={!canAct || pushing} why={pushing ? "Opening PR" : task.whyNot()}
        onClick={() => task.sendToLead(call.role, back)}><RoleTile symbol="compass" size={12} bare />Send to Lead</Button>
    </div>
  );
}

// Direct conversations the Lead has not received yet go with the next
// message to the Lead; each chip opens its role conversation.
const NO_EXCHANGES: readonly { call: number; messages: number }[] = [];
function ExchangeChips({ task, openCall }: { task: TaskView; openCall: (entry: string) => void }) {
  const exchanges = useStore(task.store, (s) => s.control?.direct_exchanges ?? NO_EXCHANGES);
  const calls = exchanges.flatMap((e) => {
    const call = callByAttempt(task, e.call);
    return call ? [{ call, messages: e.messages }] : [];
  });
  if (calls.length === 0) return null;
  return (
    <div class="exchange-chips">
      {calls.map(({ call, messages }) => (
        <button key={call.attempt} type="button" class="exchange-chip" onClick={() => openCall(call.entry)}
          {...tipped(`Your conversation with ${call.role} goes with your next message to the Lead.`)}>
          <RoleTile symbol={call.symbol} size={16} />
          <span>{call.role} · {counted(messages, "message")}</span>
        </button>
      ))}
    </div>
  );
}

function MessageField({ task, to, openCall }: {
  task: TaskView; to: RoleCallEntry | null; openCall: (entry: string) => void;
}) {
  const model = task.app;
  const s = useStore(task.store, (state) => state);
  const alone = useStore(model.store, (state) => model.aloneRole(task.id, state));
  const bare = useStore(model.store, (state) => model.isBare(task.id, state));
  const field = useRef<HTMLTextAreaElement>(null);
  const canAct = useCanAct(task);
  const pushing = usePushing(task);
  // The role tab's box keeps its own text and takes no attachments.
  const draft = to ? s.roleDraft : s.draft;
  const setDraft = (text: string) => (toNow.current ? task.setRoleDraft(text) : task.setDraft(text));
  useStore(model.store, state => state.importing.includes(task.id));
  // Ask once per file selection, never per keystroke. Send still checks the
  // current saved files against the question visible at the time of sending.
  const files = to || pushing ? null : s.attachments;
  const [preview, setPreview] = useState<{ files: typeof files; text: string } | null>(null);
  useEffect(() => {
    if (!files?.length) return;
    let active = true;
    void task.attachmentInput(files).then(input => {
      if (active) setPreview({ files, text: input.text });
    }, () => { /* The actual send reports host errors. */ });
    return () => { active = false; };
  }, [task, files]);
  const { why, limit } = task.messageReadiness(!!to, preview && preview.files === files ? preview.text : "");
  const sendable = !why;
  const stoppable = s.control?.can_cancel === true;
  // The Lead's suggested next message takes the placeholder's place; Tab fills
  // it in. A message to one role's call is not the Lead's to suggest.
  const suggestion = to === null && draft === "" && s.control?.next_instruction ? s.control.next_instruction : null;
  // @ lists the task's work folder.
  const toNow = useRef(to);
  toNow.current = to;
  const mentions = useMentions(model, bare ? null : s.workspace?.path ?? null, field, draft, setDraft);
  const mentionsNow = useRef(mentions);
  const blockedByLimit = useRef(false);
  blockedByLimit.current = !!limit;
  mentionsNow.current = mentions;

  // Return queues a message for the Lead while the task works and Option-Return
  // sends it now; Shift-Return adds a line, with a Hangul syllable still being
  // composed committed first.
  useEffect(() => {
    const element = field.current;
    if (!element) return;
    return sendsOnReturn(element, (now) => {
      const role = toNow.current;
      if (role && task.panel.state.role !== role.entry) return;
      setDraft(element.value);
      if (!blockedByLimit.current) task.sendMessage(role?.attempt, now);
    }, () => mentionsNow.current.open(), { optionSends: true });
  }, []);
  // The model's draft wins when it changes from outside: a sent message, a
  // browser note or a filled suggestion. Never while the input method composes.
  useLayoutEffect(() => {
    const element = field.current;
    if (element && element.value !== draft && !composing(element)) element.value = draft;
    autosize(element);
  }, [draft]);
  // Opening a task puts the cursor in the message box, not on a sidebar button.
  // The screen remounts per task; in split view only the focused pane's box takes
  // it, so a sheet closing in the other pane never pulls the cursor away.
  useEffect(() => {
    const previous = document.activeElement;
    if (!to && previous?.closest(".queue-edit") && field.current?.closest(".composer")?.contains(previous)) return;
    const frame = requestAnimationFrame(() => {
      if (task.app.focused() === task && document.activeElement === previous) field.current?.focus();
    });
    return () => cancelAnimationFrame(frame);
  }, []);
  // ⌘. stops what can be stopped.
  useFocusedKey((event) => {
    if (event.metaKey && event.key === "." && stoppable && canAct) {
      event.preventDefault();
      task.action({ kind: "cancel" });
    }
  });

  // ↑ and ↓ in an empty box step through the messages sent here.
  const recalled = useRef<number | null>(null);
  const keydown = (event: KeyboardEvent) => {
    if (mentions.keydown(event)) return;
    const element = event.currentTarget as HTMLTextAreaElement;
    if ((event.key === "ArrowUp" || event.key === "ArrowDown") && (element.value === "" || recalled.current !== null) && !event.shiftKey && !event.altKey && !event.metaKey
      && !event.ctrlKey && !composingKey(event)) {
      const step = recall(sentMessages(task, to), element.value, recalled.current, event.key === "ArrowUp" ? "up" : "down");
      if (step) {
        event.preventDefault();
        recalled.current = step.at;
        setDraft(step.text);
        return;
      }
    }
    // ⌘Return sends from anywhere in the text.
    if (event.key === "Enter" && event.metaKey && !composingKey(event)) {
      event.preventDefault();
      setDraft(element.value);
      if (sendable) task.sendMessage(to?.attempt);
      return;
    }
    // Plain Tab copies the suggestion into an empty draft; it never sends.
    if (event.key === "Tab" && suggestion && canAct && !event.shiftKey && !event.altKey && !event.metaKey
      && !event.ctrlKey && !composingKey(event) && element.value === "") {
      event.preventDefault();
      task.setDraft(suggestion);
    }
  };
  const editor = (
    <div class="editor">
      {suggestion ? (
        <div class="editor-hint suggestion">
          <span class="suggestion-text">{suggestion}</span>
          <span class="tab-key">Tab</span>
        </div>
      ) : draft === "" ? (
        // The box names who reads the message: the Lead, the role call open
        // here, or the one role at work.
        <div class="editor-hint">{`Message ${to?.role ?? alone?.name ?? "Lead"}`}</div>
      ) : null}
      <textarea
        ref={field}
        rows={1}
        aria-label="Message"
        aria-description={suggestion ? `Suggested: ${suggestion}. Press Tab to fill it in.` : undefined}
        onInput={(event) => {
          autosize(event.currentTarget);
          setDraft(event.currentTarget.value);
          mentions.update();
        }}
        onKeyDown={keydown}
        onKeyUp={mentions.keyup}
        onClick={mentions.update}
        onBlur={mentions.close}
        onPaste={to ? undefined : (event) => pasteAttachments(event, model, task.id)}
      />
      {mentions.pills}
    </div>
  );
  // Product decision (E18, R2): while work can be stopped, a quiet Stop sits
  // before the send button. While the task works, the Lead's box sends with
  // Queue (↩), which holds the message until the Lead wakes; ⌥↩ has the Lead
  // read it at its next safe point instead, as Queue's tip says. Roles keep
  // working either way. The Lead's context shows under the box (UsageStrip).
  const queues = !to && s.control?.running === true;
  const button = (
    <>
      {stoppable ? (
        <Button tactile="ghost" class="stop" disabled={!canAct} why={task.whyNot()} tip="Stop ⌘." aria-label="Stop"
          onClick={() => task.action({ kind: "cancel" })}>
          <span class="stop-square" />
        </Button>
      ) : null}
      {queues ? (
        <Button tactile="solid" class={`queue-send${sendable ? " on" : ""}`} disabled={!sendable} why={why ?? undefined}
          tip="Lead reads it when its turn ends. ⌥⏎ sends it now, for Lead's next step"
          onClick={() => task.sendMessage(undefined, false)}>
          <Icon name="arrowUp" size={12} />Queue<span class="key">⏎</span>
        </Button>
      ) : (
        <Button tactile="solid" class="send" disabled={!sendable} why={why ?? undefined} tip="↩ to send, ⇧↩ for a new line"
          aria-label={to ? `Send to ${to.role}` : "Send"} onClick={() => task.sendMessage(to?.attempt)}>
          <SendButton on={sendable} />
        </Button>
      )}
    </>
  );
  return (
    <div class="input-card message-card" data-attach={to ? undefined : "task"} data-task={task.id}>
      {mentions.list}
      {limit && <div class="message-limit" role="alert">{limit}</div>}
      {to ? null : <ExchangeChips task={task} openCall={openCall} />}
      {to ? null : <AttachmentChips items={s.attachments} remove={(id) => task.removeAttachment(id)} />}
      <div class="message-row bottom">
        {/* Product decision: the recipient sits inside the card, not only in the hint. */}
        {to ? (
          <span key={to.attempt} class="recipient" {...tipped(`Writes to ${to.role} directly`)}>
            <RoleTile symbol={to.symbol} size={20} />
            <span class="recipient-name">{to.role}</span>
          </span>
        ) : null}
        {editor}
        {button}
      </div>
    </div>
  );
}

// Messages sent during work, stacked on the message box in send order, with
// no heading. The Lead reads them when it wakes, or at its next safe point
// for one sent now; then they move into the thread. Until the core delivers
// one, it can be edited in place or dropped, and a queued one sent now.
// A message still on its way to the core is the last row, quiet, or red with
// Retry when the send failed.
function QueueTray({ task, queued, outgoing }: {
  task: TaskView; queued: readonly QueuedMessage[]; outgoing: TaskView["store"]["state"]["outgoing"];
}) {
  const busy = useStore(task.store, (s) => s.busy);
  const edit = useStore(task.store, s => s.queueEdit);
  const current = edit && queued.find(q => canEditQueued(edit, q));
  const connected = useStore(task.store, s => s.connected);
  return (
    <div class="queue-tray" aria-busy={busy}>
      {connected && edit && !current ? (
        <div role="status">
          <div>This message changed or left the queue. Copy your edit before dismissing it.</div>
          <div class="queue-edit">
            <textarea aria-label="Unsaved edit" readOnly value={edit.text} />
            <CopyButton text={() => edit.text} tip="Copy edit" />
            <Button tactile="ghost" disabled={busy} onClick={() => task.editQueued(null)}>Dismiss</Button>
          </div>
        </div>
      ) : null}
      {queued.map((item, index) => (
        // The next message to go carries the name of the reply it becomes.
        <div key={item.id} class="queue-item" style={index === 0 ? replyFlight(item.text) : undefined}>
          <AttachmentChips items={item.files} />
          {edit && current === item ? (
            <QueueEdit task={task} item={item} text={edit.text} busy={busy} />
          ) : (
            <div class="queue-line">
              <QueueRecipient task={task} to={item.to} />
              {item.to === null ? <span class="queue-mark"><Icon name="queue" size={12} /></span> : null}
              <span class="queue-text">{item.text}</span>
              {item.editable ? (
                <span class="queue-actions">
                  {item.held ? (
                    <Button tactile="ghost" tip="Send now" aria-label="Send queued message now" disabled={busy}
                      onClick={() => task.sendQueuedNow(item)}><Icon name="arrowUp" size={11} /></Button>
                  ) : null}
                  <Button tactile="ghost" tip="Edit" aria-label="Edit queued message" disabled={busy || !!edit}
                    onClick={() => task.editQueued(item)}><Icon name="pencil" size={11} /></Button>
                  <Button tactile="ghost" tip="Remove from queue" aria-label="Remove queued message" disabled={busy}
                    onClick={() => task.deleteQueued(item)}><Icon name="xmark" size={10} /></Button>
                </span>
              ) : null}
            </div>
          )}
        </div>
      ))}
      <OutgoingMessages task={task} outgoing={outgoing} />
    </div>
  );
}

function OutgoingMessages({ task, outgoing }: { task: TaskView; outgoing: TaskView["store"]["state"]["outgoing"] }) {
  return outgoing.map(item => {
    const text = item.input?.text ?? item.text;
    return (
      <div key={item.id} class={`queue-item outgoing${item.failure ? " failed" : ""}`}>
        <AttachmentChips items={item.input?.attachments ?? []} />
        <div class="queue-line">
          <span class="queue-mark"><Icon name="queue" size={12} /></span>
          <span class="queue-text">{text}</span>
          {item.failure && text && <CopyButton text={() => text} tip="Copy message" />}
          {item.failure && <OutgoingRetry task={task} item={item} />}
        </div>
      </div>
    );
  });
}

// Retry sends the same id, even if the first reply never arrived.
// The failure's own words are its tip and its copy button.
export function OutgoingRetry({ task, item, done }: { task: TaskView; item: Receipt; done?: () => void }) {
  const canAct = useCanAct(task);
  const pushing = usePushing(task);
  if (!item.failure) return null;
  const { error, uncertain } = item.failure;
  return (
    <span class="outgoing-failed">
      <span data-tip={error}>{uncertain ? "Delivery unconfirmed" : "Send failed"}</span>
      <CopyButton text={() => error} tip="Copy error" />
      <Button tactile="ghost" class="outgoing-retry" disabled={!canAct || pushing} why={pushing ? "Opening PR" : task.whyNot()} onClick={() => { task.retryOutgoing(item.id); done?.(); }}>Retry</Button>
      {!uncertain && item.to === null && <BackToComposer task={task} className="outgoing-back"
        restore={() => task.restoreRejected(item.id)} done={done} />}
    </span>
  );
}

// A message to a role call carries that role's tile; the Lead's carry the queue mark.
function QueueRecipient({ task, to }: { task: TaskView; to: number | null }) {
  const call = to === null ? null : callByAttempt(task, to);
  if (!call) return null;
  return (
    <span class="queue-recipient" data-tip={`To ${call.role}`} aria-label={`To ${call.role}`}>
      <RoleTile symbol={call.symbol} size={16} />
    </span>
  );
}

function QueueEdit({ task, item, text, busy }: { task: TaskView; item: QueuedMessage; text: string; busy: boolean }) {
  const field = useRef<HTMLTextAreaElement>(null);
  const limit = task.queuedLimit(item, text);
  useEffect(() => {
    const element = field.current;
    if (!element) return;
    // An edit usually adds to the text, so start at the end.
    if (task.app.focused() === task) element.focus();
    element.setSelectionRange(element.value.length, element.value.length);
    autosize(element, 120);
    return sendsOnReturn(element, () => task.saveQueued());
  }, []);
  return (
    <>
      {limit && <div class="message-limit" role="alert">{limit}</div>}
      <div class="queue-edit">
        <textarea ref={field} rows={1} aria-label="Queued message" value={text} readOnly={busy}
          onInput={(event) => { task.editQueued(item, event.currentTarget.value); autosize(event.currentTarget, 120); }}
          onKeyDown={(event) => { if (!busy && event.key === "Escape" && !composingKey(event)) task.editQueued(null); }} />
        <Button tactile="ghost" class="queue-cancel" disabled={busy} onClick={() => task.editQueued(null)}>Cancel</Button>
        <Button tactile="ghost" class="queue-save" disabled={busy || !!limit || (!item.files.length && !text.trim())} onClick={() => task.saveQueued()}>Save</Button>
      </div>
    </>
  );
}

// Product decision: who works sits under the message box, never in the task
// header, which holds only the title and its actions. A team or Auto only
// shows its chip; one role alone also picks its model and can hand the task
// to a team, keeping the conversation.
function WhoRow({ task }: { task: TaskView }) {
  const row = useStore(task.app.store, (s) => task.app.taskRow(task.id, s));
  const crew = useStore(task.store, (s) => s.taskCrew);
  const awaiting = useStore(task.store, (s) => s.control?.awaiting_team === true);
  const plate = useApprovedPlate(task, !awaiting);
  if (row?.alone) return <AloneActions task={task} role={row.alone} />;
  if (!crew) return null;
  // A saved team keeps its name. Auto's team is ad hoc and has no name; it
  // shows as approved once the core says so and its tiles have landed.
  if (crew.name === null && !plate.approved) return <AutoChip menu={false} />;
  // Product decision (E09): while the task works, its team is a button without
  // a border: its roles' marks and name, opening the panel's Team tab. Picking a
  // team (⌄) is New task's; Save team is on the result card and the panel.
  const name = crew.name ?? "Auto team";
  return (
    <Button tactile="ghost" class="task-team-button" tip="Show team ⌥⌘0" aria-label={`${name}, show team`}
      onClick={() => showPaneTab(task.panel, "team")}>
      <span class={`task-team${plate.glint && crew.name === null ? " glint" : ""}`} data-who-chip="team">
        <span class="task-team-marks">
          {[...crew.members].sort((a, b) => Number(b.lead) - Number(a.lead)).map((m) => <RoleTile key={m.id} symbol={m.symbol} size={12} bare />)}
        </span>
        <span class="chip-title">{name}</span>
      </span>
    </Button>
  );
}

// Auto's plate names the team once its tiles have fallen into this pane's
// chip, and glints once if it saw the approval happen. The chip often mounts
// only as the sheet gives way to the composer, so a fall still under way counts
// as seeing it. A task opened already approved shows Auto team still.
function useApprovedPlate(task: TaskView, approved: boolean): { approved: boolean; glint: boolean } {
  const [landed, setLanded] = useState<"still" | "glint" | null>(approved && task.teamLanding === null ? "still" : null);
  useEffect(() => {
    if (!approved) {
      setLanded(null);
      return;
    }
    let live = true;
    (task.teamLanding ?? Promise.resolve()).then(() => {
      if (live) setLanded((shown) => shown ?? (stillMotion() ? "still" : "glint"));
    });
    return () => { live = false; };
  }, [approved]);
  return { approved: approved && landed !== null, glint: landed === "glint" };
}

function AloneActions({ task, role }: { task: TaskView; role: RoleIdentity }) {
  const model = task.app;
  const app = useStoreKeys(model.store, ["crews"]);
  const s = useStore(task.store, (state) => state);
  const capabilities = model.modelChoices(app);
  const lead = leadMember(s.taskCrew);
  const chosen = lead?.model ?? null;
  const idle = s.control?.running !== true;
  return (
    <>
      <Chooser width={260} filterPrompt="Search models" disabled={!idle} tactile="plain"
        label={`${role.name}, ${chosen ? modelTitle(chosen.model) : ""}`}
        sections={() => modelSections(capabilities, chosen, (c) => pickModel(c, lead?.effort ?? undefined, (model, effort) => task.setChatModel(model, effort)), model.accountProblemTitle, model.waitingModels())}>
        <RoleChip symbol={role.symbol} name={role.name} model={chosen} />
      </Chooser>
      {/* Product decision: Add a team hands the chat straight to an Auto team, no menu. */}
      <Button tactile="ghost" class="make-task" disabled={!idle} onClick={() => task.promoteChat()}>
        <Icon name="plus" size={10} />Add a team
      </Button>
    </>
  );
}

// Who works, then how long the task worked and how many tokens it used. Per
// task only; the sidebar holds the plan's windows.
export function UsageStrip({ task }: { task: TaskView }) {
  const totals = useStore(task.store, (s) => s.report?.totals ?? null);
  const now = useClock(1000, totals?.running === true);
  return (
    <div class="usage-strip">
      <span class="who-row"><WhoRow task={task} /></span>
      <span class="spacer" />
      {/* Product decision (R2, T1): the Lead's context, then time and tokens,
          one quiet line of tabular figures. */}
      <ContextMeter task={task} />
      {totals ? <span class="usage-strip-figures">{duration(activeMs(totals, now))}</span> : null}
      {totals?.total_tokens ? (
        <span class="usage-strip-figures">{`${tokenCount(totals.total_tokens)}${totals.tokens_incomplete ? "+" : ""} tokens`}</span>
      ) : null}
    </div>
  );
}

// Above the message box while the Lead waits or stops: one line with a mark,
// a short name, a quiet sentence and the one thing to do, without a tile.
// Product decision: no progress line sits here; only waiting (connection,
// limit, a retry, a worktree being made) and a stop. A stop the user made is
// quiet and does not count as needing them.
export function LeadStopRow({ task: view }: { task: TaskView }) {
  const model = view.app;
  const s = useStoreKeys(model.store, ["home", "older", "busy", "creation", "workspaceRetries"]);
  const control = useStore(view.store, (state) => state.control);
  const waits = useStore(view.store, (state) => view.waitsForUser(state));
  const canAct = useCanAct(view);
  const id = view.id;
  const task = model.taskRow(id, s);
  useEffect(() => {
    if (s.creation && creationActive(s.creation) && s.creation.progress?.task_id === id) return;
    if (task?.prepared === false || task?.status?.kind === "stopped") model.loadWorkspaceRetry(id);
  }, [id, task?.prepared, task?.status?.kind, s.creation?.state]);
  const limit = control?.waiting_limit ?? control?.limit_question;
  const waitingUntil = control?.waiting_until ?? null;
  const provider = limit?.model.provider ?? view.chatModel()?.provider ?? null;
  const providerName = provider ? providers.name(provider) : "Lead";
  const span = limit ? limitWindow(s.home?.usage ?? [], limit) : null;
  const start = startAction(control);
  const go = () => {
    if (!start) return;
    view.action({ kind: start.kind });
    // The row goes once the run starts, so the keyboard moves to the message box.
    const pane = model.store.state.panes.findIndex((shown) => shown.id === id);
    if (pane >= 0) focusMessageBox(pane);
  };
  const resume = (title: "Run" | "Resume" | "Try again") => (
    <IconAction icon={title === "Try again" ? "refresh" : "play"} title={title} disabled={!canAct || !start} why={view.whyNot()} onClick={go} />
  );
  const creation = s.creation;
  if (creation && creationActive(creation) && creation.progress?.task_id === id) {
    return (
      <StopRow line={<><Spinner size={10.5} color="var(--quiet)" /><b>{canStopCreation(creation) ? "Creating a worktree" : "Stopping"}</b></>}
        action={<IconAction icon="stop" title="Stop" disabled={s.busy || !canStopCreation(creation)} onClick={() => model.cancelCreation(creation.operation_id)} />} />
    );
  }
  const offer = s.workspaceRetries.get(id);
  if (offer && "error" in offer && task?.prepared === false) {
    return <StopCard failure head={<b>Couldn’t check the worktree</b>} meta={offer.error}>
      <Button tactile="ghost" onClick={() => void model.loadWorkspaceRetry(id)}>Reload details</Button>
    </StopCard>;
  }
  if (offer && "token" in offer) {
    return (
      <StopCard failure head={<b>Couldn't create a worktree</b>} meta={<RetryNote retry={offer} />}>
        <Button tactile="solid" class="card-primary" disabled={s.busy || !!(creation && creationActive(creation))} onClick={() => model.retryWorkspace(id, offer.token)}>Try again</Button>
      </StopCard>
    );
  }
  const stall = transportStop(control?.lead_stop_reason, providerName);
  const stallLine = (retrying: boolean) => stall && (
    <>{stall.network ? <Icon name="wifiSlash" size={12} /> : <ProblemMark />}<b>{stall.title}</b>
      {retrying && stall.text ? <span class="stop-text">{stall.text}</span> : null}</>
  );
  const retry = control?.request_retry;
  if (retry) {
    return (
      <StopRow line={<><ProblemMark /><b>{requestRetryText(providers.name(retry.provider))}</b></>}
        action={<RetryClock at={retry.at_ms} />} />
    );
  }
  if (control?.retrying_connection) {
    return <StopRow line={stallLine(true)} action={<RetryClock at={control.connection_retry_at_ms ?? null} />} />;
  }
  if (waitingUntil != null) {
    return (
      <StopRow
        line={<>{provider ? <ProviderMark provider={provider} size={6} /> : null}<b>{providerName} {span ? `${span} ` : ""}limit</b>
          <span class="stop-text">Continues when it resets</span></>}
        action={<span class="stop-countdown"><Glyph kind="clock" size={12} /><Countdown until={waitingUntil} /></span>} />
    );
  }
  if (control?.retry_direct != null && start?.kind === "run" && !view.asksInSheet()) {
    const target = callByAttempt(view, control.retry_direct);
    return <StopRow line={<b>{target ? `Message to ${target.role} didn’t start` : "Direct message didn’t start"}</b>}
      action={resume("Try again")} />;
  }
  if (control?.running || waits) return null;
  if (control?.quit_stop) return <QuitCard task={view} stop={control.quit_stop} />;
  if (control?.lead_stop_reason === "signed_out") {
    return <SignedOutCard view={view} provider={provider} account={control.lead_account ?? null} />;
  }
  if (stall) return <StopRow line={stallLine(false)} action={resume("Try again")} />;
  const stopped = leadStopLine(control?.lead_stop_reason, providerName, task?.status, control?.lead_stop_detail);
  if (stopped) {
    return (
      <StopCard failure head={<><RoleTile symbol="compass" size={14} bare /><span class="card-who"><b>{stopped.title}</b></span></>}
        block={stopped.text || undefined}>
        <Button tactile="solid" class="card-primary" disabled={!canAct || !start} why={view.whyNot()} onClick={() => go()}>Retry</Button>
      </StopCard>
    );
  }
  if (start) {
    return <StopRow line={<>{start.kind === "resume" && <Icon name="pause" size={9} />}<b>{start.line}</b></>} action={resume(start.title)} />;
  }
  return null;
}
// E41, E51: the Lead's account signed out. Sign in again runs the CLI's own
// sign-in in the browser; once it ends, the account is checked again and the
// task waits for Resume. Product decision: each role of the task that runs on
// the signed-out account gets a row (the role, its model struck out, an arrow,
// another connected model, the first one preselected), and Continue with these
// models moves those roles to them for this task and goes on. A chat, or no
// other connected model, offers only Sign in again.
function SignedOutCard({ view, provider: last, account: stopped }: { view: TaskView; provider: string | null; account: string | null }) {
  const model = view.app;
  const s = useStoreKeys(model.store, ["home", "busy", "crews"]);
  const crew = useStore(view.store, (state) => state.taskCrew);
  // The account the Lead stopped on; the task's Lead model before its first reply.
  const lead = leadMember(crew)?.model;
  const provider = last ?? lead?.provider ?? null;
  const account = stopped ?? (lead?.provider === provider ? lead.account ?? null : null);
  const canAct = useCanAct(view);
  useEffect(() => { if (s.crews === null) model.loadCrews(); }, []);
  const info = provider ? providers.info(provider) : undefined;
  const providerName = provider ? providers.name(provider) : "Lead";
  const signIn = info ? signInFor(s.home, info.provider, null) : null;
  const signing = signIn && !signIn.adding && (signIn.account == null || signIn.account === account) ? signIn : null;
  const signedOut = (m: ModelIdentity | null): boolean =>
    m !== null && m.provider === provider && (account === null || m.account === account);
  const roles = model.isAlone(view.id) ? [] : (crew?.members ?? []).filter((m) => signedOut(m.model));
  const choices = model.modelChoices().filter((c) => !signedOut(c.model) && model.accountProblemTitle(c.model.provider, c.model.account) === null);
  const [picks, setPicks] = useState<ReadonlyMap<string, { model: ModelIdentity; effort: Effort }>>(new Map());
  const first = choices[0];
  const swaps = first ? roles.map(role => ({
    ...role, target: picks.get(role.id) ?? { model: first.model, effort: effortForModel(first, role.effort) },
  })) : [];
  const ready = swaps.every(role => role.target.effort != null);
  const label = model.modelChoices().find((c) => signedOut(c.model))?.account_label ?? null;
  const go = () => {
    if (!ready) return;
    view.action({
      kind: "continueOnModels",
      models: swaps.map(({ id, target }) => ({ role: id, model: target.model, effort: target.effort! })),
    });
    const pane = model.store.state.panes.findIndex((shown) => shown.id === view.id);
    if (pane >= 0) focusMessageBox(pane);
  };
  return (
    <StopCard head={<>{provider ? <span class="usage-tile">{providerLetter(provider)}</span> : null}
      <span class="card-who"><b>{providerName}</b> needs you to sign in again</span></>}
      meta={label ?? undefined}
      text={swaps.length > 0 ? undefined : "Lead waits until you sign in; nothing is lost."}
      body={swaps.length > 0 ? (
        <div class="limit-swaps">
          {swaps.map((role) => {
            const chosen = role.target;
            return (
              <div class="limit-swap" key={role.id}>
                <span class="limit-swap-role"><RoleMark symbol={role.symbol} size={14} />{role.name}</span>
                <span class="limit-swap-from">{role.model ? modelTitle(role.model.model) : ""}</span>
                <span class="fog"><Icon name="arrowRight" size={10} /></span>
                <Chooser width={260} tactile="plain" label={`Model for ${role.name}`} disabled={!canAct}
                  sections={() => modelSections(choices, chosen?.model,
                    (picked) => pickModel(picked, role.effort, (model, effort) => setPicks(new Map(picks).set(role.id, { model, effort }))))}>
                  <span class="limit-swap-to">
                    <span>{chosen.effort ? modelTitle(chosen.model.model) : "Choose effort"}</span>
                    <span class="fog"><Icon name="chevronDown" size={8} /></span>
                  </span>
                </Chooser>
              </div>
            );
          })}
        </div>
      ) : undefined}>
      {signing ? <SignInLine model={model} progress={signing} disabled={s.busy} /> : (
        <Button tactile="solid" class="card-primary" disabled={!info || s.busy}
          onClick={() => { if (info) model.signIn(info.provider, account ?? undefined); }}>Sign in again</Button>
      )}
      {swaps.length > 0 && !signing ? (
        <Button tactile="ghost" class="card-secondary" disabled={!canAct || !ready} why={view.whyNot()} onClick={go}>Continue with these models</Button>
      ) : null}
    </StopCard>
  );
}
// E52: Bremen closed (a quit or a crash) while the task worked. Resume starts
// the stopped role calls again with the same instructions; Hand back to Lead
// lets the Lead re-plan instead, and needs a role call to hand back. Rewind
// its changes puts the files back to before the first stopped call, when that
// call has a start snapshot. The body says the changes are kept only when the
// first stopped call changed files.
function QuitCard({ task, stop }: { task: TaskView; stop: NonNullable<ControlSnapshot["quit_stop"]> }) {
  const s = useStoreKeys(task.store, ["control", "connected", "busy", "workspace", "workspaceRestore"]);
  const canAct = useCanAct(task);
  const first = stop.roles[0] ?? null;
  const files = useAttemptFiles(task, first?.attempt_id ?? -1);
  const names = stop.roles.map((role) => role.role?.name ?? "A role");
  const who = names.length === 0 ? "Lead"
    : names.length === 1 ? names[0]
    : names.length === 2 ? `${names[0]} and ${names[1]}`
    : `${names[0]} and ${names.length - 1} more`;
  const changed = first ? (files.diff?.files.length ?? 0) > 0 : false;
  const checkpoint = first && files.snapshots?.attempt_id === first.attempt_id ? files.snapshots.checkpoint_id : null;
  const rewindable = first !== null && task.canRestoreFiles(s) && canRewind(files) && checkpoint != null;
  const one = names.length === 1;
  // Until the call's files are read, the body would say the wrong thing.
  const reading = first !== null && (files.loading || (files.snapshots === null && files.error === null));
  const text = names.length === 0 ? "Resuming continues Lead from where it stopped."
    : reading ? undefined
    : changed
      ? one
        ? "Its changes are kept."
        : "Their changes are kept."
      : one
        ? `Resuming starts a new ${names[0]} call with the same instructions; Lead can also re-plan the rest.`
        : "Resuming starts the calls again with the same instructions; Lead can also re-plan the rest.";
  const resume = (handBack: boolean) => {
    task.action({ kind: "resume", handBack });
    const pane = task.app.store.state.panes.findIndex((shown) => shown.id === task.id);
    if (pane >= 0) focusMessageBox(pane);
  };
  return (
    <StopCard head={<><Icon name="power" size={11} /><span class="card-who"><b>Bremen closed while {who} {names.length > 1 ? "were" : "was"} working</b></span></>}
      meta={dayTime(stop.at_ms)} text={text}>
      <Button tactile="solid" class="card-primary" disabled={!canAct} why={task.whyNot()} onClick={() => resume(false)}>
        Resume<Icon name="return" size={11} />
      </Button>
      {names.length > 0 ? (
        <Button tactile="ghost" class="card-secondary" disabled={!canAct} why={task.whyNot()} onClick={() => resume(true)}>Hand back to Lead</Button>
      ) : null}
      {rewindable ? (
        <span class="card-quiet">
          <Button tactile="ghost" class="card-tertiary" disabled={!task.canAct()} why={task.whyNot()}
            tip="Later changes go back too. You can undo."
            onClick={() => task.rewindFiles(first!.attempt_id, first!.role?.name ?? "", checkpoint!)}>Rewind its changes</Button>
        </span>
      ) : null}
    </StopCard>
  );
}
// A stop the connection retry waits out: a lost network connection, or a CLI
// that never answered while starting its session, with the network fine. The
// text says what happens while the retry waits.
export function transportStop(reason: LeadStopReason | null | undefined, providerName: string):
  { network: boolean; title: string; text: string } | null {
  if (reason === "disconnected") return { network: true, title: "Offline", text: "Lead continues when the connection is back" };
  if (reason === "unresponsive") return { network: false, title: `${providerName} not responding`, text: "" };
  return null;
}
// The Lead's error row: its title and the error under it, or null for no error.
// A give-up is named for how the CLI kept failing, with the failure's text saved
// with the task, which a restart keeps. Any other error shows the worker's
// status, titled by its label. Every Lead failure records a stop reason; none
// left means a sign-out that a later check lifted, which an ordinary Resume answers.
export function leadStopLine(reason: LeadStopReason | null | undefined, providerName: string,
  status: TaskStatus | null | undefined, saved: string | null | undefined): { title: string; text: string } | null {
  if (reason === "kept_exiting") return { title: `${providerName} keeps exiting`, text: saved ?? "" };
  if (reason === "kept_not_responding") return { title: `${providerName} not responding`, text: saved ?? "" };
  if (status?.kind !== "stopped" || status.reason !== "error" || reason === null) return null;
  const label = status.label ? STATUS_LABEL[status.label] : null;
  return { title: label?.title ?? "Lead stopped", text: status.detail ?? label?.fallback ?? "" };
}
// The row while a failed model request waits to go again, named for the
// provider whose attempt retries it.
export function requestRetryText(providerName: string): string {
  return `${providerName} request failed`;
}
// Product decision: a stop that needs the user (an error, a sign-in, a failed
// worktree) is a decision card above the composer, which stays usable: red
// with a triangle for a failure, amber with a dot otherwise. Its saved text is a
// mono block to copy; its actions are the card's one row.
function StopCard({ failure = false, head, meta, text, block, body, children }: {
  failure?: boolean; head: preact.ComponentChildren; meta?: preact.ComponentChildren; text?: string; block?: string;
  body?: preact.ComponentChildren; children: preact.ComponentChildren;
}) {
  return (
    <div class={`decision-card${failure ? " failure" : ""}`} role="group">
      <div class="card-head">
        {failure ? <ProblemMark /> : <span class="card-dot" />}
        {head}
        <span class="spacer" />
        {meta ? <span class="card-meta">{meta}</span> : null}
      </div>
      {text ? <div class="card-text">{text}</div> : null}
      {block ? (
        <Copyable text={block}>
          <div class="sheet-block card-block selectable"><span class="clamp-6">{block}</span></div>
        </Copyable>
      ) : null}
      {body}
      <div class="card-actions">{children}</div>
    </div>
  );
}
function StopRow({ line, action }: { line: preact.ComponentChildren; action: preact.ComponentChildren }) {
  return (
    <div class="stop-row">
      <span class="stop-line">{line}</span>
      <span class="spacer" />
      {action}
    </div>
  );
}
function RetryClock({ at }: { at: number | null }) {
  const now = useClock(1000);
  return <span class="stop-countdown">{retryClockText(at, now)}</span>;
}
// A retry without a time, or past it, is going now.
export function retryClockText(at: number | null, now: number): string {
  return at && at > now ? `Trying again in ${clock(at - now)}` : "Trying again";
}
function Countdown({ until }: { until: number }) {
  useClock(30_000);
  return <span>{countdown(until)}</span>;
}
// Servers a role started keep running after it finishes, so they stay on the strip with a Stop.
// Product decision: check every five seconds while a visible task, terminal
// or server can have listeners. An idle task needs no timer.
export function ServerStrip({ task }: { task: TaskView }) {
  const servers = useStore(task.store, (s) => s.servers);
  const shown = useStore(task.app.store, (s) => s.visible);
  const terminal = useStore(task.panel, (s) => s.terminal);
  const running = useStore(task.store, (s) => s.control?.running);
  const session = useStore(task.store, (s) => s.connected ? s.control?.session : null);
  // A hidden terminal keeps running. Check once on return and on the
  // transition to idle, even when the last poll found no listeners.
  const active = running || terminal;
  useEffect(() => {
    if (shown && session) task.loadServers(session, true);
  }, [task, session, shown, active]);
  const watch = shown && (active || servers.length > 0);
  useEffect(() => {
    if (!watch || !session) return;
    const timer = setInterval(() => task.loadServers(session), 5000);
    return () => clearInterval(timer);
  }, [task, session, watch]);
  if (servers.length === 0) return null;
  return (
    <div class="server-strip">
      {servers.map((server, index) => (
        <div key={index} class="server-row copy-host">
          {server.owner === "terminal" ? (
            <span class="server-terminal"><Glyph kind="terminal" size={13} /></span>
          ) : <RoleTile symbol={server.role?.symbol ?? "code"} size={22} />}
          <span class="server-name">{server.owner === "terminal" ? "Terminal" : server.role?.name ?? "Server"}</span>
          <span class="server-endpoints selectable">{endpoints(server)}</span>
          {server.endpoints.length ? <CopyButton text={() => endpoints(server)} reveal /> : null}
          <span class="spacer" />
          {server.endpoints[0] ? (
            <Button tactile="ghost" class="server-action"
              onClick={() => task.openBrowser(server.endpoints[0]?.port)}>Open</Button>
          ) : null}
          <Button tactile="ghost" class="server-action" onClick={() => task.stopServer(server)}>Stop</Button>
        </div>
      ))}
    </div>
  );
}

function endpoints(server: { endpoints: readonly { address: string; port: number }[] }): string {
  return serverEndpoints(server.endpoints);
}

// Recall only messages sent to this recipient, oldest first.
function sentMessages(task: TaskView, to: RoleCallEntry | null): string[] {
  const sent: string[] = [];
  const add = (text: string) => {
    const body = text.trim();
    if (body !== "" && body !== sent.at(-1)) sent.push(body);
  };
  for (const { id, value } of task.thread.items) {
    if (!to && "user" in value) add(value.user.text);
    if (to?.entry === id && "branch" in value) {
      for (const reply of value.branch._0.replies ?? []) add(reply.question);
      break;
    }
  }
  return sent;
}
