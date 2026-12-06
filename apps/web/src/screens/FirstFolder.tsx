// The first run's folder step (E87): where the team works, from the folders
// Bremen already knows or another one, then New task opens in it.
import { useEffect, useState } from "preact/hooks";
import type { AppModel } from "../app/model";
import { useStoreKeys } from "../app/store";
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
  const [chosen, setChosen] = useState<string | null>(folders[0] ?? null);
  const open = async () => {
    const path = await model.askForFolder();
    if (path) {
      setPicked(path);
      setChosen(path);
    }
  };
  const use = () => { if (chosen) model.useFirstFolder(chosen); };
  useEffect(() => {
    // Product decision: ⏎ uses the chosen folder and ⌘O opens another, as
    // the board's key hints say; a focused button keeps its own ⏎.
    const keys = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.altKey || event.ctrlKey) return;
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
        <p class="first-folder-lead">Each task works in its own copy, so your folder stays as it is.</p>
        <div class="first-folder-list" role="radiogroup" aria-label="Folder">
          {folders.map((path) => (
            <button key={path} type="button" role="radio" aria-checked={chosen === path}
              class={`tactile row first-folder-row${chosen === path ? " chosen" : ""}`} onClick={() => setChosen(path)}>
              <Glyph kind="folder" size={14} />
              <span class="first-folder-path">{shown(path)}</span>
            </button>
          ))}
          <button type="button" class="tactile row first-folder-row first-folder-other" disabled={s.busy} onClick={() => void open()}>
            <Glyph kind="plus" size={14} />
            <span class="first-folder-path">Open another folder…</span>
            <span class="first-folder-key">⌘O</span>
          </button>
        </div>
        <Button tactile="solid" class="card-button primary first-folder-use" disabled={chosen === null || s.busy} tip="Use this folder, ↩" onClick={use}>
          <span>Use this folder</span>
          <Icon name="return" size={10} />
        </Button>
      </div>
    </div>
  );
}
