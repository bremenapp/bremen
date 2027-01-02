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
// A final line break ends the last line. Count CRLF as one break, and
// composed characters (including emoji) as one visible character.
export function longPasteLines(text: string): number | null {
  let lines = text && !/[\r\n]$/.test(text) ? 1 : 0;
  for (let i = 0; i < text.length; i++) {
    if (text[i] === "\n" || (text[i] === "\r" && text[i + 1] !== "\n")) lines++;
  }
  if (lines > LONG_PASTE_LINES) return lines;
  if (text.length <= LONG_PASTE_CHARACTERS) return null;
  let count = 0;
  for (const _ of new Intl.Segmenter().segment(text)) {
    if (++count > LONG_PASTE_CHARACTERS) return lines;
  }
  return null;
}

// Edit › Paste and ⌘V: a message box takes copied files and pictures as
// attachments; text with a picture beside it pastes as text, unless it is long.
// A saved copy waits in a temporary folder until Bremen imports it.
export function pasteAttachments(event: ClipboardEvent, model: AppModel, owner: number | "new"): void {
  const data = event.clipboardData;
  if (!data) return;
  const text = data.getData("text/plain");
  const lines = longPasteLines(text);
  if (lines === null) {
    // Let the editor paste its own snapshot, including the selection and undo
    // history. WebKit can advertise both Files and plain text for one image.
    const files = [...data.items].filter(item => item.kind === "file");
    if (!files.length) return;
    const pictures = files.every(item => item.type?.startsWith("image/"));
    if (text && (pictures || !data.types.includes("Files"))) return;
  }
  event.preventDefault();
  if (model.store.state.closing) return;
  const field = event.currentTarget as HTMLTextAreaElement | null;
  const editor = field?.closest("[data-attach]");
  const before = field?.value;
  const start = field?.selectionStart;
  const end = field?.selectionEnd;
  // Restore the original clipboard text only in the unchanged editor.
  const restore = () => {
    if (!text || !field?.isConnected || field.closest("[data-attach]") !== editor
      || (editor && owner !== "new" && editor.getAttribute("data-task") !== String(owner))
      || field.value !== before || field.selectionStart !== start
      || field.selectionEnd !== end || field.matches(":disabled") || field.readOnly) return false;
    field.setRangeText(text, start, end, "end");
    field.dispatchEvent(new window.Event("input", { bubbles: true }));
    return true;
  };
  const paste = lines !== null
    ? native.pasteText(text, lines).then(path => path ? { paths: [path], temporary: true } : null)
    : native.pasteAttachments();
  void model.trackAttachment(owner, paste, (pasted, current) => {
    if (!pasted?.paths.length) throw new Error("Couldn’t paste the attachment. Try copying it again.");
    model.attach(pasted.paths, current ? owner : null, pasted.temporary, lines !== null ? restore : undefined);
  }, restore);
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

export function openPrivacySettings(model: Pick<AppModel, "failed">, pane?: "notifications"): void {
  void native.openPrivacySettings(pane).catch(error => model.failed(error));
}

// The latest failure of the app, or of one task under its own conversation.
export function ErrorLine({ model, retry }: {
  retry?: () => void;
  model: Pick<AppModel, "failed"> & { store: Store<{ error: string | null; errorOpensSettings: boolean }>; dismissError: () => void };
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
      {settings ? <Button tactile="ghost" class="error-settings" onClick={() => openPrivacySettings(model)}>Open Settings</Button> : null}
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
