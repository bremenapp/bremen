// One modal card at a time, drawn over the whole window. Clicking the backdrop
// or pressing Escape dismisses it.
import type { ComponentChildren } from "preact";
import { useEffect, useState } from "preact/hooks";
import { Store, useStore } from "../app/store";
import { ProductBadge } from "./ProductMark";
import { composingKey } from "./sendsOnReturn";

interface ModalState {
  readonly card: ComponentChildren | null;
  readonly onDismiss: (() => void) | null;
}
export const modal = new Store<ModalState>({ card: null, onDismiss: null });

export function present(card: ComponentChildren, onDismiss?: () => void): void {
  modal.state.onDismiss?.();
  modal.set({ card, onDismiss: onDismiss ?? null });
}
export function dismiss(): void {
  const done = modal.state.onDismiss;
  modal.set({ card: null, onDismiss: null });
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
export function askName(title: string, action: string, create: (name: string) => void): void {
  function Card() {
    const [name, setName] = useState("");
    const ok = name.trim() !== "";
    const done = () => {
      if (!ok) return;
      dismiss();
      create(name);
    };
    return (
      <div class="dialog" role="dialog" aria-label={title}>
        <div class="dialog-title">{title}</div>
        <input class="text-field" placeholder="Team name" aria-label="Team name" value={name} ref={(field) => field?.focus()}
          onInput={(event) => setName(event.currentTarget.value)}
          onKeyDown={(event) => { if (event.key === "Enter" && !composingKey(event)) done(); }} />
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
  useEffect(() => {
    if (!card) return;
    const key = (event: KeyboardEvent) => {
      // Escape cancels and Return presses the default button, as in a native dialog.
      if (event.key === "Escape") {
        event.preventDefault();
        dismiss();
      } else if (event.key === "Enter" && !composingKey(event)) {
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
    <div class="modal-layer">
      <div class="modal-backdrop" onClick={dismiss} />
      <div class="modal-card" aria-modal="true">{card}</div>
    </div>
  );
}
