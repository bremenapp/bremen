// The message box under a task, and the lines that sit with it: queued
// follow-ups, attachments, the Lead's stop reason, servers a role left
// running, and how long the task worked.
import { useEffect, useLayoutEffect, useRef, useState } from "preact/hooks";
import { clock, countdown, modelTitle, sameModel, tokenCount } from "../app/format";
import { AppModel, creationActive, providers, type QueuedMessage, type TaskAttachment } from "../app/model";
import { useStore } from "../app/store";
import { assetURL, native } from "../native/host";
import type { ModelCapability } from "../native/types";
import { Chooser, type ChoiceSection } from "../ui/Chooser";
import { Button, Glyph, Icon, ProblemMark, ProviderMark, SendButton, Spinner } from "../ui/common";
import { RoleTile } from "../ui/RoleTile";
import { sendsOnReturn } from "../ui/sendsOnReturn";

// Only the message: who works on the task and where lives in the panel.
export function Composer({ model }: { model: AppModel }) {
  const queued = useStore(model.store, (s) => s.queued);
  return (
    <div class="composer">
      {queued.length > 0 ? <QueueTray model={model} queued={queued} /> : null}
      <MessageField model={model} />
    </div>
  );
}

function MessageField({ model }: { model: AppModel }) {
  const s = useStore(model.store, (state) => state);
  const chat = model.isChat(s.selected, s);
  const field = useRef<HTMLTextAreaElement>(null);
  const canAct = model.canAct(s);
  const sendable = canAct && (s.draft.trim() !== "" || s.attachments.length > 0);
  const stoppable = s.control?.can_cancel === true;
  // The Lead's suggested next message takes the placeholder's place; Tab fills it in.
  const suggestion = s.draft === "" && s.control?.next_instruction ? s.control.next_instruction : null;
  const latest = useRef({ sendable, stoppable, canAct });
  latest.current = { sendable, stoppable, canAct };

  // Return sends, Shift- or Option-Return adds a line, with a Hangul syllable
  // still being composed committed first.
  useEffect(() => {
    const element = field.current;
    if (!element) return;
    return sendsOnReturn(element, {
      send: () => {
        model.setDraft(element.value);
        const state = model.store.state;
        if (model.canAct() && (state.draft.trim() !== "" || state.attachments.length > 0)) model.sendMessage();
      },
    });
  }, []);
  // The model's draft wins when it changes from outside: a task switch, a sent
  // message or a filled suggestion. Never while the input method composes.
  useLayoutEffect(() => {
    const element = field.current;
    if (element && element.value !== s.draft && !composing(element)) element.value = s.draft;
    autosize(element);
  }, [s.draft, s.selected]);
  // Opening a task puts the cursor in the message box, not on a sidebar button.
  useEffect(() => {
    requestAnimationFrame(() => field.current?.focus());
  }, [s.selected]);
  // ⌘. stops what can be stopped.
  useEffect(() => {
    const key = (event: KeyboardEvent) => {
      if (event.metaKey && event.key === "." && latest.current.stoppable && !latest.current.sendable && latest.current.canAct) {
        event.preventDefault();
        model.action({ kind: "cancel" });
      }
    };
    window.addEventListener("keydown", key);
    return () => window.removeEventListener("keydown", key);
  }, []);

  const keydown = (event: KeyboardEvent) => {
    const element = event.currentTarget as HTMLTextAreaElement;
    // ⌘Return sends from anywhere in the text.
    if (event.key === "Enter" && event.metaKey && !event.isComposing) {
      event.preventDefault();
      model.setDraft(element.value);
      if (sendable) model.sendMessage();
      return;
    }
    // Plain Tab copies the suggestion into an empty draft; it never sends.
    if (event.key === "Tab" && suggestion && canAct && !event.shiftKey && !event.altKey && !event.metaKey
      && !event.ctrlKey && !event.isComposing && element.value === "") {
      event.preventDefault();
      model.setDraft(suggestion);
    }
  };
  const editor = (
    <div class="editor">
      {suggestion ? (
        <div class="editor-hint suggestion">
          <span class="suggestion-text">{suggestion}</span>
          <span class="tab-key">Tab</span>
        </div>
      ) : s.draft === "" ? (
        // A chat names its model on the chip below, so the box says only Message.
        <div class="editor-hint">{chat ? "Message" : "Message Lead"}</div>
      ) : null}
      <textarea
        ref={field}
        rows={1}
        aria-label="Message"
        aria-description={suggestion ? `Suggested: ${suggestion}. Press Tab to fill it in.` : undefined}
        onInput={(event) => {
          autosize(event.currentTarget);
          model.setDraft(event.currentTarget.value);
        }}
        onKeyDown={keydown}
        onPaste={(event) => pasteAttachments(event, model, false)}
      />
    </div>
  );
  // One button: it sends what is typed and otherwise stops what can be stopped.
  const button = stoppable && !sendable ? (
    <Button tactile="solid" class="send" disabled={!canAct} tip="Stop, ⌘." aria-label="Stop"
      onClick={() => model.action({ kind: "cancel" })}>
      <SendButton stops on />
    </Button>
  ) : (
    <Button tactile="solid" class="send" disabled={!sendable} tip="↩ to send, ⇧↩ for a new line" aria-label="Send"
      onClick={() => model.sendMessage()}>
      <SendButton on={sendable} />
    </Button>
  );
  return (
    <div class="input-card message-card" data-attach="task">
      <AttachmentChips items={s.attachments} remove={(id) => model.removeAttachment(id, false)} />
      {chat ? (
        <>
          {editor}
          <div class="message-row">
            <ChatActions model={model} />
            <span class="spacer" />
            {button}
          </div>
        </>
      ) : (
        <div class="message-row bottom">
          {editor}
          {button}
        </div>
      )}
    </div>
  );
}

