// Settings: a list of five sections beside the one shown. General holds the
// app's appearance, the menu bar item and opening at login; Subscriptions the
// connected CLIs and their accounts; Notifications whether macOS lets Bremen
// post; Archive the tasks taken out of the sidebar; Advanced the folders a
// support question needs.
import type { ComponentChildren } from "preact";
import { useEffect, useLayoutEffect, useRef, useState } from "preact/hooks";
import { byteSize, capitalized, countdown, counted, day, stamp, usageAge, usageStale, usageWindowLabel } from "../app/format";
import {
  type AppModel, type AppState, checkForAccount, connectionCheck, connectionProblem, connectionRunning, workingAccount, signInFor,
} from "../app/model";
import { useStore, useStoreKeys } from "../app/store";
import { archiveNote, cliCopyLine, cliCopySettled, cliLoginLine, connectionProblemTitle, rowTitle } from "../app/text";
import { native } from "../native/host";
import type { CLIConnectionProgress, ClientConfiguration, NotificationPreferences, ProviderConnectionInfo, TaskRow, TrashReply } from "../native/types";
import { Button, CopyButton, Icon, IconAction, Spinner, UsageRefreshButton, providerLetter, useNow } from "../ui/common";
import { ErrorLine, openPrivacySettings } from "../ui/messageBox";
import { confirm } from "../ui/Modal";
import { reviewDefault } from "./DefaultAccount";
import { ConnectionProblemLine, ConnectionRunning, SignInLine } from "../ui/ConnectionProblemLine";
import { MarkLine } from "../ui/MarkLine";
import { showMenu } from "../ui/menu";
import { composingKey } from "../ui/sendsOnReturn";
import { Segments } from "../ui/Segments";
import { tipped } from "../ui/tips";
import { SETTINGS_SECTIONS, SETTINGS_SECTION_INFO } from "../app/settingsSections";
import { Domino } from "./Sidebar";

const PERMANENT_DELETION = "Bremen deletes task history, linked Codex conversations and clean worktrees. It may also remove unfinished checkouts and their unused branches. Bremen keeps your project folders, Claude Code transcripts and worktrees with changes or files it can't verify. You can't undo this.";

export function SettingsScreen({ model }: { model: AppModel }) {
  const section = useStore(model.store, (s) => s.settingsSection);
  let page;
  switch (section) {
    case "general": page = <General />; break;
    case "subscriptions": page = <Subscriptions model={model} />; break;
    case "notifications": page = <Notifications model={model} />; break;
    case "archive": page = <ArchiveSection model={model} />; break;
    case "advanced": page = <Advanced model={model} />; break;
  }
  return (
    <div class="sheet-screen">
      <header class="screen-bar"><span class="task-title">Settings</span></header>
      <div class="settings-body">
        {/* Product decision: a 200pt list of the sections, as Teams lists its teams. */}
        <nav class="settings-nav" aria-label="Settings">
          {SETTINGS_SECTIONS.map((id) => (
            <Button key={id} class={`settings-nav-row${id === section ? " on" : ""}`} aria-current={id === section ? "page" : undefined}
              onClick={() => model.openSettings(id)}>
              <Icon name={SETTINGS_SECTION_INFO[id].icon} size={13} />
              <span>{SETTINGS_SECTION_INFO[id].title}</span>
            </Button>
          ))}
        </nav>
        <div class="page-scroll">
          <div class={`settings-page${section === "subscriptions" ? " wide" : ""}`} key={section}>
            <h1 class="settings-title">{SETTINGS_SECTION_INFO[section].title}</h1>
            {page}
            <div class="settings-error"><ErrorLine model={model} /></div>
          </div>
        </div>
      </div>
    </div>
  );
}

// One line of a settings box: a name with one quiet line under it, and the
// control at the end.
function Row({ title, note, children }: { title: ComponentChildren; note?: ComponentChildren; children?: ComponentChildren }) {
  return (
    <div class="settings-line">
      <div class="settings-line-text">
        <div class="settings-line-title">{title}</div>
        {note ? <div class="settings-line-note">{note}</div> : null}
      </div>
      {children}
    </div>
  );
}

function Switch({ label, on, disabled, change }: { label: string; on: boolean; disabled?: boolean; change: (on: boolean) => void }) {
  return (
    <input type="checkbox" class="settings-toggle" {...{ switch: true }} aria-label={label} checked={on} disabled={disabled}
      onChange={(event) => change(event.currentTarget.checked)} />
  );
}

// ---- General -----------------------------------------------------------------

// Ignore a late reply if the window has already requested a newer value.
function useMacSetting<T>(read: () => Promise<T>, active = true) {
  const [value, setValue] = useState<T>();
  const [error, setError] = useState<string>();
  const [busy, setBusy] = useState(false);
  const latest = useRef(0);
  async function load(write?: () => Promise<T>) {
    const request = ++latest.current;
    setBusy(true);
    setError(undefined);
    try {
      const result = await (write ?? read)();
      if (request === latest.current) setValue(result);
    } catch (failure) {
      if (request !== latest.current) return;
      setError(String(failure));
      setValue(undefined);
      // A refused login item change can leave a different value in macOS.
      if (write) {
        const kept = await read().catch(() => undefined);
        if (request === latest.current) setValue(kept);
      }
    } finally {
      if (request === latest.current) setBusy(false);
    }
  }
  useEffect(() => {
    if (active) void load();
    return () => { latest.current++; };
  }, [active, read]);
  return { value, error, busy, load };
}

