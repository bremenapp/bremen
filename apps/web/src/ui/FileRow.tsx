// A changed file in a list: its Git status letter, name and folder, and line counts.
import { basename, dirname } from "../app/format";
import { statusLetter } from "../app/diff";
import type { FileChange } from "../native/types";
import { native } from "../native/host";
import { Icon } from "./common";
import { showMenu } from "./menu";

// The letter is the file's Git status, green for an added file and red for a
// deleted one, whose name is struck through; a file marked viewed shows a
// check there instead, and its name steps back. The file open in the panel is
// selected. Right-click offers Open and Copy Path, as the file's header does.
// `path`: the whole path on one mono line, the folder quiet and the name in
// ink, as the panel's Changes list draws it.
export function FileRow({ file, open, viewed = false, selected = false, path = false }: {
  file: FileChange; open: () => void; viewed?: boolean; selected?: boolean; path?: boolean;
}) {
  const folder = dirname(file.display_path);
  return (
    <button type="button" class={`file-row ${file.status}${path ? " path" : ""}${viewed ? " viewed" : ""}${selected ? " selected" : ""}`} onClick={open}
      onContextMenu={(event) => showMenu(event, [
        { title: "Open", run: open },
        { title: "Copy Path", run: () => void native.copy(file.display_path) },
      ])}
      data-tip={file.display_path} aria-current={selected ? "true" : undefined} aria-description={viewed ? "Viewed" : undefined}>
      <span class="file-letter">{viewed ? <Icon name="checkmark" size={10} /> : statusLetter(file.status)}</span>
      {path ? (
        <span class="file-names path">
          {folder ? <span class="file-folder">{folder}/</span> : null}
          <span class="file-name">{basename(file.display_path)}</span>
        </span>
      ) : (
        <span class="file-names">
          <span class="file-name">{basename(file.display_path)}</span>
          {folder ? <span class="file-folder">{folder}</span> : null}
        </span>
      )}
      <FileCounts file={file} />
    </button>
  );
}

// "+6 −1", added in green and removed in red.
export function FileCounts({ file }: { file: { additions?: number | null; deletions?: number | null } }) {
  return (
    <span class="file-counts">
      {file.additions ? <span class="line-added">+{file.additions}</span> : null}
      {file.deletions ? <span class="line-removed">−{file.deletions}</span> : null}
    </span>
  );
}
