// Nháp chờ duyệt của phanh gửi tin: khi công cụ gửi của agent (Điều hành) định nhắn Zalo, hệ thống không gửi mà tạo
// nháp; chủ bấm "Gửi" (gọi `approve`, vẫn qua trần và sổ) hoặc "Hủy" (`reject`). Dùng ở trang Sổ gửi tin (cả nháp đã
// xử lý gần đây) và dưới khung Chat thử khi đang chọn Điều hành (chỉ nháp chờ). Không bao giờ tự bấm thay người dùng:
// chỉ tải và làm mới danh sách. Nội dung nháp chỉ còn khi nháp đang chờ; nháp đã xử lý chỉ còn số ký tự.
import { useCallback, useEffect, useRef, useState } from "react";

import { useConfirmDialog } from "@/components/admin/shared/confirm-dialog";
import { Badge, Button, Empty, type KitTone, Notice } from "@/components/agent/plugin-kit";
import { ApiError } from "@/lib/agent/api";
import {
  approveSendGuardDraft,
  listSendGuardDrafts,
  recipientLabel,
  rejectSendGuardDraft,
  SEND_GUARD_DRAFT_STATUS_LABELS,
  SEND_GUARD_KIND_LABELS,
  type SendGuardDraft,
  type SendGuardDraftStatus,
} from "@/lib/agent/quick-connect";

type Outcome = { tone: KitTone; text: string };

const DRAFT_STATUS_TONE: Record<SendGuardDraftStatus, KitTone> = {
  pending: "warning",
  approving: "info",
  sent: "success",
  rejected: "neutral",
  expired: "neutral",
  failed: "danger",
};

/** Nháp còn sống: đang chờ chủ duyệt, hoặc chủ đã bấm Gửi và máy chủ đang gửi. */
export function isOpenDraft(draft: SendGuardDraft): boolean {
  return draft.status === "pending" || draft.status === "approving";
}

export function formatVnDateTime(iso: string | null): string {
  if (!iso) return "—";
  const parsed = Date.parse(iso);
  if (Number.isNaN(parsed)) return iso;
  return new Date(parsed).toLocaleString("vi-VN", {
    timeZone: "Asia/Ho_Chi_Minh",
    dateStyle: "short",
    timeStyle: "short",
  });
}

function remainingText(expiresAt: string, nowMs: number): { expired: boolean; text: string } {
  const left = Date.parse(expiresAt) - nowMs;
  if (Number.isNaN(left)) return { expired: false, text: "" };
  if (left <= 0) return { expired: true, text: "Đã hết hạn" };
  const minutes = Math.floor(left / 60000);
  const hours = Math.floor(minutes / 60);
  if (hours > 0) return { expired: false, text: `Còn ${hours} giờ ${minutes % 60} phút` };
  return { expired: false, text: `Còn ${Math.max(1, minutes)} phút` };
}

function failureText(err: unknown): Outcome {
  if (err instanceof ApiError && err.status === 429) {
    return { tone: "danger", text: `Không gửi: bị chặn vì vượt trần. ${err.message}` };
  }
  if (err instanceof ApiError && err.status === 409) {
    return { tone: "warning", text: `Nháp không còn chờ duyệt. ${err.message}` };
  }
  return {
    tone: "danger",
    text: `Không gửi được. ${err instanceof Error ? err.message : "Đã xảy ra lỗi không xác định."}`,
  };
}

/**
 * Nháp của phanh gửi tin. `scope = "pending"` chỉ lấy nháp chờ; `"all"` lấy mọi nháp còn trong kho (cả nháp đã xử
 * lý gần đây). Tải lại khi gọi `reload`, tự làm mới mỗi `pollMs` khi còn nháp chờ hoặc đang gửi (hoặc luôn luôn nếu
 * `alwaysPoll`). `enabled = false` thì không tải gì.
 */