function MacSetting<T extends string | boolean>({ title, note, read, write, children }: {
  title: string; note?: string; read: () => Promise<T>; write: (next: T) => Promise<T | void>;
  children: (value: T, change: (next: T) => void, busy: boolean) => ComponentChildren;
}) {
  const { value, error, busy, load } = useMacSetting(read);
  return (
    <Row title={title} note={error ?? note}>
      {value !== undefined ? children(value, next => void load(async () => (await write(next)) ?? next), busy)
        : error && !busy ? <Button class="settings-button" onClick={() => void load()}>Try again</Button>
        : <Spinner />}
    </Row>
  );
}

function General() {
  return (
    <div class="settings-box">
      <MacSetting title="Appearance" read={native.appearance} write={native.setAppearance}>
        {(value, choose, busy) => <Segments value={value} width={102} choose={choose} disabled={busy}
          options={[["light", <Icon name="sun" size={12} />, "Light"], ["dark", <Icon name="moon" size={12} />, "Dark"],
            ["system", <Icon name="display" size={12} />, "System"]]} />}
      </MacSetting>
      <MacSetting title="Show in menu bar" note="Waiting and running tasks" read={native.menuBarShown} write={native.setMenuBarShown}>
        {(on, change, busy) => <Switch label="Show in menu bar" on={on} change={change} disabled={busy} />}
      </MacSetting>
      <MacSetting title="Open at login" read={native.openAtLogin} write={native.setOpenAtLogin}>
        {(on, change, busy) => <Switch label="Open at login" on={on} change={change} disabled={busy} />}
      </MacSetting>
    </div>
  );
}

// ---- Subscriptions -------------------------------------------------------------

// Product decision: a box per subscription, its accounts one line each with
// the plan under the name and the shortest window's domino, figure and reset
// at the end. A CLI not connected yet is one line under Add a subscription.
// The first run (E84, E86) gives each CLI not connected yet its own box,
// and once one works, a box that names it with Choose a folder.
function Subscriptions({ model }: { model: AppModel }) {
  const visible = useStore(model.store, s => s.visible);
  useNow(30_000, visible);
  const home = useStore(model.store, (s) => s.home);
  const firstRun = useStore(model.store, (s) => s.firstRun === "subscriptions");
  const connections = home?.connections ?? [];
  const connected = connections.filter((c) => home?.clients.some((client) => client.provider === c.provider));
  const open = connections.filter((c) => !connected.includes(c));
  const providers = new Set(firstRun ? home?.clients.filter(workingAccount).map((c) => c.provider) : []);
  const ready = [...providers].map((p) => connections.find((c) => c.provider === p)?.display_name ?? p);
  return (
    <>
      {firstRun && !ready.length ? <p class="settings-lead">Connect one to start. Bremen downloads only the tool you choose and leaves your installation unchanged. If you’re signed in through the command line, Bremen uses that account. Otherwise, your browser opens for sign-in.</p> : null}
      {connected.map((info) => <ProviderBox key={info.provider} model={model} info={info} />)}
      {firstRun ? null : <AutomaticUpdates model={model} />}
      {open.length > 0 && firstRun ? (
        open.map((info) => <div key={info.provider} class="settings-box"><AddLine model={model} info={info} firstRun /></div>)
      ) : open.length > 0 ? (
        <>
          <h2 class="settings-heading">Add a subscription</h2>
          <div class="settings-box">
            {open.map((info) => <AddLine key={info.provider} model={model} info={info} />)}
          </div>
        </>
      ) : null}
      {ready.length ? <ReadyBox model={model} ready={ready} waiting={open.map((c) => c.display_name)} /> : null}
    </>
  );
}

// E86: the first subscription works. Choose a folder (or ⏎) goes on to the
// folder step; the CLIs not connected can be added here later.
function ReadyBox({ model, ready, waiting }: { model: AppModel; ready: string[]; waiting: string[] }) {
  useEffect(() => {
    const enter = (event: KeyboardEvent) => {
      if (event.key !== "Enter" || composingKey(event) || event.defaultPrevented || event.metaKey || event.altKey || event.ctrlKey || event.shiftKey) return;
      const target = event.target;
      if (target instanceof HTMLElement && target.closest("input, textarea, button, [contenteditable]")) return;
      event.preventDefault();
      model.chooseFirstFolder();
    };
    window.addEventListener("keydown", enter);
    return () => window.removeEventListener("keydown", enter);
  }, []);
  return (
    <div class="settings-box">
      <div class="settings-line first-ready">
        <div class="settings-line-text">
          <div class="settings-line-title">{new Intl.ListFormat("en").format(ready)} {ready.length > 1 ? "are" : "is"} ready</div>
          {waiting.length > 0 ? <div class="settings-line-note">{new Intl.ListFormat("en").format(waiting)} can be added here any time.</div> : null}
        </div>
        <Button tactile="solid" class="card-button primary first-ready-go" tip="Choose a folder, ↩" onClick={() => model.chooseFirstFolder()}>
          <span>Choose a folder</span><Icon name="return" size={10} />
        </Button>
      </div>
    </div>
  );
}

