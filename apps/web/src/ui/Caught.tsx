// A part of the window that failed to draw shows what failed and a Try again
// in its own place, so the rest of the window keeps working. Without it a
// throw while a task screen first draws stalls the whole page; release builds
// trust host replies, so an unexpected value reaches the screens. Errors in
// event handlers and async work are not drawing and pass by.
import type { ComponentChildren } from "preact";
import { useErrorBoundary } from "preact/hooks";
import { message } from "../app/model";
import { native } from "../native/host";
import { Copyable } from "./common";

// `screen`: it stands in for a whole screen, so it takes the screen's sheet.
export function Caught({ title, screen = false, children }: { title: string; screen?: boolean; children: ComponentChildren }) {
  const [error, retry] = useErrorBoundary((caught: unknown) => {
    console.error(caught);
    void native.log(`render ${title}: ${caught instanceof Error ? caught.stack : String(caught)}`);
  });
  return error ? <Failure title={title} text={message(error)} retry={retry} screen={screen} /> : <>{children}</>;
}

// What failed and a Try again; `screen` fills a screen's sheet.
export function Failure({ title, text, retry, screen = false }: {
  title: string; text: string; retry: () => void; screen?: boolean;
}) {
  return (
    <div class={`caught${screen ? " sheet-screen" : ""}`} role="alert">
      <h1>{title}</h1>
      <Copyable text={text}><p class="selectable">{text}</p></Copyable>
      <button type="button" class="card-button primary" onClick={retry}>Try again</button>
    </div>
  );
}
