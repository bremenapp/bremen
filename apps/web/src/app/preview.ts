// A file from the task's workspace as the user will see it, not as a diff: an
// image, a page, Markdown or a patch. A role's draft reaches the user here, on
// the question sheet and in Changes, so the role never needs to publish it
// anywhere else.
import { native } from "../native/host";

export type PreviewKind = "image" | "page" | "markdown" | "patch" | null;

// The same extensions as the core's EXTENSIONS (crates/app-core/src/preview.rs),
// which a test there checks against these cases.
export function previewKind(path: string): PreviewKind {
  const dot = path.lastIndexOf(".");
  const extension = dot > path.lastIndexOf("/") ? path.slice(dot + 1).toLowerCase() : "";
  switch (extension) {
    case "png": case "jpg": case "jpeg": case "gif": case "webp": case "heic": case "tiff": case "tif": case "bmp":
      return "image";
    case "html": case "htm": case "svg":
      return "page";
    case "md": case "markdown":
      return "markdown";
    case "patch": case "diff":
      return "patch";
    default:
      return null;
  }
}

// The shell serves a folder's files under the token it gives that folder.
const folders = new Map<string, Promise<string | null>>();
function folder(root: string): Promise<string | null> {
  let token = folders.get(root);
  if (!token) {
    token = native.allowPreview(root).then((t) => t ?? null, () => null);
    folders.set(root, token);
    void token.then(value => { if (value === null) folders.delete(root); });
  }
  return token;
}

export function previewURL(root: string, path: string): Promise<string | null> {
  const relative = path.split("/").map(encodeURIComponent).join("/");
  return folder(root).then((token) => token === null ? null : `preview://localhost/${token}/${relative}`);
}

// Open on a role's draft: the shell checks the file again, and opens a page in
// the editor rather than the browser.
export async function openPreview(root: string, path: string): Promise<void> {
  const token = await folder(root);
  if (token === null) throw new Error("Can’t access the workspace folder.");
  await native.openPreview(token, path);
}