function PlatformMark({ provider }: { provider: string }) {
  return <span class="usage-tile settings-mark">{providerLetter(provider)}</span>;
}

function ProviderBox({ model, info }: { model: AppModel; info: ProviderConnectionInfo }) {
  const s = useStoreKeys(model.store, ["home", "busy"]);
  const clients = s.home?.clients.filter((c) => c.provider === info.provider) ?? [];
  const check = connectionCheck(s.home, info.provider);
  const running = connectionRunning(check) ? check : null;
  const inherit = s.home?.task_execution.inherit_cli_extensions ?? false;
  // Only Claude inherits CLI extensions; its switch is the box's last line.
  const extensions = info.provider === "claude" && clients.some((c) => c.account != null);
  // E10: Add account signs a new account in beside these; its sign-in waits
  // on the box's head, as no account line is its own yet.
  const adding = signInFor(s.home, info.provider, null)?.adding ? s.home?.sign_in ?? null : null;
  return (
    <div class="settings-box">
      <div class="settings-line settings-box-head">
        <PlatformMark provider={info.provider} />
        <CliCopyHead model={model} info={info}>
          {adding?.running ? <SignInLine model={model} progress={adding} disabled={s.busy} />
            : info.multiple_accounts ? (
              <Button tactile="ghost" class="settings-text-button" disabled={s.busy || !info.cli?.version}
                onClick={() => model.addAccount(info.provider)}><Icon name="plus" size={11} /> Add account</Button>
            ) : null}
        </CliCopyHead>
      </div>
      {adding && !adding.running ? (
        <div class="account-failure"><SignInLine model={model} progress={adding} disabled={s.busy} /></div>
      ) : null}
      {clients.map((client) => (
        <AccountLine key={client.account ?? client.profile ?? "default"} model={model} info={info} client={client}
          many={clients.length > 1} running={checkForAccount(running, client)} />
      ))}
      {extensions ? (
        <Row title="Use my Claude Code plugins, skills and MCP" note="Only for new one-role chats without Git. Hooks stay off.">
          <Switch label="Use my Claude Code plugins, skills and MCP" on={inherit} disabled={s.busy || s.home === null}
            change={(on) => model.setTaskExtensions(on)} />
        </Row>
      ) : null}
    </div>
  );
}

// The subscription name and any action the user can take: a download's
// progress and Cancel, a failed one's Try again, a ready one's Update when
// automatic updates are off. `children` follow the copy's own button.
// `note` replaces the copy's line once the copy is installed and idle.
function CliCopyHead({ model, info, note, children }: { model: AppModel; info: ProviderConnectionInfo; note?: string; children?: ComponentChildren }) {
  const s = useStoreKeys(model.store, ["home", "busy"]);
  const copy = info.cli;
  const automatic = s.home?.cli_auto_update ?? true;
  const line = note ?? cliCopyLine(copy, automatic);
  const installing = copy?.installing;
  return (
    <>
      <span class="settings-line-text">
        <span class="settings-line-title">{info.display_name}</span>
        {line ? <span class="settings-line-note">{line}</span> : null}
        {installing ? (
          <progress class="settings-progress" max={installing.total ?? 1} value={installing.total ? installing.received : undefined}
            aria-label={`Preparing ${info.display_name}`} />
        ) : null}
      </span>
      <span class="spacer" />
      {installing ? <Button class="settings-text-button" disabled={s.busy} onClick={() => model.cancelCliDownload(info.provider)}>Cancel</Button>
        : copy?.failure ? <Button class="settings-button" disabled={s.busy} onClick={() => copy.version ? model.retryCliDownload(info.provider) : model.connect(info.provider)}>Try again</Button>
        : copy?.ready && !automatic && !copy.requested ? <Button class="settings-button" disabled={s.busy} onClick={() => model.updateCli(info.provider)}>Update</Button>
        : null}
      {children}
    </>
  );
}

// One switch for every CLI copy (E05).
function AutomaticUpdates({ model }: { model: AppModel }) {
  const s = useStoreKeys(model.store, ["home", "busy"]);
  return (
    <div class="settings-box">
      <Row title="Update automatically"
        note="Bremen checks updates and applies them between tasks. Your own installations stay unchanged.">
        <Switch label="Update automatically" on={s.home?.cli_auto_update ?? true} disabled={s.busy || s.home === null}
          change={(on) => model.setCliAutoUpdate(on)} />
      </Row>
    </div>
  );
}

