// A file from the task's workspace as the user will see it, not as a diff: an
// image, a page, Markdown or a patch. A role's draft reaches the user here, on
// the question sheet and in Changes, so the role never needs to publish it
// anywhere else.
import { native } from "../native/host";

export type PreviewKind = "image" | "page" | "markdown" | "patch" | null;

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

// The shell serves a folder's files under the number it gives that folder.
const folders = new Map<string, Promise<number | null>>();
export function previewURL(root: string, path: string): Promise<string | null> {
  let folder = folders.get(root);
  if (!folder) {
    folder = native.allowPreview(root).then((n) => n ?? null, () => null);
    folders.set(root, folder);
  }
  const relative = path.split("/").map(encodeURIComponent).join("/");
  return folder.then((n) => n === null ? null : `preview://localhost/${n}/${relative}`);
}
