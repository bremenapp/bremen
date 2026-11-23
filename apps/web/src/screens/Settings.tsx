// Accounts with Claude's own switch, the menu bar switch, and the tasks taken
// out of the sidebar: Archive and Trash.
import type { ComponentChildren } from "preact";
import { useEffect, useState } from "preact/hooks";
import { capitalized, day } from "../app/format";
import { type AppModel, connectionCheck, connectionFailure, connectionRunning, providers } from "../app/model";
import { useStore, useStoreKeys } from "../app/store";
import { rowTitle } from "../app/text";
import { native } from "../native/host";
import type { ClientConfiguration, TrashReply } from "../native/types";
import { Button, CopyButton, Icon, ProviderMark, Spinner } from "../ui/common";
import { ErrorLine } from "../ui/messageBox";
import { confirm } from "../ui/Modal";
import { MarkLine } from "../ui/MarkLine";
import { Segments } from "../ui/Segments";
import { tipped } from "../ui/tips";

const REMOVED = "Bremen's history, worktrees and linked Codex conversations are permanently removed. Claude Code transcripts remain.";
const KEPT = "Your project folders and branches stay. This can't be undone.";

export function SettingsScreen({ model }: { model: AppModel }) {
  const [list, setList] = useState<"archive" | "trash">("archive");
  const inherit = useStore(model.store, (s) => s.home?.task_execution.inherit_cli_extensions ?? true);
  const switchOff = useStore(model.store, (s) => s.busy || s.home === null);
  const trashFull = useStore(model.store, (s) => (s.trash?.tasks.length ?? 0) > 0);
  // The shell keeps this choice; the page only shows and changes it.
  const [menuBar, setMenuBar] = useState(true);
  useEffect(() => {
    model.refreshArchive();
    model.refreshTrash();
    void native.menuBarShown().then(setMenuBar);
  }, []);
  return (
    <div class="sheet-screen">
      <div class="page-scroll">
        <div class="page settings-page">
          <h1 class="page-title">Settings</h1>
          <section class="settings-section">
            <h2 class="settings-heading">Accounts</h2>
            <div class="settings-group">
              {/* Product decision: switches have no descriptions. Only Claude
                  inherits CLI extensions, so its switch sits under Claude's row. */}
              <AccountRow model={model} provider="claude">
                <label class="settings-switch">
                  <span>Use my Claude Code plugins, skills and MCP</span>
                  <input type="checkbox" {...{ switch: true }} checked={inherit} disabled={switchOff}
                    onChange={(event) => model.setTaskExtensions(event.currentTarget.checked)} />
                </label>
              </AccountRow>
              <AccountRow model={model} provider="codex" />
            </div>
          </section>
          <section class="settings-section">
            <h2 class="settings-heading">General</h2>
            <div class="settings-group">
              <label class="settings-switch settings-general">
                <span>Show in Menu Bar</span>
                <input type="checkbox" {...{ switch: true }} checked={menuBar}
                  onChange={(event) => {
                    const shown = event.currentTarget.checked;
                    setMenuBar(shown);
                    void native.setMenuBarShown(shown);
                  }} />
              </label>
            </div>
          </section>
          <section class="settings-section">
            <div class="settings-lists">
              <Segments width={126} value={list} choose={setList} options={[["archive", "Archive"], ["trash", "Trash"]]} />
              <span class="spacer" />
              {list === "trash" && trashFull ? (
                <Button tactile="ghost" class="settings-action" onClick={() => confirm("Empty Trash?", `${REMOVED} ${KEPT}`, "Empty Trash", () => model.deleteTrashed())}>
                  Empty Trash
                </Button>
              ) : null}
            </div>
            <div class="settings-list">{list === "trash" ? <Trash model={model} /> : <Archive model={model} />}</div>
          </section>
          <div class="settings-error"><ErrorLine model={model} /></div>
        </div>
      </div>
    </div>
  );
}