function composing(element: HTMLTextAreaElement): boolean {
  return element.dataset.composing === "true";
}
// Grows with its text up to a limit, then scrolls.
export function autosize(element: HTMLTextAreaElement | null, max = 160): void {
  if (!element) return;
  element.style.height = "0";
  element.style.height = `${Math.min(max, element.scrollHeight)}px`;
  element.style.overflowY = element.scrollHeight > max ? "auto" : "hidden";
}

// Edit › Paste and ⌘V: a message box takes copied files and pictures as
// attachments; text with a picture beside it pastes as text.
export function pasteAttachments(event: ClipboardEvent, model: AppModel, newTask: boolean): void {
  const data = event.clipboardData;
  if (!data) return;
  const files = [...data.items].some((item) => item.kind === "file");
  if (!files || (data.types.includes("text/plain") && !data.types.includes("Files"))) return;
  event.preventDefault();
  void native.pasteAttachments().then((pasted) => {
    for (const path of pasted?.paths ?? []) model.attach(path, newTask);
  });
}

// Attached files waiting to go with the message.
export function AttachmentChips({ items, remove }: { items: readonly TaskAttachment[]; remove: (id: string) => void }) {
  if (items.length === 0) return null;
  return (
    <div class="attachment-chips">
      {items.map((item) => (
        <div key={item.id} class="attachment-chip">
          <AttachmentThumb path={item.path} />
          <span class="attachment-name">{item.name}</span>
          <button type="button" class="attachment-remove" aria-label={`Remove ${item.name}`} onClick={() => remove(item.id)}>
            <Icon name="xmark" size={9} weight={1.4} />
          </button>
        </div>
      ))}
    </div>
  );
}
function AttachmentThumb({ path }: { path: string }) {
  const [broken, setBroken] = useState(false);
  return (
    <span class="attachment-thumb">
      {broken ? <Icon name="doc" size={13} /> : <img src={assetURL(path)} alt="" onError={() => setBroken(true)} />}
    </span>
  );
}

