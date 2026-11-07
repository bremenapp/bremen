// A changed file in a list: its Git status letter, name and folder, and line counts.
import { basename, dirname } from "../app/format";
import { statusLetter } from "../app/diff";
import type { FileChange } from "../native/types";

// The letter is the file's Git status.
export function FileRow({ file, open }: { file: FileChange; open: () => void }) {
  const folder = dirname(file.display_path);
  return (
    <button type="button" class="file-row" onClick={open} data-tip={file.display_path}>
      <span class="file-letter">{statusLetter(file.status)}</span>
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