export function usePendingDrafts(
  enabled: boolean,
  pollMs = 5000,
  alwaysPoll = false,
  scope: "pending" | "all" = "pending",
) {
  const [drafts, setDrafts] = useState<SendGuardDraft[]>([]);
  const [loaded, setLoaded] = useState(false);
  const [error, setError] = useState("");
  const alive = useRef(true);

  useEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
    };
  }, []);

  const reload = useCallback(async () => {
    if (!enabled) return;
    try {
      const fresh = await listSendGuardDrafts(scope === "pending" ? "pending" : undefined);
      if (!alive.current) return;
      setDrafts(fresh);
      setError("");
    } catch (err) {
      if (!alive.current) return;
      setError(err instanceof Error ? err.message : "Không tải được nháp chờ duyệt");
    } finally {
      if (alive.current) setLoaded(true);
    }
  }, [enabled, scope]);

  useEffect(() => {
    if (!enabled) {
      setDrafts([]);
      setLoaded(false);
      setError("");
      return;
    }
    void reload();
  }, [enabled, reload]);

  const polling = enabled && (alwaysPoll || drafts.some(isOpenDraft));
  useEffect(() => {
    if (!polling) return;
    const timer = window.setInterval(() => void reload(), pollMs);
    return () => window.clearInterval(timer);
  }, [polling, pollMs, reload]);

  return { drafts, loaded, error, reload };
}