// Messages sent during work, stacked on the message box in send order. The
// Lead reads them at its next turn; then they move into the thread. Until the
// core delivers one, it can be edited in place or dropped.
function QueueTray({ model, queued }: { model: AppModel; queued: readonly QueuedMessage[] }) {
  const busy = useStore(model.store, (s) => s.busy);
  const [editing, setEditing] = useState<number | null>(null);
  // A message delivered while being edited leaves the queue; so does its field.
  useEffect(() => {
    if (editing !== null && !queued.some((q) => q.id === editing && q.editable)) setEditing(null);
  }, [queued]);
  return (
    <div class="queue-tray" aria-busy={busy}>
      <div class="queue-count"><Icon name="clock" size={10} />Queued {queued.length}</div>
      {queued.map((item) => (
        <div key={item.id} class="queue-item">
          {editing === item.id ? (
            <QueueEdit item={item} close={() => setEditing(null)} save={(text) => {
              setEditing(null);
              model.editQueued(item, text);
            }} />
          ) : (
            <div class="queue-line">
              <span class="queue-text">{item.text}</span>
              {item.editable ? (
                <span class="queue-actions">
                  <Button tactile="ghost" tip="Edit" aria-label="Edit queued message" disabled={busy}
                    onClick={() => setEditing(item.id)}><Icon name="pencil" size={11} /></Button>
                  <Button tactile="ghost" tip="Remove from queue" aria-label="Remove queued message" disabled={busy}
                    onClick={() => model.deleteQueued(item)}><Icon name="xmark" size={10} weight={1.4} /></Button>
                </span>
              ) : null}
            </div>
          )}
        </div>
      ))}
    </div>
  );
}

function QueueEdit({ item, close, save }: { item: QueuedMessage; close: () => void; save: (text: string) => void }) {
  const [text, setText] = useState(item.text);
  const field = useRef<HTMLTextAreaElement>(null);
  useEffect(() => {
    const element = field.current;
    if (!element) return;
    // An edit usually adds to the text, so start at the end.
    element.focus();
    element.setSelectionRange(element.value.length, element.value.length);
    autosize(element, 120);
    return sendsOnReturn(element, { send: () => { if (element.value.trim()) save(element.value); } });
  }, []);
  return (
    <div class="queue-edit">
      <textarea ref={field} rows={1} aria-label="Queued message" value={text}
        onInput={(event) => { setText(event.currentTarget.value); autosize(event.currentTarget, 120); }}
        onKeyDown={(event) => { if (event.key === "Escape") close(); }} />
      <Button tactile="ghost" class="queue-cancel" onClick={close}>Cancel</Button>
      <Button tactile="ghost" class="queue-save" disabled={text.trim() === ""} onClick={() => save(text)}>Save</Button>
    </div>
  );
}

// Models grouped by provider and account, in the order every model list uses.
export function modelSections(
  capabilities: readonly ModelCapability[], checked: ModelCapability["model"] | null | undefined,
  choose: (capability: ModelCapability) => void,
): ChoiceSection[] {
  const keys: [string, string][] = [];
  for (const c of capabilities) {
    if (!keys.some(([p, a]) => p === c.model.provider && a === c.model.account)) keys.push([c.model.provider, c.model.account]);
  }
  keys.sort((x, y) => providers.order(x[0]) - providers.order(y[0]) || x[1].localeCompare(y[1]));
  return keys.map(([provider, account]) => {
    const items = capabilities.filter((c) => c.model.provider === provider && c.model.account === account);
    const several = keys.filter(([p]) => p === provider).length > 1;
    const name = providers.name(provider);
    return {
      title: several ? `${name} · ${items[0]?.account_label ?? "Default"}` : name,
      choices: items.map((capability) => ({
        id: `${provider}/${account}/${capability.model.model}`,
        title: modelTitle(capability.model.model),
        provider,
        selected: sameModel(checked, capability.model),
        pick: () => choose(capability),
      })),
    };
  });
}

// Product decision: a chat's model and Make a task sit in its message box, as
// the New task card holds its team and folder, so the header keeps only the
// title and nothing reaches under the island when the window narrows.
function ChatActions({ model }: { model: AppModel }) {
  const s = useStore(model.store, (state) => state);
  useEffect(() => {
    model.loadCrews();
  }, [s.selected]);
  const capabilities = (s.crews?.models ?? []).filter((c) => c.model.provider !== "antigravity");
  const chosen = s.chatSettings?.model;
  const folders = (): ChoiceSection[] => [
    {
      choices: (s.home?.projects ?? []).map((path) => ({
        id: path, title: model.projectName(path), pick: () => model.promoteChat(path),
      })),
    },
    {
      choices: [{
        id: "pick", title: "Choose folder…",
        pick: () => void model.askForFolder().then((path) => { if (path) model.promoteChat(path); }),
      }],
    },
  ];
  return (
    <div class="chat-actions">
      <Chooser width={260} filterPrompt="Filter models" disabled={s.control?.running === true}
        label={`Model, ${chosen ? modelTitle(chosen.model) : ""}`}
        sections={() => modelSections(capabilities, chosen, (c) => model.setChatModel(c.model))}>
        <span class="chip">
          {chosen ? <><ProviderMark provider={chosen.provider} size={6} /><span class="chip-title">{modelTitle(chosen.model)}</span></> : null}
          <Icon name="chevronDown" size={8} weight={1.2} />
        </span>
      </Chooser>
      <Chooser width={260} sections={folders} tactile="plain">
        <span class="make-task">Make a task<Icon name="chevronDown" size={8} weight={1.2} /></span>
      </Chooser>
    </div>
  );
}

