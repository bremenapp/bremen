// A workspace file drawn as itself: a picture, a page in a sandboxed frame,
// Markdown or a patch (app/preview.ts). The Changes panel and the question
// sheet's draft both use it.
import { useEffect, useLayoutEffect, useRef, useState } from "preact/hooks";
import { basename } from "../app/format";
import { openPreview, previewKind, previewURL } from "../app/preview";
import { DiffView } from "./DiffView";
import { Copyable, Icon } from "./common";
import { Markdown } from "./Markdown";
import { tipped } from "./tips";

// The workspace, and the file as the role named it, relative to the workspace.
export function FilePreview({ root, path }: { root: string; path: string }) {
  const kind = previewKind(path);
  const framed = kind === "image" || kind === "page";
  const { value, failure, retry, fail } = usePreview(root, path, framed ? "frame" : "text");
  if (failure) return <PreviewFailure reason={failure} retry={retry} root={root} path={path} />;
  if (!value) return <div class="preview-empty" />;
  const { url, text } = value;
  switch (kind) {
    case "image":
      return (
        <div class="preview-image">
          <img src={url} alt={basename(path)} onError={() => fail("This image could not be displayed.")} />
        </div>
      );
    case "page":
      return <PageFrame url={url} />;
    case "markdown":
      return (
        <Copyable class="preview-scroll" text={text}><Markdown text={text} keepLines={false} class="preview-markdown" /></Copyable>
      );
    case "patch":
      return (
        <Copyable class="preview-scroll" text={text}><div class="preview-patch"><DiffView patch={text} /></div></Copyable>
      );
    case null: return null;
  }
}

// The line-number view has a smaller limit than rendered previews.
const TEXT_LIMIT = 2 * 1024 * 1024;

export function usePreview(root: string, path: string, mode: "frame" | "text" | "lines") {
  const [attempt, setAttempt] = useState(0);
  const [failure, fail] = useState("");
  const [value, setValue] = useState<{ url: string; text: string } | null>(null);
  useEffect(() => {
    let current = true;
    setValue(null);
    fail("");
    void previewURL(root, path).then(async url => {
      if (!current) return;
      if (!url) return fail("Can't access the workspace folder.");
      try {
        const response = await fetch(url, { method: mode === "frame" ? "HEAD" : "GET" });
        if (!current) return;
        if (!response.ok) {
          return fail(response.status === 413 ? "This file exceeds the 64 MiB preview limit."
            : response.status === 404 ? "File not found in this workspace." : "Can't read this file.");
        }
        const body = mode === "frame" ? null : await response.blob();
        if (!current) return;
        if (mode === "lines" && body && body.size > TEXT_LIMIT) return fail("Text view is limited to 2 MiB.");
        const text = body ? await body.text() : "";
        if (current) setValue({ url, text });
      } catch {
        if (current) fail("Can't read this file.");
      }
    });
    return () => { current = false; };
  }, [root, path, mode, attempt]);
  return { value, failure, fail, retry: () => setAttempt(n => n + 1) };
}

export function PreviewFailure({ reason, retry, root, path }: {
  reason: string; retry: () => void; root: string; path: string;
}) {
  const [error, setError] = useState(false);
  return <div class="preview-missing" role="alert">
    {reason}
    <button type="button" class="tactile row" onClick={retry}>Try again</button>
    {previewKind(path) && <button type="button" class="tactile row"
      onClick={() => void openPreview(root, path).catch(() => setError(true))}>
      {previewKind(path) === "page" ? "Open in editor" : "Open in app"}
    </button>}
    {error && "Couldn’t open this file."}
  </div>;
}

// Product decision: a page lays out at 1200 CSS px, a desktop browser's width,
// or wider when it asks for more, then shrinks to the preview. A narrow
// preview otherwise shows a responsive page as its phone layout. The viewport
// is at least 16:10, a desktop window's shape, so a preview wider than that
// shows it smaller and centered. Links stay put: the preview shows one file.
const LAYOUT_WIDTH = 1200;
const LAYOUT_SHAPE = 10 / 16;

// The frame has scripts but no same-origin access: it cannot reach the window,
// its storage or the shell (apps/shell/src/preview.rs). The one message read
// from it is the page's width, and only from this frame.
function PageFrame({ url }: { url: string }) {
  const box = useRef<HTMLDivElement>(null);
  const frame = useRef<HTMLIFrameElement>(null);
  const [size, setSize] = useState({ width: 0, height: 0 });
  const [content, setContent] = useState(0);
  useLayoutEffect(() => {
    const element = box.current;
    if (!element) return;
    const observer = new ResizeObserver(() => setSize((old) =>
      old.width === element.clientWidth && old.height === element.clientHeight ? old : { width: element.clientWidth, height: element.clientHeight }));
    observer.observe(element);
    return () => observer.disconnect();
  }, []);
  useEffect(() => {
    setContent(0);
    const heard = (event: MessageEvent) => {
      if (event.source !== frame.current?.contentWindow) return;
      const width = (event.data as { bremenPreviewWidth?: unknown } | null)?.bremenPreviewWidth;
      if (typeof width === "number" && Number.isFinite(width) && width > 0) setContent(width);
    };
    window.addEventListener("message", heard);
    return () => window.removeEventListener("message", heard);
  }, [url]);
  const layout = Math.max(content, LAYOUT_WIDTH);
  const shown = size.width > 0 && size.height > 0;
  const scale = shown ? Math.min(1, size.width / layout, size.height / (layout * LAYOUT_SHAPE)) : 1;
  const width = scale < 1 ? layout : size.width;
  const left = (size.width - width * scale) / 2;
  return (
    <div class="preview-page" ref={box}>
      {shown ? (
        <iframe ref={frame} src={url} sandbox="allow-scripts" referrerpolicy="no-referrer" title="Preview"
          style={{ left: `${left}px`, width: `${width}px`, height: `${size.height / scale}px`, transform: `scale(${scale})` }} />
      ) : null}
    </div>
  );
}

// A draft on the question sheet. Product decision: after the question and choices
// have room, it grows to 260pt. Only a shortage shrinks it, down to 40pt for Open
// and its padding. Open shows the full file in its Mac app, a page's source in
// the editor.
export function DraftPreview({ root, path }: { root: string; path: string }) {
  const name = basename(path);
  const [openFailed, setOpenFailed] = useState(false);
  return (
    <div class="draft-preview">
      <FilePreview key={path} root={root} path={path} />
      {/* On its own card, so it reads over whatever the page puts in that corner. */}
      <button type="button" class="tactile row draft-open" aria-label={`Open ${name}`} {...tipped(`Open ${name} in its app`)}
        onClick={() => void openPreview(root, path).then(() => setOpenFailed(false), () => setOpenFailed(true))}>
        <Icon name="external" size={12} />
      </button>
      {openFailed && <div role="alert">Couldn’t open this file.</div>}
    </div>
  );
}