function AddLine({ model, info, firstRun = false }: { model: AppModel; info: ProviderConnectionInfo; firstRun?: boolean }) {
  const s = useStoreKeys(model.store, ["home", "busy", "connectionAsked"]);
  const check = connectionCheck(s.home, info.provider);
  // Connect starts browser sign-in for a new subscription. Cancelling it
  // leaves the original signed-out check, not an expired account.
  const checked = connectionProblem(s, info.provider, null);
  const problem = checked?.failure?.kind === "signed_out" ? null : checked;
  const signIn = signInFor(s.home, info.provider, null);
  const check_ = () => model.connect(info.provider);
  // E84: on the first run, a CLI already signed in on this Mac is the obvious Connect.
  const signedIn = firstRun && info.cli_login?.signed_in === true;
  // E86: on the first run, a sign-in that ended without signing in says so
  // on the line, and Try again is its only button until it is tried again.
  const checking = connectionRunning(check);
  const preparing = info.cli && !info.cli.version && (info.cli.installing || info.cli.failure);
  const unfinished = firstRun && !preparing && !checking && signIn && !signIn.running ? signIn : null;
  return (
    <>
      <div class="settings-line">
        <PlatformMark provider={info.provider} />
        <CliCopyHead model={model} info={info} note={unfinished ? "Sign-in didn't finish"
          : firstRun && info.cli_login && cliCopySettled(info.cli) ? cliLoginLine(info.cli_login) : undefined}>
          {preparing ? null : signIn?.running ? <SignInLine model={model} progress={signIn} disabled={s.busy} />
            : unfinished ? <Button tactile="row" class="settings-button" disabled={s.busy} tip={unfinished.error || undefined}
              onClick={() => model.signIn(info.provider, unfinished.account ?? undefined)}>Try again</Button>
            : checking ? <ConnectionRunning model={model} check={check!} />
            // E85: while the copy installs, its Cancel is the line's only button.
            : info.cli?.installing ? null
            : <Button tactile={signedIn ? "solid" : "row"} class={`settings-button${signedIn ? " primary" : ""}`}
              aria-label={`Connect ${info.display_name}`} disabled={s.busy} onClick={check_}>Connect</Button>}
        </CliCopyHead>
      </div>
      {preparing || checking ? null : signIn && !signIn.running && !unfinished ? (
        <div class="account-failure"><SignInLine model={model} progress={signIn} disabled={s.busy} /></div>
      ) : problem && !signIn ? (
        <div class="account-failure">
          <ConnectionProblemLine problem={problem} title={connectionProblemTitle(problem.failure, info.cli_name)} check={check_}
            signIn={() => model.signIn(info.provider)} disabled={s.busy} />
        </div>
      ) : null}
    </>
  );
}

// An account: its name and plan, its shortest window's reading, and ⋯ for
// checking it again or disconnecting it. A problem puts a Mark Line under it
// named by the kind, with the fix as a command to copy when the CLI has one.
function AccountLine({ model, info, client, many, running }: {
  model: AppModel; info: ProviderConnectionInfo; client: ClientConfiguration; many: boolean; running: CLIConnectionProgress | null;
}) {
  const s = useStoreKeys(model.store, ["home", "busy", "connectionAsked", "statusChangeAt", "usageAsked"]);
  const name = info.cli_name;
  const usage = client.account != null
    ? model.activeUsage(s).find((u) => u.provider === info.usage_provider && u.account === client.account) : undefined;
  const window = usage ? model.sharedWindows(usage)[0] : undefined;
  const tip = window ? [usageAge(window.observed_ms),
    ...(window.resets_ms != null ? [`Resets in ${countdown(window.resets_ms)}`] : [])].join("\n") : null;
  const failure = usage && model.usageReadHelp(usage);
  const problem = connectionProblem(s, info.provider, client);
  const signIn = signInFor(s.home, info.provider, client);
  const check = () => model.beginConnection(info.provider, client.account ?? undefined);
  // The core first lists the roles that would lose their model; removal echoes
  // that list. The CLI itself stays signed in.
  const disconnect = () => model.removeAccount(client, null, (uses) => {
    const roles = uses.map((use) => use.name);
    confirm(`Disconnect ${info.display_name}?`, roles.length === 0
      ? `Bremen forgets this account. You stay signed in to ${name}.`
      : `Roles that use it lose their model: ${roles.join(", ")}. You stay signed in to ${name}.`,
    "Disconnect", () => model.removeAccount(client, uses));
  });
  const title = (many ? client.label : null) ?? client.account_email ?? client.label ?? name;
  // E10: saved roles not fixed to an account run on the default.
  const isDefault = client.account != null && s.home?.default_accounts?.[info.usage_provider] === client.account;
  return (
    <>
      <div class="settings-line account-line">
        <div class="settings-line-text">
          <div class="settings-line-title">{title}</div>
          {usage?.plan ? <div class="settings-line-note">{capitalized(usage.plan)}</div> : null}
        </div>
        {signIn?.running ? <SignInLine model={model} progress={signIn} disabled={s.busy} />
          : running ? <ConnectionRunning model={model} check={running} /> : (
          <>
            {usage && window ? (
              <span class="account-usage" style={{ opacity: usageStale(window.observed_ms) ? 0.45 : 1 }} {...tipped(tip)}>
                <Domino windows={[window]} tone={model.usageTone(usage, [window])} />
                <span class="account-percent">{Math.round(window.used_percent)}%</span>
                {window.resets_ms != null ? (
                  <span class="account-reset"><Icon name="refresh" size={10} />{usageWindowLabel(window)} · {stamp(window.resets_ms)}</span>
                ) : null}
              </span>
            ) : null}
            {usage && !problem && (failure || !window) ? <UsageRefreshButton model={model} usages={[usage]} /> : null}
            {isDefault ? <span class="account-default">Default</span>
              : client.account != null ? (
                <Button class="settings-button" disabled={s.busy}
                  onClick={() => model.setDefaultAccount(info.usage_provider, client.account!, reviewDefault)}>Make default</Button>
              ) : null}
            <Button tactile="ghost" class="icon-action" tip="More" aria-label={`${title} actions`} disabled={s.busy}
              onClick={(event) => showMenu(event, [{ title: "Check again", run: check }, "separator", { title: "Disconnect…", run: disconnect }])}>
              <Icon name="ellipsis" size={12} />
            </Button>
          </>
        )}
      </div>
      {signIn && !signIn.running ? (
        <div class="account-failure"><SignInLine model={model} progress={signIn} disabled={s.busy} /></div>
      ) : problem && !signIn ? (
        <div class="account-failure">
          <ConnectionProblemLine problem={problem} title={connectionProblemTitle(problem.failure, name)} check={check}
            signIn={() => model.signIn(info.provider, client.account ?? undefined)} disabled={s.busy} />
        </div>
      ) : failure && !signIn && !running ? (
        <div class="account-failure error-line"><span class="error-text selectable">{failure}</span></div>
      ) : null}
    </>
  );
}

