// The first run's folder step (E87): where the team works, from the folders
// Bremen already knows, a new one, or one Bremen makes for the task.
import { useEffect, useState } from "preact/hooks";
import type { FolderHead } from "../native/types";
import type { AppModel } from "../app/model";
import { useStoreKeys } from "../app/store";
import { moveRadio } from "../ui/focus";
import { composingKey } from "../ui/sendsOnReturn";
import { Button, Glyph, Icon } from "../ui/common";

// A folder under the home folder reads from ~, as in Terminal.
function shown(path: string): string {
  return path.replace(/^\/Users\/[^/]+(?=\/|$)/, "~");
}

export function FirstFolderScreen({ model }: { model: AppModel }) {
  const s = useStoreKeys(model.store, ["home", "busy"]);
  const known = s.home?.projects ?? [];
  const [picked, setPicked] = useState<string | null>(null);
  const folders = picked && !known.includes(picked) ? [...known, picked] : known;
  const [selection, setChosen] = useState<string | null>(null);
  const chosen = selection && folders.includes(selection) ? selection : folders[0] ?? null;
  const [heads, setHeads] = useState<readonly FolderHead[]>([]);
  const listed = JSON.stringify(folders);
  useEffect(() => {
    let current = true;
    void model.folderHeads(folders).then((read) => { if (current) setHeads(read); });
    return () => { current = false; };
  }, [listed]);
  const open = async () => {
    const path = await model.askForFolder();
    if (path) {
      setPicked(path);
      setChosen(path);
    }
  };
  const use = () => {
    if (s.busy) return;
    if (chosen) model.useFirstFolder(chosen);
    else void open();
  };
  useEffect(() => {
    // Product decision: ⏎ uses the chosen folder and ⌘O opens another, as
    // the board's key hints say; a focused button keeps its own ⏎.
    const keys = (event: KeyboardEvent) => {
      if (s.busy || composingKey(event) || event.defaultPrevented || event.altKey || event.ctrlKey) return;
      if (event.key === "o" && event.metaKey) {
        event.preventDefault();
        void open();
      } else if (event.key === "Enter" && !event.metaKey && !event.shiftKey
        && !(event.target instanceof HTMLElement && event.target.closest("button, input, textarea"))) {
        event.preventDefault();
        use();
      }
    };
    window.addEventListener("keydown", keys);
    return () => window.removeEventListener("keydown", keys);
  });
  return (
    <div class="first-folder">
      <div class="first-folder-body">
        <h1 class="first-folder-title">Where should the team work?</h1>
        <p class="first-folder-lead">Choose a folder to work in a copy, or let Bremen create a folder for this task.</p>
        <div class="first-folder-list">
          {folders.length > 0 && <div role="radiogroup" aria-label="Folder" onKeyDown={moveRadio}>
            {folders.map((path) => {
              // Product decision (E08): a Git folder says Git under its path and
              // its checkout's branch at the right; other folders say nothing.
              const head = heads.find((h) => h.path === path);
              return (
                <button key={path} type="button" role="radio" aria-checked={chosen === path}
                  disabled={s.busy} tabIndex={chosen === path ? 0 : -1} data-tip={path}
                  onKeyDown={event => {
                    if (event.key !== "Enter" || composingKey(event) || event.metaKey || event.ctrlKey || event.altKey || event.shiftKey) return;
                    event.preventDefault();
                    model.useFirstFolder(path);
                  }}
                  class={`tactile row first-folder-row${chosen === path ? " chosen" : ""}`} onClick={() => setChosen(path)}>
                  <Glyph kind="folder" size={14} />
                  <span class="first-folder-name">
                    <span class="first-folder-path">{shown(path)}</span>
                    {head ? <span class="first-folder-git">Git</span> : null}
                  </span>
                  {head?.branch ? <span class="first-folder-branch">{head.branch}</span> : null}
                </button>
              );
            })}
          </div>}
          <button type="button" class="tactile row first-folder-row first-folder-other" disabled={s.busy} onClick={() => void open()}>
            <Glyph kind="plus" size={14} />
            <span class="first-folder-path">{folders.length ? "Open another folder…" : "Open a folder…"}</span>
            <span class="first-folder-key">⌘O</span>
          </button>
        </div>
        <div class="first-folder-actions">
          {chosen ? (
            <Button tactile="solid" class="card-button primary first-folder-use" disabled={s.busy} tip="Use this folder, ↩" onClick={use}>
              <span>Use this folder</span>
              <Icon name="return" size={10} />
            </Button>
          ) : null}
          <Button tactile="ghost" class="card-button" disabled={s.busy} onClick={() => model.useFirstFolder("")}>
            Continue without a folder
          </Button>
        </div>
      </div>
    </div>
  );
}
