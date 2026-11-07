// A changed file in a list: its Git status letter, name and folder, and line counts.
import { basename, dirname } from "../app/format";
import { statusLetter } from "../app/diff";
import type { FileChange } from "../native/types";
import { Icon } from "./common";

// The letter is the file's Git status; a file marked viewed shows a check
// there instead, and its name steps back.
export function FileRow({ file, open, viewed = false }: { file: FileChange; open: () => void; viewed?: boolean }) {
  const folder = dirname(file.display_path);
  return (
    <button type="button" class={`file-row${viewed ? " viewed" : ""}`} onClick={open} data-tip={file.display_path}
      aria-description={viewed ? "Viewed" : undefined}>
      <span class="file-letter">{viewed ? <Icon name="checkmark" size={10} weight={1.3} /> : statusLetter(file.status)}</span>
      <span class="file-names">
        <span class="file-name">{basename(file.display_path)}</span>
        {folder ? <span class="file-folder">{folder}</span> : null}
      </span>
      <FileCounts file={file} />
    </button>
  );
}

// "+6 −1".
export function FileCounts({ file }: { file: { additions?: number | null; deletions?: number | null } }) {
  return (
    <span class="file-counts">
      {file.additions ? <span class="quiet">+{file.additions}</span> : null}
      {file.deletions ? <span class="fog">−{file.deletions}</span> : null}
    </span>
  );
}