// ---- Notifications -------------------------------------------------------------

// Product decision: one switch per kind of alert. On restores the kind's
// default delivery (a sound for your turn and a finished task, silent for a
// failure), off stops that kind; Bremen keeps no other choice.
const ALERTS: readonly { kind: keyof NotificationPreferences; on: NotificationPreferences[keyof NotificationPreferences]; title: string; note?: string }[] = [
  { kind: "response_needed", on: "sound", title: "It's my turn", note: "Approvals, questions, team proposals, limits" },
  { kind: "completed", on: "sound", title: "A task finishes" },
  { kind: "failed", on: "silent", title: "Something fails" },
];

// macOS decides whether Bremen may post; the line says which and how to change
// it, and reads again when the window comes back, as from System Settings.
function Notifications({ model }: { model: AppModel }) {
  const active = useStore(model.store, (s) => s.active);
  const s = useStoreKeys(model.store, ["home", "busy"]);
  const preferences = s.home?.notifications ?? null;
  const { value: permission, busy, error, load } = useMacSetting(native.notificationPermission, active);
  let line = null;
  if (error) {
    line = <Row title="macOS notifications" note={error}>
      <Button class="settings-button" onClick={() => void load()}>Try again</Button>
    </Row>;
  } else if (permission === "allowed") {
    line = (
      <div class="settings-notice">
        <Icon name="bell" size={13} />
        <span class="settings-line-title">macOS notifications allowed</span>
      </div>
    );
  } else if (permission === "denied") {
    line = (
      <div class="settings-notice off">
        <Icon name="bell" size={13} />
        <span class="settings-notice-text">
          <b>macOS notifications are off for Bremen.</b> Until then, only the sidebar and Dock badge show your turn.
        </span>
        <Button class="settings-button" onClick={() => openPrivacySettings(model, "notifications")}>Open System Settings</Button>
      </div>
    );
  } else if (permission === "not_asked") {
    line = (
      <div class="settings-notice">
        <Icon name="bell" size={13} />
        <span class="settings-notice-text">macOS will ask when a task first needs you</span>
        <Button class="settings-button" disabled={busy} onClick={() => void load(() => native.notificationPermission(true))}>Ask now</Button>
      </div>
    );
  }
  return (
    <>
      {line}
      <h2 class="settings-heading">Notify me when</h2>
      <div class="settings-box">
        {ALERTS.map((alert) => (
          <Row key={alert.kind} title={alert.title} note={alert.note}>
            <Switch label={alert.title} on={preferences !== null && preferences[alert.kind] !== "off"}
              disabled={s.busy || preferences === null}
              change={(on) => preferences && model.setNotifications({ ...preferences, [alert.kind]: on ? alert.on : "off" })} />
          </Row>
        ))}
      </div>
    </>
  );
}

// ---- Archive -------------------------------------------------------------------

