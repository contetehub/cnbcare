/** The questions the header asks before an action that cannot be undone */
import { ConfirmDialog } from "../parts";
import { ui } from "../sdk";
import type { Source } from "../types";

interface DialogProps {
  busy: boolean;
  onClose: () => void;
  onConfirm: () => void;
}

export function ExpireDialog({ busy, onClose, onConfirm }: DialogProps) {
  return (
    <ConfirmDialog
      title="Cho nguồn này hết hiệu lực?"
      onClose={onClose}
      actions={
        <>
          <ui.Button variant="secondary" onClick={onClose}>
            Không
          </ui.Button>
          <ui.Button variant="danger" busy={busy} onClick={onConfirm}>
            Hết hiệu lực
          </ui.Button>
        </>
      }
    >
      Từ hôm nay agent không còn dùng nguồn này để trả lời. Nguồn và lịch sử vẫn được giữ lại.
    </ConfirmDialog>
  );
}

export function DeleteDialog({ source, busy, onClose, onConfirm }: DialogProps & { source: Source }) {
  return (
    <ConfirmDialog
      title="Xóa nguồn này?"
      onClose={onClose}
      actions={
        <>
          <ui.Button variant="secondary" onClick={onClose}>
            Không xóa
          </ui.Button>
          <ui.Button variant="danger" busy={busy} onClick={onConfirm}>
            Xóa nguồn
          </ui.Button>
        </>
      }
    >
      Xóa &quot;{source.title}&quot; sẽ mất {source.chunk_count} đoạn; agent không còn dẫn chứng từ nguồn này. Không hoàn tác được.
    </ConfirmDialog>
  );
}
