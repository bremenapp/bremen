// One modal card at a time, drawn over the whole window. Clicking the backdrop
// or pressing Escape dismisses it. While it shows, the window under it is
// inert, so Tab and VoiceOver stay in the card; the card's default button (or
// its first control) takes the focus, which goes back where it was after.
import type { ComponentChildren } from "preact";
import { useEffect, useLayoutEffect, useRef, useState } from "preact/hooks";
import { Store, useStore } from "../app/store";
import { controlsIn, useLayerFocus } from "./focus";
import { ProductBadge } from "./ProductMark";
import { composingKey } from "./sendsOnReturn";

interface ModalState {
  readonly card: ComponentChildren | null;
  readonly onDismiss: (() => void) | null;
  // Where the keyboard was before the first card, read as it is presented:
  // a card may take the focus as soon as it is drawn.
  readonly opener: HTMLElement | null;
}
export const modal = new Store<ModalState>({ card: null, onDismiss: null, opener: null });

export function present(card: ComponentChildren, onDismiss?: () => void): void {
  modal.state.onDismiss?.();
  const active = typeof document === "undefined" ? null : document.activeElement;
  const opener = modal.state.card ? modal.state.opener : active instanceof HTMLElement ? active : null;
  modal.set({ card, onDismiss: onDismiss ?? null, opener });
}
export function dismiss(): void {
  const done = modal.state.onDismiss;
  modal.set({ card: null, onDismiss: null, opener: null });
  done?.();
}

export interface DialogSpec {
  readonly title: string;
  readonly message: string;
  readonly buttons: readonly {
    readonly id: string;
    readonly label: string;
    readonly kind: "primary" | "secondary" | "destructive";
    readonly role?: "default" | "cancel";
  }[];
}

// The canvas dialog: the Bremen badge, a question, what happens, and buttons.
// Resolves with the chosen button's id, or the cancel button's when dismissed.
export function showDialog(spec: DialogSpec): Promise<string> {
  const cancel = spec.buttons.find((b) => b.role === "cancel")?.id ?? "";
  return new Promise((resolve) => {
    let chosen = cancel;
    present(<DialogCard spec={spec} choose={(id) => { chosen = id; dismiss(); }} />, () => resolve(chosen));
  });
}

// A late failure must not replace a sheet where the user is editing text.
export function showNotice(title: string, message: string): void {
  if (modal.state.card) return;
  void showDialog({
    title, message,
    buttons: [{ id: "ok", label: "OK", kind: "secondary", role: "default" }],
  });
}

// Cancel or one destructive action, as the native confirm did.
export function confirm(title: string, message: string, action: string, perform: () => void): void {
  void showDialog({
    title, message,
    buttons: [
      { id: "cancel", label: "Cancel", kind: "secondary", role: "cancel" },
      { id: "go", label: action, kind: "destructive", role: "default" },
    ],
  }).then((choice) => { if (choice === "go") perform(); });
}

function DialogCard({ spec, choose }: { spec: DialogSpec; choose: (id: string) => void }) {
  return (
    <div class="dialog" role="alertdialog" aria-label={spec.title}>
      <ProductBadge size={32} />
      <div class="dialog-title">{spec.title}</div>
      <div class="dialog-message">{spec.message}</div>
      <div class="dialog-buttons">
        {spec.buttons.map((b) => (
          <button
            key={b.id}
            data-default={b.role === "default" ? "" : undefined}
            class={`dialog-button ${b.kind}`}
            onClick={() => choose(b.id)}
          >
            {b.label}
          </button>
        ))}
      </div>
    </div>
  );
}

// A team's name, asked like the native alert with a field.
// `initial` fills the name; `body` shows under the field, as the roles a
// saved team keeps.
export function askName(title: string, action: string, create: (name: string) => void,
  { initial = "", body = null }: { initial?: string; body?: ComponentChildren } = {}): void {
  function Card() {
    const [name, setName] = useState(initial);
    const ok = name.trim() !== "";
    const done = () => {
      if (!ok) return;
      dismiss();
      create(name);
    };
    return (
      <div class="dialog" role="dialog" aria-label={title}>
        <div class="dialog-title">{title}</div>
        <input class="text-field" placeholder="Team name" aria-label="Team name" value={name} ref={(field) => { if (field && document.activeElement !== field) { field.focus(); field.select(); } }}
          onInput={(event) => setName(event.currentTarget.value)}
          onKeyDown={(event) => { if (event.key === "Enter" && !composingKey(event)) done(); }} />
        {body}
        <div class="dialog-buttons">
          <button type="button" class="dialog-button secondary" onClick={dismiss}>Cancel</button>
          <button type="button" class="dialog-button primary" disabled={!ok} onClick={done}>{action}</button>
        </div>
      </div>
    );
  }
  present(<Card />);
}

export function ModalHost() {
  const card = useStore(modal, (s) => s.card);
  const layer = useRef<HTMLDivElement>(null);
  const shown = card !== null;
  useLayerFocus(layer, shown, () => modal.state.opener);
  // Each card, a replacing one too, takes the focus unless it took it itself.
  useLayoutEffect(() => {
    const host = layer.current;
    if (!card || !host || host.contains(document.activeElement)) return;
    (host.querySelector<HTMLElement>("[data-default]") ?? controlsIn(host)[0])?.focus();
  }, [card]);
  useEffect(() => {
    if (!card) return;
    const key = (event: KeyboardEvent) => {
      // A focused button handles Return itself, including Cancel.
      if (event.defaultPrevented || composingKey(event)) return;
      if (event.key === "Escape") {
        event.preventDefault();
        dismiss();
      } else if (event.key === "Enter" && !(event.target instanceof HTMLButtonElement)) {
        const button = document.querySelector<HTMLButtonElement>(".modal-card [data-default]");
        if (button) {
          event.preventDefault();
          button.click();
        }
      }
    };
    window.addEventListener("keydown", key);
    return () => window.removeEventListener("keydown", key);
  }, [card]);
  if (!card) return null;
  return (
    <div class="modal-layer" ref={layer}>
      <div class="modal-backdrop" onClick={dismiss} />
      <div class="modal-card" aria-modal="true">{card}</div>
    </div>
  );
}