// How long the task worked and how many tokens it used. Per task only; the
// sidebar holds the plan's windows.
export function UsageStrip({ model }: { model: AppModel }) {
  const totals = useStore(model.store, (s) => s.report?.totals ?? null);
  const [, tick] = useState(0);
  useEffect(() => {
    if (!totals?.running) return;
    const timer = setInterval(() => tick((n) => n + 1), 1000);
    return () => clearInterval(timer);
  }, [totals?.running]);
  return (
    <div class="usage-strip">
      {totals ? (
        <span class="usage-strip-time">
          <Glyph kind="clock" size={12} />
          {clock(totals.running ? totals.active_ms + Date.now() - totals.measured_ms : totals.active_ms)}
        </span>
      ) : null}
      <span class="spacer" />
      {totals?.total_tokens ? <span>{tokenCount(totals.total_tokens)}{totals.tokens_incomplete ? "+" : ""} tokens</span> : null}
    </div>
  );
}

export function ErrorLine({ model }: { model: AppModel }) {
  const error = useStore(model.store, (s) => s.error);
  const settings = useStore(model.store, (s) => s.errorOpensSettings);
  if (!error) return null;
  return (
    <div class="error-banner">
      <span class="selectable">{error}</span>
      {/* Privacy & Security › Files & Folders, where macOS grants folder access. */}
      {settings ? <Button tactile="ghost" class="error-settings" onClick={() => void native.openPrivacySettings()}>Open Settings</Button> : null}
      <button type="button" class="error-close" aria-label="Dismiss" onClick={() => model.dismissError()}>
        <Icon name="xmark" size={10} weight={1.3} />
      </button>
    </div>
  );
}

