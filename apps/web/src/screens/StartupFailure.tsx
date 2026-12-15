// The window when the app data would not open. Damaged or newer data says
// what it is and offers its own way out; anything else shows the words and
// Try again.
//
// Product decision: one title naming the cause, one line of facts (the
// versions, the folder), the data's folder in Finder, and Start with empty
// data only where the core allows it. Starting empty moves the data aside
// and deletes nothing; a dialog says where it went.
import type { AppModel, AppState } from "../app/model";
import { useStore } from "../app/store";
import { native } from "../native/host";
import type { StartupFailure } from "../native/types";
import { Failure } from "../ui/Caught";
import { Button, Copyable, Glyph } from "../ui/common";
import { confirm, showDialog } from "../ui/Modal";

export function StartupFailureScreen({ model, failure }: { model: AppModel; failure: NonNullable<AppState["startupFailure"]> }) {
  const { text, detail } = failure;
  const busy = useStore(model.store, (s) => s.busy);
  const retry = () => void model.open();
  if (!detail || detail.kind === "other") return <Failure screen title="Couldn't open app data" text={text} retry={retry} />;
  const { title, facts, empty } = describe(detail);
  const damaged = detail.kind === "damaged_store";
  const startEmpty = (warning: string) => confirm("Start with empty data?", warning, "Start Empty", () => {
    void model.startEmpty().then((moved) => {
      if (!moved) return;
      void showDialog({
        title: "Your tasks were moved",
        message: `They are in ${moved}. To restore them, quit Bremen, move any new task data to a separate folder, then return the original files together.`,
        buttons: [
          { id: "ok", label: "OK", kind: "secondary", role: "cancel" },
          { id: "finder", label: "Show in Finder", kind: "primary", role: "default" },
        ],
      }).then((id) => { if (id === "finder") void native.openPath(moved, "finder"); });
    });
  });
  return (
    <div class="caught startup-failure sheet-screen" role="alert">
      <h1>{title}</h1>
      <p class="startup-facts">{facts}</p>
      {/* The core's own words travel with the folder when copied, for a bug report. */}
      <Copyable text={`${text}\n${detail.path}`}><code class="startup-path selectable">{detail.path}</code></Copyable>
      <div class="startup-actions">
        {/* The way out for damaged data comes first; for newer data it is the last resort, quiet and last. */}
        {empty ? (
          <Button tactile={damaged ? "solid" : "ghost"} class={damaged ? "card-button primary" : "settings-quiet-action startup-last"}
            disabled={busy} onClick={() => startEmpty(empty)}>Start with empty data</Button>
        ) : null}
        <Button tactile="ghost" class="settings-action startup-finder" onClick={() => void native.openPath(detail.path, "finder")}>
          <Glyph kind="folder" size={13} />Show in Finder
        </Button>
        <Button tactile="ghost" class="settings-quiet-action" disabled={busy} onClick={retry}>Try again</Button>
      </div>
    </div>
  );
}

// The title, the one line of facts, and what Start with empty data warns of
// (null where the core does not allow it).
function describe(detail: Exclude<StartupFailure, { kind: "other" }>): { title: string; facts: string; empty: string | null } {
  const kept = "Bremen moves the task data into a new folder beside it and starts empty. Nothing is deleted. If interrupted, Bremen finishes the move the next time it opens.";
  switch (detail.kind) {
    case "damaged_store":
      return { title: "App data is damaged", facts: "Bremen can't read its task store.", empty: kept };
    case "newer_store":
      return {
        title: "A newer Bremen saved this data",
        facts: `Store version ${detail.saved_schema}; this Bremen reads up to ${detail.supported_schema}. Update Bremen to open it.`,
        empty: `${kept} The newer Bremen will also find it empty; your tasks stay in the moved folder.`,
      };
    case "newer_settings":
      return {
        title: "A newer Bremen saved these settings",
        facts: detail.saved_version === null || detail.saved_version === detail.supported_version
          ? "A newer Bremen added settings this one doesn't know. Update Bremen to open them."
          : `Settings version ${detail.saved_version}; this Bremen reads up to ${detail.supported_version}. Update Bremen to open them.`,
        empty: null,
      };
  }
}
