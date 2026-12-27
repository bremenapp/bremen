// Parts every message box shares: the field's height, pasted files, the
// attachments waiting to go, the error above it, and a retry's terms.
import { useState } from "preact/hooks";
import type { AppModel, TaskAttachment } from "../app/model";
import { useStore, type Store } from "../app/store";
import { assetURL, native } from "../native/host";
import { Button, CopyButton, Glyph, Icon } from "./common";
import { basename } from "../app/format";
import { tipped } from "./tips";
import type { TaskView } from "../app/taskView";
import { focusMessageBox } from "./dropTarget";

export function BackToComposer({ task, restore, done, className }: {
  task: TaskView; restore: () => boolean | Promise<boolean>; done?: () => void; className: string;
}) {
  useStore(task.app.store, s => s.importing.includes(task.id));
  const available = useStore(task.store, () => task.canRestoreMessage());
  const back = async () => {
    if (!await restore()) return;
    done?.();
    const pane = task.app.store.state.panes.indexOf(task);
    if (pane >= 0 && task.app.focused() === task) focusMessageBox(pane);
  };
  return <Button tactile="ghost" class={className} disabled={!available}
    tip={available ? undefined : "Finish your current draft first"} onClick={back}>Back to composer</Button>;
}

// Grows with its text up to a limit, then scrolls.
export function autosize(element: HTMLTextAreaElement | null, max = 160): void {
  if (!element) return;
  element.style.height = "0";
  element.style.height = `${Math.min(max, element.scrollHeight)}px`;
  element.style.overflowY = element.scrollHeight > max ? "auto" : "hidden";
}

// Product decision: pasted text over 5,000 characters or 100 lines, about a
// screen of code, attaches as a file instead of filling the message box.
export const LONG_PASTE_CHARACTERS = 5000;
export const LONG_PASTE_LINES = 100;
export function longPaste(text: string): boolean {
  if (text.length > LONG_PASTE_CHARACTERS) return true;
  let lines = 1;
  for (let at = text.indexOf("\n"); at >= 0; at = text.indexOf("\n", at + 1)) if (++lines > LONG_PASTE_LINES) return true;
  return false;
}

// Edit › Paste and ⌘V: a message box takes copied files and pictures as
// attachments; text with a picture beside it pastes as text, unless it is long.
// A saved copy waits in a temporary folder until Bremen imports it.
export function pasteAttachments(event: ClipboardEvent, model: AppModel, owner: number | "new"): void {
  const data = event.clipboardData;
  if (!data) return;
  const text = data.getData("text/plain");
  const long = longPaste(text);
  if (!long) {
    const files = [...data.items].some((item) => item.kind === "file");
    if (!files || (data.types.includes("text/plain") && !data.types.includes("Files"))) return;
  }
  event.preventDefault();
  if (model.store.state.closing) return;
  const paste = long
    ? native.pasteText(text).then(path => ({ paths: path ? [path] : [], temporary: true }))
    : native.pasteAttachments();
  void model.trackAttachment(owner, paste, (pasted, current) => {
    for (const path of pasted?.paths ?? []) {
      const done = pasted?.temporary ? () => void native.discardPasted(path) : undefined;
      if (current) model.attach(path, owner, done);
      else done?.();
    }
  });
}

// Attached files waiting to go with the message.
export function AttachmentChips({ items, remove }: {
  items: readonly (Pick<TaskAttachment, "name" | "path"> & { id?: string })[];
  remove?: (id: string) => void;
}) {
  if (items.length === 0) return null;
  return (
    <div class="attachment-chips">
      {items.map(({ id, name, path }) => (
        <div key={id ?? path} class="attachment-chip">
          <AttachmentThumb path={path} />
          <span class="attachment-name">{name}</span>
          {remove && id !== undefined && (
            <button type="button" class="attachment-remove" aria-label={`Remove ${name}`} onClick={() => remove(id)}>
              <Icon name="xmark" size={9} />
            </button>
          )}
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

// The latest failure of the app, or of one task under its own conversation.
export function ErrorLine({ model, retry }: {
  retry?: () => void;
  model: { store: Store<{ error: string | null; errorOpensSettings: boolean }>; dismissError: () => void };
}) {
  const error = useStore(model.store, (s) => s.error);
  const settings = useStore(model.store, (s) => s.errorOpensSettings);
  if (!error) return null;
  return (
    <div class="error-banner" role="alert">
      <span class="selectable">{error}</span>
      <CopyButton text={() => error} tip="Copy error" />
      {retry && !settings && <Button tactile="ghost" class="error-settings" onClick={retry}>Retry</Button>}
      {/* Privacy & Security › Files & Folders, where macOS grants folder access. */}
      {settings ? <Button tactile="ghost" class="error-settings" onClick={() => void native.openPrivacySettings()}>Open Settings</Button> : null}
      <button type="button" class="error-close" aria-label="Dismiss" onClick={() => model.dismissError()}>
        <Icon name="xmark" size={10} />
      </button>
    </div>
  );
}

// What a checkout retry keeps and where it starts, shown before the user
// agrees. Product decision: two short labels, the kept folder's name and the
// commit; the folder's tip is its full path.
export function RetryNote({ retry }: { retry: { preserved_path?: string | null; checkout_commit: string } }) {
  const commit = retry.checkout_commit.slice(0, 7);
  return (
    <span class="retry-note">
      {retry.preserved_path ? (
        <span class="retry-mark" {...tipped(retry.preserved_path, true)}>
          <Glyph kind="folder" size={12} />{`Keeps ${basename(retry.preserved_path)}`}
        </span>
      ) : null}
      <span class="retry-mark">
        <Glyph kind="branch" size={12} />From <code class="retry-commit">{commit}</code>
      </span>
    </span>
  );
}