// When the Lead stops: its tile, what happened and the one thing to do.
export function LeadStopRow({ model }: { model: AppModel }) {
  const s = useStore(model.store, (state) => state);
  const task = model.taskRows(s).find((row) => row.id === s.selected);
  useEffect(() => {
    if (s.selected !== null && (task?.prepared === false || task?.status?.kind === "stopped")) model.loadWorkspaceRetry(s.selected);
  }, [s.selected, task?.status?.kind, s.creation?.state]);
  const control = s.control;
  const limit = control?.limit_question;
  const waitingUntil = control?.waiting_until ?? (limit?.waiting ? limit.resets_ms : null);
  const provider = limit?.model.provider ?? model.chatModel()?.provider ?? null;
  const providerName = provider ? providers.name(provider) : "Lead";
  const resume = (title: string) => (
    <Button tactile="ghost" class="stop-action" disabled={!model.canAct(s)}
      onClick={() => model.action({ kind: control?.can_resume ? "resume" : "run" })}>{title}</Button>
  );
  if (s.creation && creationActive(s.creation) && s.retryingTask === s.selected) {
    return (
      <StopRow line={<><Spinner size={10.5} color="var(--quiet)" /><span>Creating a worktree</span></>}
        action={<Button tactile="ghost" class="stop-action" onClick={() => model.cancelCreation()}>Stop</Button>} />
    );
  }
  if (s.workspaceRetry && s.workspaceRetry.task === s.selected) {
    const retry = s.workspaceRetry.info;
    return (
      <StopRow
        line={<><ProblemMark /><span class="stop-retry"><span>Couldn't create a worktree</span><RetryNote retry={retry} /></span></>}
        action={<Button tactile="ghost" class="stop-action" disabled={s.busy} onClick={() => model.retryWorkspace()}>Try again</Button>} />
    );
  }
  if (control?.retrying_connection) {
    return <StopRow line={<><Icon name="wifiSlash" size={11} /><span>Connection lost</span></>}
      action={<RetryClock at={control.connection_retry_at_ms ?? null} />} />;
  }
  if (waitingUntil != null) {
    return (
      <StopRow
        line={<>{provider ? <ProviderMark provider={provider} size={6} /> : null}<span>{providerName} limit</span></>}
        action={<span class="stop-countdown"><Glyph kind="clock" size={12} /><Countdown until={waitingUntil} /></span>} />
    );
  }
  if (control?.running || model.waitsForUser(s)) return null;
  if (control?.lead_stop_reason === "signed_out") {
    return (
      <StopRow line={<><ProblemMark />{provider ? <ProviderMark provider={provider} size={6} /> : null}<span>{providerName} signed out</span></>}
        action={<Button tactile="ghost" class="stop-action"
          onClick={() => { if (provider) model.beginConnection(providers.info(provider)?.provider ?? provider); }}>Reconnect</Button>} />
    );
  }
  if (control?.lead_stop_reason === "disconnected") {
    return <StopRow line={<><Icon name="wifiSlash" size={11} /><span>Connection lost</span></>} action={resume("Try again")} />;
  }
  if (task?.status?.kind === "stopped" && task.status.reason === "error") {
    return <StopRow line={<><ProblemMark /><span class="stop-detail">{task.status.detail ?? "Lead stopped on an error"}</span></>}
      action={resume("Try again")} />;
  }
  if (control?.can_resume || control?.can_run) {
    return <StopRow line={<><Icon name="pause" size={9} /><span>Stopped</span></>} action={resume("Resume")} />;
  }
  return null;
}
function StopRow({ line, action }: { line: preact.ComponentChildren; action: preact.ComponentChildren }) {
  return (
    <div class="stop-row">
      <RoleTile symbol="compass" size={28} />
      <span class="stop-line">{line}</span>
      <span class="spacer" />
      {action}
    </div>
  );
}
function RetryClock({ at }: { at: number | null }) {
  const [now, setNow] = useState(Date.now());
  useEffect(() => {
    const timer = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(timer);
  }, []);
  return <span class="stop-countdown">{at && at > now ? `Trying again in ${clock(at - now)}` : "Trying again"}</span>;
}
function Countdown({ until }: { until: number }) {
  const [, tick] = useState(0);
  useEffect(() => {
    const timer = setInterval(() => tick((n) => n + 1), 30_000);
    return () => clearInterval(timer);
  }, []);
  return <span>{countdown(until)}</span>;
}
// What a checkout retry keeps and where it starts, shown before the user agrees.
export function RetryNote({ retry }: { retry: { preserved_path?: string | null; checkout_commit: string } }) {
  return (
    <span class="retry-note selectable">
      {(retry.preserved_path ? `Keeps ${retry.preserved_path}. ` : "") + `Starts from ${retry.checkout_commit.slice(0, 7)}.`}
    </span>
  );
}

// Servers a role started keep running after it finishes, so they stay on the strip with a Stop.
// Product decision: read every five seconds while a task runs or a server is up.
export function ServerStrip({ model }: { model: AppModel }) {
  const servers = useStore(model.store, (s) => s.servers);
  const selected = useStore(model.store, (s) => s.selected);
  useEffect(() => {
    model.clearServers();
    const read = () => {
      if (model.store.state.control?.running === true || model.store.state.servers.length > 0) model.loadServers();
    };
    read();
    const timer = setInterval(read, 5000);
    return () => clearInterval(timer);
  }, [selected]);
  if (servers.length === 0) return null;
  return (
    <div class="server-strip">
      {servers.map((server, index) => (
        <div key={index} class="server-row">
          <RoleTile symbol={server.role?.symbol ?? "code"} size={22} />
          <span class="server-name">{server.role?.name ?? "Server"}</span>
          <span class="server-endpoints selectable">{server.endpoints.map((e) => `${e.address}:${e.port}`).join(", ")}</span>
          <span class="spacer" />
          <Button tactile="ghost" class="server-stop" onClick={() => model.stopServer(server)}>Stop</Button>
        </div>
      ))}
    </div>
  );
}
