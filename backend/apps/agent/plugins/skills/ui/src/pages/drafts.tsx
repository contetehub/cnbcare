/** "Nháp chờ duyệt": danh sách câu trả lời bị giữ lại do quy tắc tự quyết hoặc từ khóa nhạy cảm để chỉnh sửa, duyệt gửi hoặc bỏ qua. */
import { useCallback, useEffect, useState } from "react";

import { messageOf, skills } from "../client";
import { formatTime, roleLabel } from "../logic";
import { ui } from "../sdk";
import type { PersonaDraft } from "../types";

type DraftStatus = PersonaDraft["status"];

const DRAFT_STATUSES: readonly { value: DraftStatus; label: string }[] = [
  { value: "pending", label: "Chờ duyệt" },
  { value: "approved", label: "Đã gửi" },
  { value: "dismissed", label: "Đã bỏ qua" },
];

const STATUS_LABEL: Record<DraftStatus, string> = {
  pending: "Chờ duyệt",
  approved: "Đã gửi",
  dismissed: "Đã bỏ qua",
};

const STATUS_TONE: Record<DraftStatus, "warning" | "success" | "neutral"> = {
  pending: "warning",
  approved: "success",
  dismissed: "neutral",
};

function asDraftStatus(value: string): DraftStatus {
  return DRAFT_STATUSES.find((entry) => entry.value === value)?.value ?? "pending";
}

function DraftCardRow({
  draft,
  onResolved,
}: {
  draft: PersonaDraft;
  onResolved: (message: string) => void;
}) {
  const [editedText, setEditedText] = useState(draft.draft_reply);
  const [approving, setApproving] = useState(false);
  const [dismissing, setDismissing] = useState(false);
  const [error, setError] = useState("");

  useEffect(() => {
    setEditedText(draft.draft_reply);
  }, [draft.draft_reply]);

  const busy = approving || dismissing;
  const isPending = draft.status === "pending";
  const senderLabel = draft.sender_name.trim() || draft.conversation_id;

  async function approve() {
    const trimmed = editedText.trim();
    if (!trimmed) {
      setError("Nội dung trả lời không được để trống.");
      return;
    }
    setApproving(true);
    setError("");
    try {
      await skills.approveDraft(draft.id, editedText);
      onResolved(`Đã duyệt và gửi phản hồi cho ${senderLabel}.`);
    } catch (err) {
      setError(messageOf(err));
    } finally {
      setApproving(false);
    }
  }

  async function dismiss() {
    setDismissing(true);
    setError("");
    try {
      await skills.dismissDraft(draft.id);
      onResolved(`Đã bỏ qua bản nháp cho ${senderLabel}.`);
    } catch (err) {
      setError(messageOf(err));
    } finally {
      setDismissing(false);
    }
  }

  return (
    <li className="space-y-3 rounded-tile border border-line bg-surface p-4">
      <div className="flex flex-wrap items-start justify-between gap-2">
        <div className="min-w-0 space-y-1">
          <div className="flex flex-wrap items-center gap-2">
            <span className="text-body font-bold break-all text-heading">{senderLabel}</span>
            {draft.sender_name.trim() && draft.sender_name.trim() !== draft.conversation_id && (
              <span className="text-label break-all text-ink-soft">({draft.conversation_id})</span>
            )}
            <ui.Badge>{draft.channel}</ui.Badge>
            <ui.Badge tone="info">{roleLabel(draft.group_role)}</ui.Badge>
            <ui.Badge tone={STATUS_TONE[draft.status]}>{STATUS_LABEL[draft.status]}</ui.Badge>
          </div>
          <p className="text-label text-ink-soft">
            Tạo lúc: {formatTime(draft.created_at)}
            {draft.resolved_at ? ` · Xử lý lúc: ${formatTime(draft.resolved_at)}` : ""}
          </p>
        </div>
      </div>

      {draft.reason.trim() && (
        <ui.Notice tone={isPending ? "warning" : "info"}>
          Lý do giữ nháp: {draft.reason}
        </ui.Notice>
      )}

      <div className="space-y-1">
        <span className="block text-small font-medium text-ink">Tin nhắn đối phương gửi tới</span>
        <div className="rounded-tile border border-line bg-tile p-3 text-body whitespace-pre-wrap text-ink">
          {draft.inbound_text.trim() || <span className="text-ink-soft">(Không có nội dung văn bản)</span>}
        </div>
      </div>

      <ui.Field
        label="Nội dung trả lời dự kiến"
        hint={isPending ? "Bạn có thể chỉnh sửa trực tiếp trước khi bấm Duyệt & Gửi ngay." : undefined}
      >
        <textarea
          rows={4}
          className={ui.FIELD_CLASS}
          value={editedText}
          disabled={!isPending || busy}
          onChange={(event) => setEditedText(event.target.value)}
        />
      </ui.Field>

      {error && <ui.Notice tone="danger">{error}</ui.Notice>}

      {isPending && (
        <div className="flex flex-wrap items-center justify-end gap-2">
          <ui.Button
            variant="secondary"
            busy={dismissing}
            disabled={busy && !dismissing}
            onClick={() => void dismiss()}
          >
            Bỏ qua
          </ui.Button>
          <ui.Button
            busy={approving}
            disabled={(busy && !approving) || editedText.trim().length === 0}
            onClick={() => void approve()}
          >
            Duyệt &amp; Gửi ngay
          </ui.Button>
        </div>
      )}
    </li>
  );
}