// Load both counts, but search only the selected list. Older Trash pages
// never advance the browsing cursor during search.
function ArchiveSection({ model }: { model: AppModel }) {
  const [list, setList] = useState<"archive" | "trash">("archive");
  const [query, setQuery] = useState("");
  const archived = useStore(model.store, (s) => s.archive?.tasks.length);
  const trash = useStore(model.store, (s) => s.trash);
  const trashed = trash?.browseCount ?? trash?.tasks.length;
  useEffect(() => {
    model.refreshArchive();
    model.refreshTrash();
    return () => model.releaseArchive();
  }, [model]);
  const needle = query.trim().toLocaleLowerCase();
  const searchLabel = list === "trash" ? "Search Trash" : "Search archived tasks";
  const search = useRef<HTMLInputElement>(null);
  const previousTop = useRef({ archive: 0, trash: 0 });
  const searching = needle !== "";
  const rememberTop = () => {
    if (!searching) previousTop.current[list] = search.current?.closest(".page-scroll")?.scrollTop ?? 0;
  };
  useLayoutEffect(() => {
    const scroll = search.current?.closest(".page-scroll");
    if (scroll) scroll.scrollTop = searching ? 0 : previousTop.current[list];
  }, [list, needle]);
  return (
    <>
      <div class="settings-lists">
        <Segments value={list} choose={next => { rememberTop(); setList(next); }}
          options={[["archive", archived == null ? "Archived" : `Archived ${archived}`], ["trash", trashed == null ? "Trash" : `Trash ${trashed}${trash?.next_before != null ? "+" : ""}`]]} />
        <span class="spacer" />
        <div class="settings-search">
          <Icon name="magnifier" size={11} />
          <input ref={search} type="search" placeholder={searchLabel} aria-label={searchLabel}
            value={query} onInput={({ currentTarget }) => {
              rememberTop();
              setQuery(currentTarget.value);
            }} />
          {query && <IconAction icon="xmark" title="Clear search" onClick={() => {
            setQuery("");
            search.current?.focus();
          }} />}
        </div>
      </div>
      {list === "archive" ? <Archive model={model} needle={needle} />
        : <Trash model={model} needle={needle} trash={trash} />}
    </>
  );
}

type DeletedTask = TrashReply["tasks"][number];
type Match<T> = { row: T; title: string; folder: string; requestOnly: boolean };

function matchingTasks<T extends TaskRow | DeletedTask>(model: AppModel, rows: readonly T[], needle: string): Match<T>[] {
  const matches: Match<T>[] = [];
  const contains = (value: string) => value.toLocaleLowerCase().includes(needle);
  for (const row of rows) {
    const request = "task" in row ? row.task.request : row.request;
    const folder = model.projectName(row.no_folder ? null : row.project);
    // Without a saved title the whole request remains searchable. Extract
    // the displayed title only for rows that will appear in the list.
    const folderMatch = !needle || contains(folder);
    if (!folderMatch && !contains(row.title ?? request)) continue;
    const title = rowTitle({ title: row.title, request });
    matches.push({ row, title, folder, requestOnly: !folderMatch && row.title == null && !contains(title) });
  }
  return matches;
}

function Archive({ model, needle }: { model: AppModel; needle: string }) {
  const { archive, archiveFailed } = useStoreKeys(model.store, ["archive", "archiveFailed"]);
  const blocked = useStore(model.store, (s) => s.busy || s.closing);
  const error = archiveFailed && <div role="alert" class="settings-storage-error">
    Couldn’t load archived tasks. <Button tactile="ghost" onClick={() => model.refreshArchive()}>Try again</Button>
  </div>;
  if (!archive) return error || <div class="settings-loading"><Spinner size={12} /></div>;
  const tasks = archive.tasks;
  const rows = matchingTasks(model, tasks, needle);
  if (tasks.length === 0) return error || <div class="settings-box"><div class="settings-line archive-empty">Archive is empty</div></div>;
  if (rows.length === 0) return error || <div class="settings-box"><div class="settings-line archive-empty">No archived task matches</div></div>;
  return (
    <>
      {error}
      <div class="settings-box">
        {rows.map(({ row: task, title, folder, requestOnly }) => (
          <div key={task.id} class="settings-line archive-row" role="group" aria-label={`${title} · ${folder}`}>
            <span class="archive-mark"><Icon name="archive" size={12} /></span>
            <span class="settings-line-text">
              <span class="settings-line-title" {...tipped(task.title ?? task.request)}>{title}</span>
              <span class="settings-line-note">{requestOnly && "Matches request · "}{archiveNote(task, folder, archive.archived_ms[String(task.id)])}</span>
            </span>
            <IconAction icon="refresh" title={`Unarchive ${title}`} disabled={blocked} onClick={() => model.archiveTasks([task.id], false)} />
            <IconAction icon="trash" title={`Move ${title} to Trash`} disabled={blocked} onClick={() => model.trashTask(task.id)} />
          </div>
        ))}
      </div>
    </>
  );
}

const DAY_MS = 86_400_000;
function remainingDays(row: DeletedTask, now: number): number {
  return Math.max(0, Math.ceil((row.expires_ms - now) / DAY_MS));
}