export function SendGuardDraftList({
  drafts,
  loaded,
  error,
  onChanged,
  emptyText = "Không có nháp nào đang chờ duyệt.",
}: {
  drafts: SendGuardDraft[];
  loaded: boolean;
  error: string;
  onChanged: () => void | Promise<void>;
  emptyText?: string;
}) {
  const [busy, setBusy] = useState("");
  const [outcome, setOutcome] = useState<Outcome | null>(null);
  const [nowMs, setNowMs] = useState(() => Date.now());
  const { confirm, confirmDialog } = useConfirmDialog();
  const hasPending = drafts.some((d) => d.status === "pending");

  useEffect(() => {
    if (!hasPending) return;
    setNowMs(Date.now());
    const timer = window.setInterval(() => setNowMs(Date.now()), 30000);
    return () => window.clearInterval(timer);
  }, [hasPending]);

  async function approve(draft: SendGuardDraft) {
    const who = recipientLabel(draft);
    const ok = await confirm({
      title: `Gửi tin này tới ${who}?`,
      message:
        "Tin sẽ được gửi thật qua Zalo (vẫn tính vào trần mỗi ngày và ghi sổ). Gửi rồi thì không thu hồi được từ đây.",
      confirmLabel: "Gửi",
      tone: "normal",
    });
    if (!ok) return;
    setBusy(`approve-${draft.id}`);
    setOutcome(null);
    try {
      const answer = await approveSendGuardDraft(draft.id);
      const label = SEND_GUARD_DRAFT_STATUS_LABELS[answer.draft.status];
      setOutcome(
        answer.ok
          ? { tone: "success", text: `Đã gửi tin tới ${who}.` }
          : {
              tone: "danger",
              text: `Máy chủ không gửi được tin tới ${who} (${label.toLowerCase()})${
                answer.draft.reason ? `: ${answer.draft.reason}` : "."
              }`,
            },
      );
    } catch (err) {
      setOutcome(failureText(err));
    } finally {
      setBusy("");
      await onChanged();
    }
  }

  async function reject(draft: SendGuardDraft) {
    setBusy(`reject-${draft.id}`);
    setOutcome(null);
    try {
      await rejectSendGuardDraft(draft.id);
      setOutcome({
        tone: "info",
        text: `Đã hủy nháp gửi tới ${recipientLabel(draft)}. Tin không được gửi.`,
      });
    } catch (err) {
      setOutcome({
        tone: "danger",
        text: `Không hủy được nháp. ${err instanceof Error ? err.message : ""}`.trim(),
      });
    } finally {
      setBusy("");
      await onChanged();
    }
  }

  return (
    <div className="space-y-3">
      {outcome && (
        <div role="status">
          <Notice tone={outcome.tone}>{outcome.text}</Notice>
        </div>
      )}
      {error && <Notice tone="danger">{error}</Notice>}
      {!loaded && !error ? (
        <Empty>Đang tải nháp…</Empty>
      ) : drafts.length === 0 ? (
        <Empty>{emptyText}</Empty>
      ) : (
        <ul className="space-y-3">
          {drafts.map((draft) => {
            const pending = draft.status === "pending";
            const left = remainingText(draft.expires_at, nowMs);
            const expired = pending && left.expired;
            const statusText =
              pending && !expired && left.text ? left.text : SEND_GUARD_DRAFT_STATUS_LABELS[draft.status];
            return (
              <li key={draft.id} className="rounded-tile border border-line bg-surface p-3.5">
                <div className="flex flex-wrap items-start justify-between gap-3">
                  <div className="min-w-0 flex-1 space-y-1.5">
                    <div className="flex flex-wrap items-center gap-2">
                      <span className="font-semibold text-ink">{recipientLabel(draft)}</span>
                      <Badge tone="neutral">{SEND_GUARD_KIND_LABELS[draft.recipient_kind]}</Badge>
                      <Badge tone={expired ? "danger" : DRAFT_STATUS_TONE[draft.status]}>
                        {expired ? "Đã hết hạn" : statusText}
                      </Badge>
                    </div>
                    <p className="text-label text-ink-soft">
                      Tài khoản: <span className="font-mono">{draft.account_id || "—"}</span> · Thao tác:{" "}
                      <span className="font-mono">{draft.action || "—"}</span>
                      {draft.recipient_name && (
                        <>
                          {" "}
                          · Mã: <span className="font-mono">{draft.recipient_id}</span>
                        </>
                      )}
                      {draft.source_name && <> · Nguồn: {draft.source_name}</>}
                    </p>
                    {draft.text !== null ? (
                      <p className="rounded-tile border border-line bg-tile/40 p-2.5 text-body break-words whitespace-pre-wrap text-ink">
                        {draft.text || <span className="text-ink-soft">(Không có chữ)</span>}
                      </p>
                    ) : (
                      <p className="text-small text-ink-soft">
                        Nội dung đã xóa khỏi kho sau khi xử lý · {draft.text_chars} ký tự
                      </p>
                    )}
                    {draft.reason && (
                      <p
                        className={`text-small ${draft.status === "failed" ? "text-danger" : "text-ink-soft"}`}
                      >
                        Lý do: {draft.reason}
                      </p>
                    )}
                    <p className="text-label text-ink-soft">
                      {draft.attachments > 0 && `${draft.attachments} tệp đính kèm · `}
                      Tạo lúc {formatVnDateTime(draft.created_at)}
                      {draft.decided_at
                        ? ` · Xử lý lúc ${formatVnDateTime(draft.decided_at)}`
                        : ` · Hạn ${formatVnDateTime(draft.expires_at)}`}
                    </p>
                  </div>
                  {pending && (
                    <div className="flex shrink-0 flex-wrap items-center gap-2">
                      <Button
                        variant="primary"
                        busy={busy === `approve-${draft.id}`}
                        disabled={busy !== "" || expired}
                        onClick={() => void approve(draft)}
                      >
                        Gửi
                      </Button>
                      <Button
                        variant="secondary"
                        busy={busy === `reject-${draft.id}`}
                        disabled={busy !== ""}
                        onClick={() => void reject(draft)}
                      >
                        Hủy
                      </Button>
                    </div>
                  )}
                  {draft.status === "approving" && (
                    <span className="shrink-0 text-small text-ink-soft">Đang gửi…</span>
                  )}
                </div>
              </li>
            );
          })}
        </ul>
      )}
      {confirmDialog}
    </div>
  );
}
