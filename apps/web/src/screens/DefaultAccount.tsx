// Shared by Subscriptions and the command palette. No model changes until
// the host checks the complete selection against the current account.
import { useState } from "preact/hooks";
import type { MissingModelChoice } from "../native/types";
import { dismiss, present } from "../ui/Modal";

export function reviewDefault(missing: readonly MissingModelChoice[], accept: (choices: readonly MissingModelChoice[]) => void): void {
  function Review() {
    const [choices, setChoices] = useState(missing);
    const incomplete = choices.some((choice) => !choice.replacement);
    return (
      <div class="dialog" role="alertdialog" aria-label="Change the default account?">
        <div class="dialog-title">Change the default account?</div>
        <div class="dialog-message">Choose replacements that keep your current settings. They apply while this account is the default.</div>
        <div class="default-choices">
          {choices.map((choice, index) => (
            <div class="dialog-message" key={index}>
              <strong>{choice.model}</strong>
              <div>{choice.model_offered
                ? "This model doesn’t support the saved effort or speed on this account."
                : "This account doesn’t offer this model."}</div>
              {choice.alternatives.length ? (
                <select aria-label={`Replacement for ${choice.model}`} value={choice.replacement ?? ""}
                  onChange={(event) => {
                    const replacement = event.currentTarget.value || null;
                    setChoices(choices.map((item) => item === choice ? { ...choice, replacement } : item));
                  }}>
                  <option value="">Keep {choice.model}</option>
                  {choice.alternatives.map((name) => <option key={name} value={name}>{name}</option>)}
                </select>
              ) : <div>No compatible replacement. Cancel to adjust the affected roles first.</div>}
              <details open={choice.affected.length <= 5}>
                <summary>Affected roles ({choice.affected.length})</summary>
                {choice.affected.map((label) => <div key={label}>{label}</div>)}
              </details>
            </div>
          ))}
        </div>
        {incomplete && <div class="dialog-message">Calls may fail for {choices.filter((choice) => !choice.replacement).map((choice) => choice.model).join(", ")}.</div>}
        <div class="dialog-buttons">
          <button class="dialog-button secondary" data-default="" onClick={() => dismiss()}>Cancel</button>
          <button class={`dialog-button ${incomplete ? "destructive" : "primary"}`}
            onClick={() => { dismiss(); accept(choices); }}>{incomplete ? "Change anyway" : "Change default"}</button>
        </div>
      </div>
    );
  }
  present(<Review />);
}