// Trash rows carry the title or request, the folder, when the task was moved,
// when it expires and whether cleanup is running.
function Trash({ model, needle, trash }: { model: AppModel; needle: string; trash: AppState["trash"] }) {
  const searching = needle !== "";
  const next = trash?.next_before;
  const read = useStore(model.store, s => s.trashRead);
  const failed = read?.retry;
  const searched = trash?.browseCount != null;
  useEffect(() => {
    if (searching) return () => model.clearTrashResults();
  }, [model, searching]);
  useEffect(() => {
    if (searching && !read && next && !searched) model.olderTrash();
  }, [model, searching, read, next, searched]);
  const loading = searching && next != null && (!searched || read?.search);
  const kept = trash?.kept_worktrees ?? [];
  const storageError = useStore(model.store, (s) => s.storage?.error ?? null);
  const blocked = useStore(model.store, (s) => s.busy || s.closing);
  const rows = !searching && searched ? trash.tasks.slice(0, trash.browseCount) : trash?.tasks ?? [];
  const shown = matchingTasks(model, rows, needle);
  const now = Date.now();
  const visible = useStore(model.store, s => s.visible);
  const [, redraw] = useState(0);
  // One timer for the next change in a visible row's remaining days.
  let nextChange = Infinity;
  for (const { row } of shown) {
    if (!row.purging && row.expires_ms > now) {
      nextChange = Math.min(nextChange, row.expires_ms - (remainingDays(row, now) - 1) * DAY_MS);
    }
  }
  useEffect(() => {
    if (!visible || !Number.isFinite(nextChange)) return;
    const timer = setTimeout(() => redraw(n => n + 1), Math.max(0, nextChange - Date.now()));
    return () => clearTimeout(timer);
  }, [visible, nextChange]);
  let body;
  if ((failed || loading) && !shown.length) {
    body = null;
  } else if (trash === null) {
    body = <div class="settings-loading"><Spinner size={12} /></div>;
  } else if (rows.length === 0) {
    body = <div class="settings-box"><div class="settings-line archive-empty">Trash is empty</div></div>;
  } else if (shown.length === 0) {
    body = <div class="settings-box"><div class="settings-line archive-empty">No task in Trash matches</div></div>;
  } else {
    body = <div class="settings-box">{shown.map(match => <TrashRow key={match.row.task.id} model={model} match={match} now={now} />)}</div>;
  }
  return (
    <>
      <div class="archive-head">
        <span>Trash · deleted for good after 30 days</span>
        <span class="spacer" />
        {!searching && !failed && rows.length > 0 ? (
          <Button tactile="ghost" class="archive-empty-trash" disabled={blocked}
            onClick={() => confirm("Empty Trash?", `This deletes every task in Trash, including tasks you haven’t loaded. ${PERMANENT_DELETION}`, "Empty Trash", () => model.deleteTrashed())}>Empty Trash…</Button>
        ) : null}
      </div>
      {body}
      {failed ? <div role="alert" class="settings-storage-error">
        Couldn’t load all of Trash. <Button tactile="ghost" onClick={failed}>Try again</Button>
      </div> : loading ? <div role="status">Searching older tasks…</div> : null}
      {!searching && !failed && next != null ? (
        <Button tactile="ghost" class="settings-more" disabled={!!read} onClick={() => model.refreshTrash(next)}>Show older tasks</Button>
      ) : null}
      {storageError ? <div class="settings-storage-error"><MarkLine title="Couldn't clear all of Trash" text={storageError}>
        <CopyButton text={() => storageError} tip="Copy error" reveal />
      </MarkLine></div> : null}
      {kept.length > 0 ? <>
        <h2 class="settings-heading">Worktrees kept since you opened Bremen</h2>
        <div class="settings-box">
          {kept.map((path) => (
            <div key={path} class="settings-line">
              <code class="archive-path">{path}</code>
              <CopyButton text={() => path} tip="Copy path" />
            </div>
          ))}
        </div>
      </> : null}
    </>
  );
}

function TrashRow({ model, match, now }: { model: AppModel; match: Match<DeletedTask>; now: number }) {
  const blocked = useStore(model.store, (s) => s.busy || s.closing);
  const { row, title, folder, requestOnly } = match;
  const daysLeft = remainingDays(row, now);
  const removing = row.purging || !daysLeft;
  let left;
  if (row.purging) left = "removing now";
  else if (!daysLeft) left = <span class="red">removing soon</span>;
  else left = <span class={daysLeft <= 7 ? "red" : undefined}>deleted in {counted(daysLeft, "day")}</span>;
  return (
    <div class="settings-line archive-row" role="group" aria-label={`${title} · ${folder}`}>
      <span class="archive-mark"><Icon name="trash" size={12} /></span>
      <span class="settings-line-text">
        <span class="settings-line-title" {...tipped(row.title ?? row.task.request)}>{title}</span>
        <span class="settings-line-note">{requestOnly && "Matches request · "}{folder} · Moved to Trash {day(row.deleted_ms)} · {left}</span>
      </span>
      <IconAction icon="refresh" title={`Restore ${title}`} disabled={blocked || removing} onClick={() => model.restoreTask(row.task.id)} />
      <Button tactile="ghost" class="settings-quiet-action" aria-label={`Delete ${title} permanently…`} disabled={blocked || removing}
        onClick={() => confirm(`Delete “${title}” permanently?`, `Folder: ${folder}. ${PERMANENT_DELETION}`, "Delete", () => model.deleteTrashed(row.task.id))}>Delete…</Button>
    </div>
  );
}

