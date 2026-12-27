// Message boxes: Return sends, Shift- or Option-Return adds a line (the task's
// message box sends on Option-Return too, `optionSends`). A Hangul
// syllable still being composed is committed into the draft first, so one
// Return both keeps it and sends, as in the native app.
//
// WebKit reports that Return two ways. Either the input method commits first
// (compositionend), then keydown arrives with isComposing false; or keydown
// arrives while composing (isComposing, or keyCode 229) and the commit and
// any line break follow. In the second case the line break is dropped and the
// message goes out once the composition has ended.

// A key the input method is still composing with. Every Return or arrow
// handler checks this first, so a syllable is never sent or moved past.
export function composingKey(event: KeyboardEvent): boolean {
  return event.isComposing || event.keyCode === 229;
}
// Whether an input method is composing in the field, for code that sets its text.
export function composing(field: HTMLElement): boolean {
  return field.dataset.composing === "true";
}

// `send` decides whether anything goes out and reads the field's current value.
// It learns whether Option was held, which the task's box reads as "send now".
// A handler that already took the key (such as the @ list) prevents its
// default, and the Return is left alone. While `held` says a list is open, a
// Return that commits a syllable only commits it.
export function sendsOnReturn(field: HTMLTextAreaElement, send: (option: boolean) => void, held: () => boolean = () => false,
  { optionSends = false }: { optionSends?: boolean } = {}): () => void {
  let attached = true;
  let pending = false;
  let option = false;
  const keydown = (event: KeyboardEvent) => {
    if (event.defaultPrevented) return;
    if (event.key !== "Enter" && !(event.keyCode === 229 && event.code === "Enter")) return;
    if (event.shiftKey || (event.altKey && !optionSends)) return;
    // ⌘Return is the send button's own shortcut; Control-Return keeps its meaning.
    if (event.metaKey || event.ctrlKey) return;
    if (composingKey(event)) {
      pending = true;
      option = event.altKey;
      return;
    }
    event.preventDefault();
    send(event.altKey);
  };
  const beforeinput = (event: InputEvent) => {
    if (pending && (event.inputType === "insertLineBreak" || event.inputType === "insertParagraph")) event.preventDefault();
  };
  const compositionstart = () => {
    field.dataset.composing = "true";
  };
  const compositionend = () => {
    delete field.dataset.composing;
    if (!pending) return;
    pending = false;
    if (held()) return;
    // Let the committed text reach the field before reading it.
    const now = option;
    setTimeout(() => { if (attached) send(now); }, 0);
  };
  field.addEventListener("keydown", keydown);
  field.addEventListener("beforeinput", beforeinput);
  field.addEventListener("compositionstart", compositionstart);
  field.addEventListener("compositionend", compositionend);
  return () => {
    attached = false;
    field.removeEventListener("keydown", keydown);
    field.removeEventListener("beforeinput", beforeinput);
    field.removeEventListener("compositionstart", compositionstart);
    field.removeEventListener("compositionend", compositionend);
  };
}
