// A workspace file drawn as itself: a picture, a page in a sandboxed frame,
// Markdown or a patch (app/preview.ts). The Changes panel and the question
// sheet's draft both use it.
import { useEffect, useLayoutEffect, useRef, useState } from "preact/hooks";
import { basename } from "../app/format";
import { previewKind, previewURL } from "../app/preview";
import { native } from "../native/host";
import { DiffView } from "./DiffView";
import { Copyable, Icon } from "./common";
import { Markdown } from "./Markdown";
import { tipped } from "./tips";

// The workspace, and the file as the role named it, relative to the workspace.
export function FilePreview({ root, path }: { root: string; path: string }) {
  const kind = previewKind(path);
  const [url, setURL] = useState<string | null | undefined>(undefined);
  const [text, setText] = useState<string | null | undefined>(undefined);
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    let current = true;
    setURL(undefined);
    setText(undefined);
    setFailed(false);
    void previewURL(root, path).then(async (address) => {
      if (!current) return;
      setURL(address);
      if (address === null || (kind !== "markdown" && kind !== "patch")) return;
      try {
        const response = await fetch(address);
        const body = response.ok ? await response.text() : null;
        if (current) setText(body);
      } catch {
        if (current) setText(null);
      }
    });
    return () => { current = false; };
  }, [root, path, kind]);

  if (kind === null || url === null || failed || text === null) return <Missing />;
  if (url === undefined) return <div class="preview-empty" />;
  switch (kind) {
    case "image":
      return (
        <div class="preview-image">
          <img src={url} alt={basename(path)} onError={() => setFailed(true)} />
        </div>
      );
    case "page":
      return <PageFrame url={url} />;
    case "markdown":
      return text === undefined ? <div class="preview-empty" /> : (
        <Copyable class="preview-scroll" text={text}><Markdown text={text} keepLines={false} class="preview-markdown" /></Copyable>
      );
    case "patch":
      return text === undefined ? <div class="preview-empty" /> : (
        <Copyable class="preview-scroll" text={text}><div class="preview-patch"><DiffView patch={text} /></div></Copyable>
      );
  }
}

function Missing() {
  return <div class="preview-missing">Can't preview this file.</div>;
}

// Product decision: a page lays out at 1200 CSS px, a desktop browser's width,
// or wider when it asks for more, then shrinks to the preview. A narrow
// preview otherwise shows a responsive page as its phone layout. The viewport
// is at least 16:10, a desktop window's shape, so a preview wider than that
// shows it smaller and centered. Links stay put: the preview shows one file,
// and Open gives the full page.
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
// and its padding. Open shows the full file in the Mac's own app.
export function DraftPreview({ root, path }: { root: string; path: string }) {
  const name = basename(path);
  return (
    <div class="draft-preview">
      <FilePreview key={path} root={root} path={path} />
      {/* On its own card, so it reads over whatever the page puts in that corner. */}
      <button type="button" class="tactile row draft-open" aria-label={`Open ${name}`} {...tipped(`Open ${name} in its app`)}
        onClick={() => void native.openPath(`${root.replace(/\/$/, "")}/${path}`)}>
        <Icon name="external" size={12} />
      </button>
    </div>
  );
}
