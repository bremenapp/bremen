// A saved record, in a modal card over the window.
import { useEffect } from "preact/hooks";
import type { AppModel, Detail } from "../app/model";
import { useStore } from "../app/store";
import { Button, CopyButton, Icon } from "../ui/common";
import { dismiss, present } from "../ui/Modal";

// Shows the model's detail while it is set; closing the card clears it.
export function useDetailCard(model: AppModel): void {
  const detail = useStore(model.store, (s) => s.detail);
  useEffect(() => {
    if (!detail) return;
    present(<DetailCard detail={detail} />, () => model.closeDetail());
  }, [detail]);
}

function DetailCard({ detail }: { detail: Detail }) {
  const { title, text } = detail;
  return (
    <div class="detail-card">
      <div class="detail-bar">
        <span class="detail-title">{title}</span>
        <span class="spacer" />
        <CopyButton text={() => text} />
        <Button tactile="ghost" class="icon-action" tip="Close" aria-label="Close" onClick={dismiss}>
          <Icon name="xmark" size={11} />
        </Button>
      </div>
      <div class="detail-body selectable">
        <pre class="detail-text">{text}</pre>
      </div>
    </div>
  );
}