// `children` are the account's own settings, shown only while an account is saved.
function AccountRow({ model, provider, children }: { model: AppModel; provider: string; children?: ComponentChildren }) {
  const s = useStoreKeys(model.store, ["home", "busy", "connectionAsked"]);
  const client = s.home?.clients.find((c) => c.provider === provider) ?? null;
  const usageID = providers.usage(provider);
  const usage = model.activeUsage(s).find((u) => u.provider === usageID);
  const connecting = connectionRunning(connectionCheck(s.home, provider));
  // The CLI's own name, as the failure under it and the task rows say it.
  const name = providers.info(provider)?.cli_name ?? providers.name(usageID);
  const failure = connectionFailure(s, provider);
  // The core first lists the roles that would lose their model; removal echoes
  // that list. The CLI itself stays signed in.
  const disconnect = (client: ClientConfiguration) => model.removeAccount(client, null, (uses) => {
    const roles = uses.map((use) => use.name);
    confirm(`Disconnect ${name}?`, roles.length === 0
      ? `Bremen forgets this account. You stay signed in to the ${name} CLI.`
      : `Roles that use it lose their model: ${roles.join(", ")}. You stay signed in to the ${name} CLI.`,
    "Disconnect", () => model.removeAccount(client, uses));
  });
  const connect = (
    <Button tactile="ghost" class="settings-action" disabled={s.busy}
      onClick={() => model.beginConnection(provider)}>
      {client === null ? "Connect" : "Reconnect"}
    </Button>
  );
  let end;
  if (connecting) {
    end = <><Spinner size={11} /><span class="account-state">Connecting</span></>;
  } else if (client?.account != null) {
    // A saved account whose latest check failed offers the check again, not Connected.
    end = (
      <>
        {failure ? connect : (
          <>
            <span class="account-check"><Icon name="checkmark" size={10} /></span>
            <span class="account-state">Connected</span>
          </>
        )}
        <Button tactile="ghost" class="settings-quiet-action account-disconnect" disabled={s.busy} onClick={() => disconnect(client)}>Disconnect</Button>
      </>
    );
  } else {
    end = connect;
  }
  return (
    <div class="account">
      <div class="account-row">
        <ProviderMark provider={usageID} size={7} />
        <span class="account-name">{name}</span>
        {client?.account_email ? <span class="account-email">{client.account_email}</span> : null}
        {usage?.plan ? <span class="account-plan">{capitalized(usage.plan)}</span> : null}
        <span class="spacer" />
        {end}
      </div>
      {/* The CLI's own reason under the name; the full text is copied. */}
      {failure ? (
        <div class="account-failure error-line copy-host">
          <Icon name="triangle" size={12} />
          <span class="error-text selectable">{failure}</span>
          <CopyButton text={() => failure} tip="Copy error" reveal />
        </div>
      ) : null}
      {client?.account != null ? children : null}
    </div>
  );
}

function Archive({ model }: { model: AppModel }) {
  const tasks = useStore(model.store, (s) => s.archive)?.tasks ?? [];
  if (tasks.length === 0) return <div class="settings-empty">Archive is empty</div>;
  return (
    <>
      {tasks.map((task) => (
        <div key={task.id} class="settings-row">
          <span class="settings-row-title">{rowTitle(task)}</span>
          <span class="spacer" />
          <Button tactile="ghost" class="settings-action" onClick={() => model.archiveTask(task.id, false)}>Restore</Button>
          <Button tactile="ghost" class="settings-quiet-action" onClick={() => model.trashTask(task.id)}>Move to Trash</Button>
        </div>
      ))}
    </>
  );
}

// Rows carry only what the host reports: the saved title or request, when it
// was deleted, when it expires and whether cleanup is running.
function Trash({ model }: { model: AppModel }) {
  const trash = useStore(model.store, (s) => s.trash);
  const storageError = useStore(model.store, (s) => s.storage?.error ?? null);
  const rows = trash?.tasks ?? [];
  const now = Date.now();
  let body;
  if (trash === null) {
    body = <div class="settings-loading"><Spinner size={12} /></div>;
  } else if (rows.length === 0) {
    body = <div class="settings-empty">Trash is empty</div>;
  } else {
    const last = rows[rows.length - 1]!;
    body = (
      <>
        <div class="settings-columns trash-grid">
          <span>Task</span><span>Deleted</span><span class="end">Remaining</span><span />
        </div>
        {rows.map((row) => <TrashRow key={row.task.id} model={model} row={row} now={now} />)}
        {/* The host returns the newest 50; an older page follows the last row. */}
        {rows.length === 50 ? (
          <Button tactile="ghost" class="settings-more" onClick={() => model.refreshTrash(last.task.id)}>Show older tasks</Button>
        ) : null}
      </>
    );
  }
  return (
    <>
      {body}
      {storageError ? <div class="settings-storage-error"><MarkLine title="Couldn't clear all of Trash" text={storageError}>
        <CopyButton text={() => storageError} tip="Copy error" reveal />
      </MarkLine></div> : null}
    </>
  );
}

function TrashRow({ model, row, now }: { model: AppModel; row: TrashReply["tasks"][number]; now: number }) {
  const blocked = useStore(model.store, (s) => s.busy || s.closing);
  const expired = row.expires_ms <= now;
  const removing = row.purging || expired;
  const daysLeft = Math.max(0, Math.ceil((row.expires_ms - now) / 86_400_000));
  let remaining;
  if (row.purging) remaining = <span class="fog">Removing</span>;
  else if (expired) remaining = <span class="red">Removing soon</span>;
  else remaining = <span class={daysLeft <= 7 ? "red" : "quiet"}>{daysLeft}d</span>;
  const title = row.title ?? row.task.request;
  return (
    <div class="settings-row trash-grid">
      <span class="settings-row-title" {...tipped(title)}>{rowTitle({ title: row.title, request: row.task.request })}</span>
      <span class="trash-deleted">{day(row.deleted_ms)}</span>
      <span class="trash-remaining">{remaining}</span>
      <span class="trash-actions">
        <Button tactile="ghost" class="settings-action" disabled={blocked || removing}
          onClick={() => model.restoreTask(row.task.id)}>Restore</Button>
        <Button tactile="ghost" class="settings-quiet-action" disabled={blocked || removing}
          onClick={() => confirm("Delete the task permanently?", `${REMOVED} ${KEPT}`, "Delete", () => model.deleteTrashed(row.task.id))}>Delete</Button>
      </span>
    </div>
  );
}
