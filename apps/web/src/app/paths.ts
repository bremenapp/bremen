// File paths in model text, such as `src/main.rs:42`, open in the app: a
// changed file as its diff, any other workspace file as itself. Only a path
// that names a file in the task's workspace becomes a link; the text around it
// is never read for meaning.

export interface PathTarget {
  // Relative to the workspace, as the changes list and the file list name it.
  readonly path: string;
  readonly line: number | null;
}

// A word that may be a path: no spaces, a dot-extension in its last part, and
// an optional :line or :line:column after it.
const CANDIDATE = /(?:\.{0,2}\/)?[\w.@+-]+(?:\/[\w.@+-]+)*\.[A-Za-z0-9]+(?::\d+(?::\d+)?)?/;

export interface PathMatcher {
  // The path a word names, if it is a known file.
  target(word: string): PathTarget | null;
  // Where in a stretch of plain text the known paths are.
  find(text: string): { start: number; end: number; target: PathTarget }[];
}

// Built once per workspace and file list; absolute paths under `root` count too.
export function pathMatcher(root: string | null, known: (path: string) => boolean): PathMatcher {
  const prefix = root ? root.replace(/\/?$/, "/") : null;
  const words = new RegExp(prefix ? `${escape(prefix)}\\S+|${CANDIDATE.source}` : CANDIDATE.source, "g");
  const target = (word: string): PathTarget | null => {
    const match = /^(.*?)(?::(\d+)(?::\d+)?)?$/.exec(word.trim());
    if (!match) return null;
    let path = match[1]!.replace(/^\.\//, "");
    if (prefix && path.startsWith(prefix)) path = path.slice(prefix.length);
    if (path === "" || path.startsWith("/") || path.split("/").includes("..") || !known(path)) return null;
    const line = match[2] ? Number.parseInt(match[2], 10) : null;
    return { path, line: line && line > 0 ? line : null };
  };
  return {
    target,
    find(text) {
      const found = [];
      for (const match of text.matchAll(words)) {
        const word = match[0].replace(/[.,;)]+$/, "");
        const hit = target(word);
        if (hit) found.push({ start: match.index, end: match.index + word.length, target: hit });
      }
      return found;
    },
  };
}
function escape(text: string): string {
  return text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}
