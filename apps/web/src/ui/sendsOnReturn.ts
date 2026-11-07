// Message boxes: Return sends, Shift- or Option-Return adds a line. A Hangul
// syllable still being composed is committed into the draft first, so one
// Return both keeps it and sends, as in the native app.
//
// WebKit reports that Return two ways. Either the input method commits first
// (compositionend), then keydown arrives with isComposing false; or keydown
// arrives while composing (isComposing, or keyCode 229) and the commit and
// any line break follow. In the second case the line break is dropped and the
// message goes out once the composition has ended.
export interface ReturnTarget {
  // Decides whether anything goes out; reads the field's current value.
  send(): void;
}

// Logged only, to see the order the input method reports.
const traced = ["compositionstart", "compositionupdate", "input", "keyup"];

export function sendsOnReturn(field: HTMLTextAreaElement, target: ReturnTarget, log?: (line: string) => void): () => void {
  let pending = false;
  const keydown = (event: KeyboardEvent) => {
    log?.(`keydown key=${event.key} code=${event.keyCode} composing=${event.isComposing} shift=${event.shiftKey} alt=${event.altKey}`);
    if (event.key !== "Enter" && !(event.keyCode === 229 && event.code === "Enter")) return;
    if (event.shiftKey || event.altKey) return;
    // ⌘Return is the send button's own shortcut; Control-Return keeps its meaning.
    if (event.metaKey || event.ctrlKey) return;
    if (event.isComposing || event.keyCode === 229) {
      pending = true;
      return;
    }
    event.preventDefault();
    target.send();
  };
  const beforeinput = (event: InputEvent) => {
    log?.(`beforeinput type=${event.inputType} data=${JSON.stringify(event.data)} composing=${event.isComposing}`);
    if (pending && (event.inputType === "insertLineBreak" || event.inputType === "insertParagraph")) event.preventDefault();
  };
  // Whether an input method is composing, for code that sets the field's text.
  const compositionstart = () => {
    field.dataset.composing = "true";
  };
  const compositionend = (event: CompositionEvent) => {
    delete field.dataset.composing;
    log?.(`compositionend data=${JSON.stringify(event.data)}`);
    if (!pending) return;
    pending = false;
    // Let the committed text reach the field before reading it.
    setTimeout(() => target.send(), 0);
  };
  const other = (event: Event) => log?.(`${event.type}${"data" in event ? ` data=${JSON.stringify((event as CompositionEvent).data)}` : ""}`);
  field.addEventListener("keydown", keydown);
  field.addEventListener("beforeinput", beforeinput);
  field.addEventListener("compositionstart", compositionstart);
  field.addEventListener("compositionend", compositionend);
  if (log) for (const name of traced) field.addEventListener(name, other);
  return () => {
    field.removeEventListener("keydown", keydown);
    field.removeEventListener("beforeinput", beforeinput);
    field.removeEventListener("compositionstart", compositionstart);
    field.removeEventListener("compositionend", compositionend);
    if (log) for (const name of traced) field.removeEventListener(name, other);
  };
}
