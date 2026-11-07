// A saved record or the task's changes, in a modal card over the window.
import { useEffect } from "preact/hooks";
import type { AppModel, Detail } from "../app/model";
import { useStore } from "../app/store";
import { Button, Icon } from "../ui/common";
import { DiffView } from "../ui/DiffView";
import { dismiss, present } from "../ui/Modal";
import { FileCounts } from "../ui/FileRow";

// Shows the model's detail while it is set; closing the card clears it.
export function useDetailCard(model: AppModel): void {
  const detail = useStore(model.store, (s) => s.detail);
  useEffect(() => {
    if (!detail) return;
    present(<DetailCard detail={detail} />, () => model.closeDetail());
  }, [detail]);
}

function DetailCard({ detail }: { detail: Detail }) {
  const { title, text, changes } = detail;
  return (
    <div class="detail-card">
      <div class="detail-bar">
        <span class="detail-title">{title}</span>
        {changes ? <span class="fog small">{changes.files.length} files</span> : null}
        <span class="spacer" />
        <Button tactile="ghost" class="icon-action" tip="Close" aria-label="Close" onClick={dismiss}>
          <Icon name="xmark" size={11} weight={1.2} />
        </Button>
      </div>
      <div class="detail-body selectable">
        {changes ? (
          <>
            {changes.files.length === 0 ? <div class="fog small">No changed files</div> : null}
            {changes.files.map((file) => (
              <div key={file.display_path} class="detail-file">
                <div class="detail-file-head"><span class="mono">{file.display_path}</span><FileCounts file={file} /></div>
                {file.patch != null && !file.patch_omitted ? <DiffView patch={file.patch} />
                  : <div class="fog small">No preview. The file is binary or too large.</div>}
              </div>
            ))}
          </>
        ) : <pre class="detail-text">{text}</pre>}
      </div>
    </div>
  );
}