// ---- Advanced ------------------------------------------------------------------

// The home folder reads as ~, as Finder's path bar shows it.
function homeRelative(path: string): string {
  return path.replace(/^\/Users\/[^/]+/, "~");
}

function Advanced({ model }: { model: AppModel }) {
  const [copied, setCopied] = useState(false);
  const state = useStoreKeys(model.store, ["home", "storage", "dataDirectory", "busy", "closing", "opened", "copyingDiagnostics"]);
  const { home, dataDirectory, copyingDiagnostics } = state;
  const copies = state.storage?.task_copies;
  const blocked = !model.canAct(state);
  const reveal = (what: "task_copies" | "logs") => {
    void native.showAppData(what).catch(error => model.failed(error));
  };
  const [measurement, setMeasurement] = useState<"starting" | "started" | "failed">("starting");
  const measure = () => {
    setMeasurement("starting");
    void model.measureTaskCopies().then(() => setMeasurement("started"), () => setMeasurement("failed"));
  };
  const measuring = measurement === "starting" || copies?.measuring;
  const failed = !measuring && (measurement === "failed" || copies?.failed || copies?.total_bytes == null);
  const [cleanup, setCleanup] = useState<string | null>(null);
  useEffect(measure, [model]);
  const idle = copies?.idle ?? [];
  const location = dataDirectory ? homeRelative(`${dataDirectory}/tasks.workspaces`) : null;
  const size = measuring ? "Measuring…" : failed || copies?.total_bytes == null ? null : byteSize(copies.total_bytes);
  return (
    <>
      <h2 class="settings-heading">Task copies</h2>
      <div class="settings-box">
        <Row title="Location" note={location ? <span class="selectable">{size ? `${location} · ${size}` : location}</span> : null}>
          <Button class="settings-button" onClick={() => reveal("task_copies")}>Show in Finder</Button>
        </Row>
        {cleanup && <div class="settings-line" role="status">{cleanup}</div>}
        {failed ? <Row title="Couldn’t measure task copies" note="Try measuring again before cleaning up.">
          <Button class="settings-button" onClick={measure}>Try again</Button>
        </Row> : <Row title="Free space" note={measuring ? "Checking task copies…" : idle.length ? "Finished or archived tasks untouched for 7 days" : "No task copies are ready to remove."}>
          <Button class="settings-button" disabled={blocked || !!measuring || idle.length === 0} why={model.whyNot(state)}
            onClick={() => confirm(`Remove ${idle.length} task ${idle.length === 1 ? "copy" : "copies"}?`,
              `This can free up to ${byteSize(copies?.idle_bytes ?? 0)}. Copies with uncommitted changes stay. Branches stay, and a task makes its copy again when it runs.`,
              "Remove", () => {
                setCleanup(null);
                model.cleanUpTaskCopies(idle, (removed) => {
                  const kept = idle.length - removed;
                  setCleanup(`Removed ${removed} task ${removed === 1 ? "copy" : "copies"}.` +
                    (kept ? ` Kept ${kept} that couldn’t be removed safely.` : ""));
                });
              })}>Clean up…</Button>
        </Row>}
      </div>
      {!!copies?.cli_bytes?.length && <>
        <h2 class="settings-heading">CLI copies</h2>
        <div class="settings-box">
          {copies.cli_bytes.map(({ provider, bytes }) => {
            const info = home?.connections?.find((item) => item.provider === provider);
            const name = info?.cli_name ?? provider;
            const connected = home?.clients.some((client) => client.provider === provider);
            return <Row key={provider} title={name} note={byteSize(bytes)}>
              {connected ? "Connected" : <Button class="settings-button" disabled={blocked || !!measuring || failed || !!info?.cli?.installing} why={model.whyNot(state)}
                onClick={() => confirm(`Remove Bremen’s copy of ${name}?`,
                  "Your terminal tools and sign-in stay on this Mac. Bremen downloads its copy again when you connect.",
                  "Remove", () => model.removeCliCopy(provider))}>Remove…</Button>}
            </Row>;
          })}
        </div>
      </>}
      <h2 class="settings-heading">Help</h2>
      <div class="settings-box">
        <Row title="Copy diagnostics" note="Versions, settings and the last hour of the log, without your code or keys">
          <Button class="settings-button" disabled={copyingDiagnostics || state.closing}
            onClick={() => void model.copyDiagnostics().then(setCopied)}>
            {copyingDiagnostics ? "Copying…" : copied ? "Copied" : "Copy"}
          </Button>
        </Row>
        <Row title="Diagnostics log" note="What Bremen did, without your code or keys">
          <Button class="settings-button" onClick={() => reveal("logs")}>Show in Finder</Button>
        </Row>
      </div>
    </>
  );
}