/** Trang danh sách bản nháp câu trả lời đang chờ duyệt, đã gửi hoặc đã bỏ qua. */
export function DraftsPage() {
  const [status, setStatus] = useState<DraftStatus>("pending");
  const [drafts, setDrafts] = useState<PersonaDraft[] | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");

  const load = useCallback(async () => {
    setLoading(true);
    setError("");
    try {
      const response = await skills.drafts(status);
      setDrafts(response.drafts);
    } catch (err) {
      setError(messageOf(err));
      setDrafts([]);
    } finally {
      setLoading(false);
    }
  }, [status]);

  useEffect(() => {
    void load();
  }, [load]);

  function handleResolved(message: string) {
    setNotice(message);
    void load();
  }

  return (
    <div className="space-y-4">
      <ui.PageHeader
        title="Nháp chờ duyệt"
        subtitle="Xem lại, chỉnh sửa và gửi các phản hồi được trợ lý giữ lại theo mức tự quyết hoặc từ khóa nhạy cảm."
        aside={
          <ui.Button variant="secondary" busy={loading} onClick={() => void load()}>
            Tải lại
          </ui.Button>
        }
      />

      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="w-56 max-w-full">
          <ui.Select
            aria-label="Lọc trạng thái nháp"
            value={status}
            options={DRAFT_STATUSES}
            onChange={(event) => {
              setNotice("");
              setStatus(asDraftStatus(event.target.value));
            }}
          />
        </div>
        {drafts !== null && (
          <span className="text-small text-ink-soft">
            {drafts.length} mục ({STATUS_LABEL[status].toLowerCase()})
          </span>
        )}
      </div>

      {notice && <ui.Notice tone="success">{notice}</ui.Notice>}
      {error && (
        <ui.Notice tone="danger">
          <span className="flex flex-wrap items-center justify-between gap-2">
            {error}
            <ui.Button variant="secondary" onClick={() => void load()}>
              Thử lại
            </ui.Button>
          </span>
        </ui.Notice>
      )}

      {drafts === null && <p className="py-6 text-center text-small text-ink-soft">Đang tải danh sách nháp…</p>}

      {drafts !== null && drafts.length === 0 && !error && (
        <ui.Card>
          <ui.Empty>Không có bản nháp nào ở trạng thái "{STATUS_LABEL[status]}".</ui.Empty>
        </ui.Card>
      )}

      {drafts !== null && drafts.length > 0 && (
        <ul className="space-y-3">
          {drafts.map((draft) => (
            <DraftCardRow key={draft.id} draft={draft} onResolved={handleResolved} />
          ))}
        </ul>
      )}
    </div>
  );
}
