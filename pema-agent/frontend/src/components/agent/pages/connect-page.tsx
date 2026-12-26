// Trang Kết nối nhanh: tạo mã QR & mã ghép nối 1 lần cho kênh ngoài (Zalo / AI),
// theo dõi vé đang chờ, quản lý khóa kênh đã cấp, bật/tắt tạm dừng khẩn cấp và xem nhật ký bảo mật.
import { type FormEvent, useCallback, useEffect, useMemo, useRef, useState } from "react";

import { useConfirmDialog } from "@/components/admin/shared/confirm-dialog";
import {
  Badge,
  Button,
  Card,
  Empty,
  Field,
  Input,
  type KitTone,
  Notice,
  PageHeader,
  Select,
} from "@/components/agent/plugin-kit";
import {
  cancelQuickConnectTicket,
  createQuickConnectTicket,
  deleteQuickConnectChannel,
  getQuickConnectState,
  isSecurityAlertEvent,
  QUICK_CONNECT_EVENT_LABELS,
  QUICK_CONNECT_MODE_LABELS,
  QUICK_CONNECT_MODE_OPTIONS,
  QUICK_CONNECT_TTL_OPTIONS,
  qrSvgDataUri,
  refreshQuickConnectGroups,
  revokeQuickConnectChannel,
  setQuickConnectChannelKinds,
  setQuickConnectPause,
  type CreatedQuickConnectTicket,
  type QuickConnectChannel,
  type QuickConnectGroup,
  type QuickConnectMode,
  type QuickConnectState,
} from "@/lib/agent/quick-connect";
import { nhanKhopTuKhoa } from "@/lib/admin/shared/fold-for-search";
import { Button as AppButton } from "@/ui/button";

type BannerMessage = { tone: KitTone; text: string };
type GroupScope = "selected" | "all_report";

const DEFAULT_TICKET_TTL_SECONDS = 300;
const DEFAULT_CHANNEL_TTL_HOURS = 720;
const DEFAULT_DAILY_QUOTA = 100;

const CONNECT_EVENT_LABELS: Record<string, string> = {
  ...QUICK_CONNECT_EVENT_LABELS,
  zalo_messages_read: "Đọc lịch sử nhóm Zalo",
  zalo_read_denied: "Chặn đọc nhóm Zalo trái phép",
};

function errorText(err: unknown): string {
  return err instanceof Error ? err.message : "Đã xảy ra lỗi không xác định.";
}

function formatDateTime(iso: string | null): string {
  if (!iso) return "—";
  const parsed = Date.parse(iso);
  if (Number.isNaN(parsed)) return iso;
  return new Date(parsed).toLocaleString("vi-VN", {
    timeZone: "Asia/Ho_Chi_Minh",
    dateStyle: "short",
    timeStyle: "short",
  });
}

function formatCountdown(expiresAt: string, nowMs: number): { expired: boolean; text: string } {
  const remainingSec = Math.floor((Date.parse(expiresAt) - nowMs) / 1000);
  if (Number.isNaN(remainingSec) || remainingSec <= 0) {
    return { expired: true, text: "Đã hết hạn" };
  }
  const minutes = Math.floor(remainingSec / 60);
  const seconds = remainingSec % 60;
  return {
    expired: false,
    text: `${String(minutes).padStart(2, "0")}:${String(seconds).padStart(2, "0")}`,
  };
}

function formatTtlHours(hours: number): string {
  if (hours === 0) return "Tới khi thu hồi";
  if (hours === 24) return "24 giờ";
  if (hours % 24 === 0) return `${hours / 24} ngày`;
  return `${hours} giờ`;
}

function channelStatus(
  channel: QuickConnectChannel,
  nowMs: number,
): { active: boolean; label: string; tone: KitTone } {
  if (channel.revoked_at) {
    return { active: false, label: "Đã thu hồi", tone: "danger" };
  }
  if (channel.expires_at && Date.parse(channel.expires_at) <= nowMs) {
    return { active: false, label: "Đã hết hạn", tone: "neutral" };
  }
  return { active: true, label: "Đang hoạt động", tone: "success" };
}

async function copyText(value: string): Promise<boolean> {
  if (typeof navigator !== "undefined" && navigator.clipboard?.writeText) {
    try {
      await navigator.clipboard.writeText(value);
      return true;
    } catch {
      // Fall back to execCommand below when Clipboard API is blocked.
    }
  }
  if (typeof document === "undefined") return false;
  const textarea = document.createElement("textarea");
  textarea.value = value;
  textarea.setAttribute("readonly", "");
  textarea.style.position = "fixed";
  textarea.style.opacity = "0";
  document.body.appendChild(textarea);
  textarea.select();
  const ok = document.execCommand("copy");
  document.body.removeChild(textarea);
  return ok;
}

export function ConnectPage() {
  const [state, setState] = useState<QuickConnectState | null>(null);
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState("");
  const [banner, setBanner] = useState<BannerMessage | null>(null);
  const [origin, setOrigin] = useState("");
  const [nowMs, setNowMs] = useState(() => Date.now());

  // Form state for creating one-time pairing ticket
  const [channelName, setChannelName] = useState("");
  const [nameError, setNameError] = useState("");
  const [mode, setMode] = useState<QuickConnectMode>("zalo_only");
  const [groupScope, setGroupScope] = useState<GroupScope>("selected");
  const [selectedGroupIds, setSelectedGroupIds] = useState<string[]>([]);
  const [groupSearch, setGroupSearch] = useState("");
  const [groupError, setGroupError] = useState("");
  const [allowTagAll, setAllowTagAll] = useState(false);
  const [ttlHours, setTtlHours] = useState<number>(DEFAULT_CHANNEL_TTL_HOURS);
  const [dailyQuota, setDailyQuota] = useState<string>(String(DEFAULT_DAILY_QUOTA));
  const [quotaError, setQuotaError] = useState("");

  // Newly created one-time ticket (shown once right after creation)
  const [createdTicket, setCreatedTicket] = useState<CreatedQuickConnectTicket | null>(null);
  const [copiedKey, setCopiedKey] = useState<"" | "code" | "uri">("");
  const copyTimerRef = useRef<number | null>(null);

  const { confirm, confirmDialog } = useConfirmDialog();

  useEffect(() => {
    setOrigin(window.location.origin);
    return () => {
      if (copyTimerRef.current !== null) {
        window.clearTimeout(copyTimerRef.current);
      }
    };
  }, []);

  const loadState = useCallback(async (refreshGroups = false, silent = false) => {
    if (!silent) setBusy("refresh");
    try {
      const fresh = await getQuickConnectState(refreshGroups);
      setState(fresh);
      setBanner((prev) => (prev?.tone === "danger" ? null : prev));
    } catch (err) {
      setBanner({ tone: "danger", text: errorText(err) });
    } finally {
      setLoading(false);
      if (!silent) setBusy("");
    }
  }, []);

  useEffect(() => {
    void loadState(false, true);
  }, [loadState]);

  const hasTickingTimers =
    createdTicket !== null || (state !== null && state.tickets.length > 0);

  useEffect(() => {
    if (!hasTickingTimers) return;
    setNowMs(Date.now());
    const interval = window.setInterval(() => {
      setNowMs(Date.now());
    }, 1000);
    return () => window.clearInterval(interval);
  }, [hasTickingTimers]);

  const groupsById = useMemo(() => {
    const map = new Map<string, QuickConnectGroup>();
    for (const group of state?.groups ?? []) {
      map.set(group.thread_id, group);
    }
    return map;
  }, [state]);

  const filteredGroups = useMemo(() => {
    const list = state?.groups ?? [];
    if (!groupSearch.trim()) return list;
    return list.filter((group) =>
      nhanKhopTuKhoa(`${group.name} ${group.description} ${group.thread_id}`, groupSearch),
    );
  }, [state, groupSearch]);

  const reportEnabledCount = useMemo(
    () => (state?.groups ?? []).filter((group) => group.report_enabled).length,
    [state],
  );

  const usesZalo = mode !== "chat_only";

  function toggleGroup(threadId: string) {
    setGroupError("");
    setSelectedGroupIds((current) =>
      current.includes(threadId)
        ? current.filter((id) => id !== threadId)
        : [...current, threadId],
    );
  }

  async function handleSyncGroups() {
    setBusy("sync-groups");
    setBanner(null);
    try {
      const result = await refreshQuickConnectGroups();
      setState((current) =>
        current
          ? {
              ...current,
              groups: result.groups,
              zalo_online: result.zalo_online,
              zalo_error: result.zalo_error,
            }
          : current,
      );
      setBanner({
        tone: "success",
        text: `Đã đồng bộ ${result.groups.length} nhóm từ Zalo.`,
      });
    } catch (err) {
      setBanner({ tone: "danger", text: errorText(err) });
    } finally {
      setBusy("");
    }
  }

  async function handleTogglePause(nextPaused: boolean) {
    if (nextPaused) {
      const ok = await confirm({
        title: "Tạm dừng toàn bộ kênh ngoài?",
        message:
          "Mọi kênh đang kết nối qua /connect/v1 sẽ bị chặn ngay lập tức (không gửi Zalo và không gọi AI) cho tới khi bạn mở lại.",
        confirmLabel: "Tạm dừng ngay",
        tone: "danger",
      });
      if (!ok) return;
    }

    setBusy("pause");
    setBanner(null);
    try {
      const result = await setQuickConnectPause(nextPaused);
      setState((current) => (current ? { ...current, paused: result.paused } : current));
      setBanner({
        tone: result.paused ? "warning" : "success",
        text: result.paused
          ? "Đã bật tạm dừng khẩn cấp: toàn bộ kênh ngoài đang bị chặn."
          : "Đã mở lại toàn bộ kênh ngoài.",
      });
      await loadState(false, true);
    } catch (err) {
      setBanner({ tone: "danger", text: errorText(err) });
    } finally {
      setBusy("");
    }
  }

  async function handleCreateTicket(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const trimmedName = channelName.trim();
    const parsedQuota = Number.parseInt(dailyQuota, 10);

    let hasError = false;
    if (!trimmedName) {
      setNameError("Vui lòng nhập tên kênh (ví dụ: Bot công ty, Kế toán).");
      hasError = true;
    } else {
      setNameError("");
    }

    if (usesZalo && groupScope === "selected" && selectedGroupIds.length === 0) {
      setGroupError("Vui lòng chọn ít nhất một nhóm Zalo hoặc chuyển sang chế độ tất cả nhóm báo cáo.");
      hasError = true;
    } else {
      setGroupError("");
    }

    if (Number.isNaN(parsedQuota) || parsedQuota < 1 || parsedQuota > 100000) {
      setQuotaError("Hạn mức tin/ngày phải là số nguyên từ 1 đến 100.000.");
      hasError = true;
    } else {
      setQuotaError("");
    }

    if (hasError) return;

    setBusy("create-ticket");
    setBanner(null);
    try {
      const allReportGroups = usesZalo && groupScope === "all_report";
      const ticket = await createQuickConnectTicket({
        name: trimmedName,
        mode,
        all_report_groups: allReportGroups,
        allowed_group_ids: usesZalo && !allReportGroups ? selectedGroupIds : [],
        allow_tag_all: usesZalo ? allowTagAll : false,
        channel_ttl_hours: ttlHours,
        daily_quota: parsedQuota,
        ticket_ttl_seconds: DEFAULT_TICKET_TTL_SECONDS,
        base_url: window.location.origin,
      });
      setCreatedTicket(ticket);
      setNowMs(Date.now());
      setChannelName("");
      setBanner({
        tone: "success",
        text: `Đã tạo vé ghép nối 1 lần cho "${ticket.name}". Mã sẽ tự hủy sau 5 phút.`,
      });
      await loadState(false, true);
    } catch (err) {
      setBanner({ tone: "danger", text: errorText(err) });
    } finally {
      setBusy("");
    }
  }

  async function handleCancelTicket(ticketId: string, ticketName: string) {
    const ok = await confirm({
      title: "Hủy vé ghép nối này?",
      message: `Vé "${ticketName}" sẽ bị vô hiệu hóa ngay và không thể ghép nối được nữa.`,
      confirmLabel: "Hủy vé",
      tone: "danger",
    });
    if (!ok) return;

    setBusy(`cancel-${ticketId}`);
    setBanner(null);
    try {
      await cancelQuickConnectTicket(ticketId);
      setCreatedTicket((current) => (current?.id === ticketId ? null : current));
      setBanner({ tone: "success", text: `Đã hủy vé "${ticketName}".` });
      await loadState(false, true);
    } catch (err) {
      setBanner({ tone: "danger", text: errorText(err) });
    } finally {
      setBusy("");
    }
  }

  async function handleRevokeChannel(channel: QuickConnectChannel) {
    const ok = await confirm({
      title: "Thu hồi khóa kênh ngay?",
      message: `Kênh "${channel.name}" (${channel.key_preview}) sẽ bị ngắt quyền ngay lập tức và không thể gọi /connect/v1 nữa.`,
      confirmLabel: "Thu hồi ngay",
      tone: "danger",
    });
    if (!ok) return;

    setBusy(`revoke-${channel.id}`);
    setBanner(null);
    try {
      await revokeQuickConnectChannel(channel.id);
      setBanner({ tone: "warning", text: `Đã thu hồi kênh "${channel.name}".` });
      await loadState(false, true);
    } catch (err) {
      setBanner({ tone: "danger", text: errorText(err) });
    } finally {
      setBusy("");
    }
  }

  async function handleChannelKinds(
    channel: QuickConnectChannel,
    kinds: { allow_write: boolean; allow_send: boolean },
  ) {
    setBusy(`kinds-${channel.id}`);
    setBanner(null);
    try {
      const updated = await setQuickConnectChannelKinds(channel.id, kinds);
      setState((prev) =>
        prev
          ? { ...prev, channels: prev.channels.map((c) => (c.id === updated.id ? updated : c)) }
          : prev,
      );
      setBanner({ tone: "success", text: `Đã đổi quyền khóa "${channel.name}".` });
    } catch (err) {
      setBanner({ tone: "danger", text: errorText(err) });
    } finally {
      setBusy("");
    }
  }

  async function handleDeleteChannel(channel: QuickConnectChannel) {
    const ok = await confirm({
      title: "Xóa bản ghi kênh này?",
      message: `Kênh "${channel.name}" sẽ bị xóa khỏi danh sách quản lý. Thao tác không hoàn tác được.`,
      confirmLabel: "Xóa kênh",
      tone: "danger",
    });
    if (!ok) return;

    setBusy(`delete-${channel.id}`);
    setBanner(null);
    try {
      await deleteQuickConnectChannel(channel.id);
      setBanner({ tone: "success", text: `Đã xóa kênh "${channel.name}".` });
      await loadState(false, true);
    } catch (err) {
      setBanner({ tone: "danger", text: errorText(err) });
    } finally {
      setBusy("");
    }
  }

  async function handleCopy(key: "code" | "uri", value: string) {
    const ok = await copyText(value);
    if (!ok) {
      setBanner({
        tone: "warning",
        text: "Trình duyệt chặn sao chép tự động — vui lòng bôi đen và sao chép thủ công.",
      });
      return;
    }
    setCopiedKey(key);
    if (copyTimerRef.current !== null) window.clearTimeout(copyTimerRef.current);
    copyTimerRef.current = window.setTimeout(() => {
      setCopiedKey("");
    }, 2000);
  }

  function renderAllowedGroups(
    itemMode: QuickConnectMode,
    allReportGroups: boolean,
    allowedIds: readonly string[],
  ): string {
    if (itemMode === "chat_only") return "Không chạm Zalo";
    if (allReportGroups) return "Tất cả nhóm báo cáo";
    if (allowedIds.length === 0) return "Chưa chọn nhóm";
    const names = allowedIds.map((id) => groupsById.get(id)?.name ?? id);
    if (names.length <= 2) return `${allowedIds.length} nhóm: ${names.join(", ")}`;
    return `${allowedIds.length} nhóm: ${names.slice(0, 2).join(", ")} +${names.length - 2}`;
  }

  const createdCountdown = createdTicket
    ? formatCountdown(createdTicket.expires_at, nowMs)
    : null;
  const displayOrigin = origin || "https://<ten-mien-cua-ban>";

  return (
    <div className="space-y-4">
      <PageHeader
        title="Kết nối nhanh"
        subtitle="Cấp mã QR và mã ghép nối 1 lần cho hệ thống ngoài gọi /connect/v1 tách biệt hoàn toàn với phiên quản trị."
        aside={
          <div className="flex flex-wrap items-center gap-2">
            {state && (
              <Badge tone={state.zalo_online ? "success" : "danger"}>
                {state.zalo_online ? "Zalo đang kết nối" : "Zalo ngoại tuyến"}
              </Badge>
            )}
            <Button
              variant="secondary"
              busy={busy === "refresh"}
              onClick={() => void loadState(false)}
            >
              Làm mới
            </Button>
            {state && !state.paused && (
              <AppButton
                variant="danger-solid"
                disabled={busy === "pause"}
                aria-busy={busy === "pause" || undefined}
                onClick={() => void handleTogglePause(true)}
              >
                {busy === "pause" ? "Đang tạm dừng…" : "Tạm dừng toàn bộ kênh ngoài"}
              </AppButton>
            )}
          </div>
        }
      />

      {state?.paused && (
        <Notice tone="danger">
          <div className="flex flex-wrap items-center justify-between gap-3">
            <div className="min-w-0">
              <p className="font-semibold">
                Đang tạm dừng toàn bộ kênh ngoài (chế độ khẩn cấp).
              </p>
              <p className="mt-0.5 text-small">
                Tất cả yêu cầu gửi báo cáo Zalo và hỏi đáp AI qua khóa kênh ngoài đang bị từ chối.
              </p>
            </div>
            <Button
              variant="primary"
              busy={busy === "pause"}
              onClick={() => void handleTogglePause(false)}
            >
              Mở lại kênh ngoài
            </Button>
          </div>
        </Notice>
      )}

      {state?.zalo_error && (
        <Notice tone="warning">
          Cảnh báo kết nối Zalo: {state.zalo_error}
        </Notice>
      )}

      {banner && <Notice tone={banner.tone}>{banner.text}</Notice>}

      {/* Khung vé vừa tạo — chỉ hiện mã gốc/QR một lần ngay sau khi tạo */}
      {createdTicket && createdCountdown && (
        <Card
          title={`Vé ghép nối 1 lần: ${createdTicket.name}`}
          aside={
            <div className="flex flex-wrap items-center gap-2">
              <Badge tone={createdCountdown.expired ? "danger" : "warning"}>
                {createdCountdown.expired
                  ? "Đã hết hạn"
                  : `Tự hủy sau ${createdCountdown.text}`}
              </Badge>
              <Button variant="ghost" onClick={() => setCreatedTicket(null)}>
                Đóng khung vé
              </Button>
            </div>
          }
        >
          <div className="space-y-4">
            <Notice tone={createdCountdown.expired ? "danger" : "warning"}>
              Mã QR và Mã ID ghép nối này chỉ hiển thị <b>một lần duy nhất</b> và dùng được đúng
              1 lần. Nếu đóng lại hoặc hết hạn, vui lòng tạo vé mới.
            </Notice>

            <div className="grid gap-4 md:grid-cols-[auto_1fr]">
              <div className="flex flex-col items-center justify-center">
                <div className="rounded-card border border-line bg-white p-3 shadow-card">
                  <img
                    src={qrSvgDataUri(createdTicket.qr_svg)}
                    alt={`Mã QR ghép nối cho kênh ${createdTicket.name}`}
                    className="h-48 w-48 object-contain"
                  />
                </div>
                <p className="mt-2 text-label text-ink-soft">
                  {createdCountdown.expired
                    ? "Vé đã hết hạn"
                    : `Còn hiệu lực: ${createdCountdown.text}`}
                </p>
              </div>

              <div className="min-w-0 space-y-3">
                <div className="rounded-tile border border-line bg-tile/50 p-3">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <span className="text-label font-semibold text-ink-soft">
                      Mã ID ghép nối 1 lần
                    </span>
                    <Button
                      variant="secondary"
                      onClick={() => void handleCopy("code", createdTicket.code)}
                    >
                      {copiedKey === "code" ? "Đã sao chép" : "Sao chép Mã ID"}
                    </Button>
                  </div>
                  <p className="mt-1.5 break-all font-mono text-body-lg font-semibold text-heading">
                    {createdTicket.code}
                  </p>
                </div>

                <div className="rounded-tile border border-line bg-tile/50 p-3">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <span className="text-label font-semibold text-ink-soft">Link ghép nối</span>
                    <Button
                      variant="secondary"
                      onClick={() => void handleCopy("uri", createdTicket.pair_uri)}
                    >
                      {copiedKey === "uri" ? "Đã sao chép" : "Sao chép Link"}
                    </Button>
                  </div>
                  <p className="mt-1.5 break-all font-mono text-small text-ink">
                    {createdTicket.pair_uri}
                  </p>
                </div>

                <div className="rounded-tile border border-info-line bg-info-soft p-3 text-small text-ink">
                  <p className="font-semibold text-heading">
                    Hướng dẫn 2 bước cho hệ thống/người nhận:
                  </p>
                  <ol className="mt-1.5 list-decimal space-y-1 pl-5">
                    <li>
                      Gọi{" "}
                      <code className="rounded bg-surface px-1.5 py-0.5 font-mono text-label">
                        POST {displayOrigin}/connect/v1/pair/claim
                      </code>{" "}
                      với JSON{" "}
                      <code className="rounded bg-surface px-1.5 py-0.5 font-mono text-label">
                        {`{"code": "${createdTicket.code}"}`}
                      </code>{" "}
                      để đổi lấy khóa riêng{" "}
                      <code className="rounded bg-surface px-1.5 py-0.5 font-mono text-label">
                        cnb_ch_...
                      </code>
                      .
                    </li>
                    <li>
                      Gửi header{" "}
                      <code className="rounded bg-surface px-1.5 py-0.5 font-mono text-label">
                        Authorization: Bearer cnb_ch_...
                      </code>{" "}
                      khi gọi{" "}
                      <code className="rounded bg-surface px-1.5 py-0.5 font-mono text-label">
                        /connect/v1/zalo/send
                      </code>
                      ,{" "}
                      <code className="rounded bg-surface px-1.5 py-0.5 font-mono text-label">
                        /connect/v1/chat
                      </code>{" "}
                      hoặc đọc lịch sử tin nhắn nhóm qua{" "}
                      <code className="rounded bg-surface px-1.5 py-0.5 font-mono text-label">
                        GET {displayOrigin}/connect/v1/zalo/messages?thread_id=...&amp;limit=50&amp;sender=...
                      </code>
                      . Tra danh mục hàm Zalo qua{" "}
                      <code className="rounded bg-surface px-1.5 py-0.5 font-mono text-label">
                        GET /connect/v1/zalo/capabilities
                      </code>{" "}
                      và gọi hàm theo tên qua{" "}
                      <code className="rounded bg-surface px-1.5 py-0.5 font-mono text-label">
                        POST /connect/v1/zalo/call
                      </code>{" "}
                      (khóa mới chỉ đọc; bật Sửa/Gửi ở danh sách kênh bên dưới).
                    </li>
                  </ol>
                </div>
              </div>
            </div>
          </div>
        </Card>
      )}

      {/* Form tạo mã QR & ID ghép nối 1 lần */}
      <Card title="Tạo mã QR & ID ghép nối 1 lần">
        <p className="mb-4 text-small text-ink-soft">
          Mỗi vé chỉ có hiệu lực 5 phút và chỉ đổi được 1 khóa kênh riêng biệt.
        </p>
        <form onSubmit={(e) => void handleCreateTicket(e)} className="space-y-5">
          <div className="grid gap-4 md:grid-cols-2">
            <Field
              label="Tên kênh"
              hint="Đặt tên rõ theo nơi sử dụng để dễ kiểm soát và thu hồi."
              error={nameError}
            >
              <Input
                value={channelName}
                maxLength={80}
                placeholder="VD: Bot công ty, Kế toán, Báo cáo trực ban"
                onChange={(e) => {
                  setChannelName(e.target.value);
                  if (nameError) setNameError("");
                }}
              />
            </Field>

            <div className="grid gap-4 sm:grid-cols-2">
              <Field label="Thời hạn khóa kênh">
                <Select
                  value={String(ttlHours)}
                  onChange={(e) => setTtlHours(Number.parseInt(e.target.value, 10))}
                  options={QUICK_CONNECT_TTL_OPTIONS.map((opt) => ({
                    value: String(opt.value),
                    label: opt.label,
                  }))}
                />
              </Field>

              <Field label="Hạn mức tin/ngày" error={quotaError}>
                <Input
                  type="number"
                  inputMode="numeric"
                  min={1}
                  max={100000}
                  value={dailyQuota}
                  onChange={(e) => {
                    setDailyQuota(e.target.value);
                    if (quotaError) setQuotaError("");
                  }}
                />
              </Field>
            </div>
          </div>

          <fieldset className="space-y-2">
            <legend className="text-label font-semibold text-ink-soft">Quyền truy cập</legend>
            <div className="grid gap-2.5 md:grid-cols-3">
              {QUICK_CONNECT_MODE_OPTIONS.map((option) => {
                const active = mode === option.value;
                return (
                  <label
                    key={option.value}
                    className={`flex cursor-pointer items-start gap-2.5 rounded-tile border p-3 transition-colors ${
                      active
                        ? "border-brand-500 bg-brand-50"
                        : "border-line bg-surface hover:bg-tile/50"
                    }`}
                  >
                    <input
                      type="radio"
                      name="quick-connect-mode"
                      value={option.value}
                      checked={active}
                      onChange={() => {
                        setMode(option.value);
                        setGroupError("");
                      }}
                      className="mt-1 h-4 w-4 accent-brand-500"
                    />
                    <span className="min-w-0">
                      <span className="block text-body font-semibold text-ink">
                        {option.label}
                      </span>
                      <span className="mt-0.5 block text-label text-ink-soft">
                        {option.description}
                      </span>
                    </span>
                  </label>
                );
              })}
            </div>
          </fieldset>

          {usesZalo && (
            <div className="space-y-3 rounded-tile border border-line bg-tile/30 p-4">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div>
                  <h3 className="text-body font-semibold text-ink">Phạm vi nhóm Zalo</h3>
                  <p className="text-label text-ink-soft">
                    Giới hạn chính xác các nhóm Zalo mà kênh ngoài này được phép gửi tin.
                  </p>
                </div>
                <Button
                  variant="secondary"
                  busy={busy === "sync-groups"}
                  onClick={() => void handleSyncGroups()}
                >
                  Đồng bộ lại nhóm từ Zalo
                </Button>
              </div>

              <div className="grid gap-2.5 sm:grid-cols-2">
                <label
                  className={`flex cursor-pointer items-start gap-2.5 rounded-tile border p-3 transition-colors ${
                    groupScope === "selected"
                      ? "border-brand-500 bg-surface"
                      : "border-line bg-surface/60 hover:bg-surface"
                  }`}
                >
                  <input
                    type="radio"
                    name="quick-connect-group-scope"
                    checked={groupScope === "selected"}
                    onChange={() => {
                      setGroupScope("selected");
                      setGroupError("");
                    }}
                    className="mt-1 h-4 w-4 accent-brand-500"
                  />
                  <span className="min-w-0">
                    <span className="block text-body font-semibold text-ink">
                      Chỉ các nhóm được tick chọn
                    </span>
                    <span className="block text-label text-ink-soft">
                      Mặc định an toàn — khóa chặt theo danh sách nhóm bên dưới.
                    </span>
                  </span>
                </label>

                <label
                  className={`flex cursor-pointer items-start gap-2.5 rounded-tile border p-3 transition-colors ${
                    groupScope === "all_report"
                      ? "border-brand-500 bg-surface"
                      : "border-line bg-surface/60 hover:bg-surface"
                  }`}
                >
                  <input
                    type="radio"
                    name="quick-connect-group-scope"
                    checked={groupScope === "all_report"}
                    onChange={() => {
                      setGroupScope("all_report");
                      setGroupError("");
                    }}
                    className="mt-1 h-4 w-4 accent-brand-500"
                  />
                  <span className="min-w-0">
                    <span className="block text-body font-semibold text-ink">
                      Tất cả nhóm đang bật Nhận báo cáo AI
                    </span>
                    <span className="block text-label text-ink-soft">
                      Hiện có {reportEnabledCount} nhóm đang bật cờ Nhận báo cáo AI.
                    </span>
                  </span>
                </label>
              </div>

              {groupScope === "selected" && (
                <div className="space-y-2.5">
                  <div className="flex flex-wrap items-center gap-2">
                    <div className="min-w-0 flex-1">
                      <Input
                        value={groupSearch}
                        placeholder="Tìm nhóm Zalo (hỗ trợ gõ không dấu)..."
                        aria-label="Tìm nhóm Zalo"
                        onChange={(e) => setGroupSearch(e.target.value)}
                      />
                    </div>
                    <span className="text-label font-medium text-ink-soft">
                      Đã chọn {selectedGroupIds.length}/{(state?.groups ?? []).length} nhóm
                    </span>
                    {selectedGroupIds.length > 0 && (
                      <Button variant="ghost" onClick={() => setSelectedGroupIds([])}>
                        Bỏ chọn tất cả
                      </Button>
                    )}
                  </div>

                  {loading && !state ? (
                    <p className="py-4 text-center text-small text-ink-soft">
                      Đang tải danh sách nhóm Zalo…
                    </p>
                  ) : filteredGroups.length === 0 ? (
                    <Empty>
                      {(state?.groups ?? []).length === 0
                        ? "Chưa có nhóm Zalo nào. Hãy bấm 'Đồng bộ lại nhóm từ Zalo' sau khi kết nối Zalo."
                        : "Không có nhóm nào khớp từ khóa tìm kiếm."}
                    </Empty>
                  ) : (
                    <ul className="max-h-64 divide-y divide-line overflow-y-auto rounded-tile border border-line bg-surface">
                      {filteredGroups.map((group) => {
                        const checked = selectedGroupIds.includes(group.thread_id);
                        return (
                          <li key={`${group.account_id}:${group.thread_id}`}>
                            <label className="flex cursor-pointer items-start gap-3 px-3 py-2.5 hover:bg-row-hover">
                              <input
                                type="checkbox"
                                checked={checked}
                                onChange={() => toggleGroup(group.thread_id)}
                                className="mt-1 h-4 w-4 shrink-0 accent-brand-500"
                              />
                              <span className="min-w-0 flex-1">
                                <span className="flex flex-wrap items-center gap-2">
                                  <span className="font-medium text-ink">{group.name}</span>
                                  {group.report_enabled && (
                                    <Badge tone="success">Bật báo cáo AI</Badge>
                                  )}
                                  {!group.running && (
                                    <Badge tone="neutral">Zalo đang dừng</Badge>
                                  )}
                                </span>
                                {group.description && (
                                  <span className="mt-0.5 block text-label text-ink-soft">
                                    {group.description}
                                  </span>
                                )}
                                <span className="mt-0.5 block font-mono text-micro text-ink-soft">
                                  ID nhóm: {group.thread_id} · Tài khoản: {group.account_id}
                                </span>
                              </span>
                            </label>
                          </li>
                        );
                      })}
                    </ul>
                  )}

                  {groupError && (
                    <p role="alert" className="text-label text-danger">
                      {groupError}
                    </p>
                  )}
                </div>
              )}

              <label className="flex cursor-pointer items-start gap-2.5 rounded-tile border border-line bg-surface p-3">
                <input
                  type="checkbox"
                  checked={allowTagAll}
                  onChange={(e) => setAllowTagAll(e.target.checked)}
                  className="mt-0.5 h-4 w-4 shrink-0 accent-brand-500"
                />
                <span className="min-w-0">
                  <span className="block text-body font-medium text-ink">
                    Cho phép gắn thẻ @All
                  </span>
                  <span className="block text-label text-ink-soft">
                    Mặc định TẮT để tránh làm phiền cả nhóm khi có báo cáo tự động.
                  </span>
                </span>
              </label>
            </div>
          )}

          <div className="flex flex-wrap items-center gap-3">
            <Button type="submit" busy={busy === "create-ticket"}>
              Tạo QR & Mã ghép nối 1 lần
            </Button>
            <span className="text-label text-ink-soft">
              Vé ghép nối tự hủy sau 5 phút nếu không có thiết bị nhận.
            </span>
          </div>
        </form>
      </Card>

      {/* Vé đang chờ ghép nối */}
      <Card
        title="Vé đang chờ ghép nối"
        aside={
          state && state.tickets.length > 0 ? (
            <Badge tone="info">{state.tickets.length} vé</Badge>
          ) : undefined
        }
      >
        {loading && !state ? (
          <Empty>Đang tải danh sách vé…</Empty>
        ) : !state || state.tickets.length === 0 ? (
          <Empty>Không có vé nào đang chờ ghép nối.</Empty>
        ) : (
          <ul className="divide-y divide-line">
            {state.tickets.map((ticket) => {
              const countdown = formatCountdown(ticket.expires_at, nowMs);
              return (
                <li
                  key={ticket.id}
                  className="flex flex-wrap items-start justify-between gap-3 py-3 first:pt-0 last:pb-0"
                >
                  <div className="min-w-0 space-y-1">
                    <div className="flex flex-wrap items-center gap-2">
                      <span className="font-semibold text-ink">{ticket.name}</span>
                      <Badge tone={countdown.expired ? "danger" : "warning"}>
                        {countdown.expired ? "Đã hết hạn" : `Còn ${countdown.text}`}
                      </Badge>
                      <Badge tone="neutral">{QUICK_CONNECT_MODE_LABELS[ticket.mode]}</Badge>
                      <Badge tone={ticket.allow_tag_all ? "warning" : "neutral"}>
                        {ticket.allow_tag_all ? "@All: Cho phép" : "@All: Tắt"}
                      </Badge>
                    </div>
                    <p className="text-small text-ink-soft">
                      Nhóm: {renderAllowedGroups(ticket.mode, ticket.all_report_groups, ticket.allowed_group_ids)}
                    </p>
                    <p className="text-label text-ink-soft">
                      Thời hạn khóa: {formatTtlHours(ticket.channel_ttl_hours)} · Hạn mức:{" "}
                      {ticket.daily_quota} tin/ngày · Tạo lúc {formatDateTime(ticket.created_at)}
                    </p>
                  </div>
                  <Button
                    variant="danger"
                    busy={busy === `cancel-${ticket.id}`}
                    onClick={() => void handleCancelTicket(ticket.id, ticket.name)}
                  >
                    Hủy vé
                  </Button>
                </li>
              );
            })}
          </ul>
        )}
      </Card>

      {/* Các kênh đã kết nối */}
      <Card
        title="Các kênh đã kết nối"
        aside={
          state && state.channels.length > 0 ? (
            <Badge tone="neutral">{state.channels.length} kênh</Badge>
          ) : undefined
        }
      >
        {loading && !state ? (
          <Empty>Đang tải danh sách kênh…</Empty>
        ) : !state || state.channels.length === 0 ? (
          <Empty>Chưa có kênh ngoài nào kết nối.</Empty>
        ) : (
          <div className="space-y-3">
            {state.channels.map((channel) => {
              const status = channelStatus(channel, nowMs);
              return (
                <div
                  key={channel.id}
                  className="rounded-tile border border-line bg-surface p-3.5"
                >
                  <div className="flex flex-wrap items-start justify-between gap-3">
                    <div className="min-w-0 space-y-1.5">
                      <div className="flex flex-wrap items-center gap-2">
                        <span className="text-body-lg font-semibold text-heading">
                          {channel.name}
                        </span>
                        <Badge tone={status.tone}>{status.label}</Badge>
                        <code className="rounded bg-tile px-2 py-0.5 font-mono text-label text-ink">
                          {channel.key_preview}
                        </code>
                        <Badge tone={channel.allow_tag_all ? "warning" : "neutral"}>
                          {channel.allow_tag_all ? "@All: Cho phép" : "@All: Tắt"}
                        </Badge>
                      </div>

                      <div className="grid gap-x-6 gap-y-1 text-small text-ink-soft sm:grid-cols-2 lg:grid-cols-3">
                        <p>
                          <span className="font-medium text-ink">Chế độ:</span>{" "}
                          {QUICK_CONNECT_MODE_LABELS[channel.mode]}
                        </p>
                        <p>
                          <span className="font-medium text-ink">Nhóm:</span>{" "}
                          {renderAllowedGroups(
                            channel.mode,
                            channel.all_report_groups,
                            channel.allowed_group_ids,
                          )}
                        </p>
                        <p>
                          <span className="font-medium text-ink">Lưu lượng:</span>{" "}
                          {channel.daily_sends}/{channel.daily_quota} tin hôm nay · Tổng{" "}
                          {channel.total_sends} ({channel.rate_per_minute}/phút)
                        </p>
                        <p>
                          <span className="font-medium text-ink">Hạn khóa:</span>{" "}
                          {channel.expires_at
                            ? formatDateTime(channel.expires_at)
                            : "Tới khi thu hồi"}
                        </p>
                        <p>
                          <span className="font-medium text-ink">Dùng gần nhất:</span>{" "}
                          {formatDateTime(channel.last_used_at)}
                        </p>
                        <p>
                          <span className="font-medium text-ink">IP gần nhất:</span>{" "}
                          <span className="font-mono text-label">
                            {channel.last_ip ?? "Chưa sử dụng"}
                          </span>
                        </p>
                      </div>

                      <div className="flex flex-wrap items-center gap-x-4 gap-y-1 text-small text-ink-soft">
                        <span>
                          <span className="font-medium text-ink">Quyền:</span>{" "}
                          {["Đọc", channel.allow_write && "Sửa", channel.allow_send && "Gửi"]
                            .filter(Boolean)
                            .join(" · ")}
                        </span>
                        {(
                          [
                            { label: "Đọc", checked: true, locked: true, next: null },
                            {
                              label: "Sửa",
                              checked: channel.allow_write,
                              locked: false,
                              next: { allow_write: !channel.allow_write, allow_send: channel.allow_send },
                            },
                            {
                              label: "Gửi",
                              checked: channel.allow_send,
                              locked: false,
                              next: { allow_write: channel.allow_write, allow_send: !channel.allow_send },
                            },
                          ] as const
                        ).map((opt) => (
                          <label key={opt.label} className="inline-flex items-center gap-1.5">
                            <input
                              type="checkbox"
                              checked={opt.checked}
                              disabled={opt.locked || !status.active || busy !== ""}
                              onChange={() => {
                                if (opt.next) void handleChannelKinds(channel, opt.next);
                              }}
                              className="h-4 w-4 shrink-0 accent-brand-500"
                            />
                            {opt.label}
                          </label>
                        ))}
                      </div>
                      {!channel.all_report_groups && (
                        <p className="text-label text-ink-soft">
                          Khóa giới hạn nhóm không dùng được lệnh gọi hàm Zalo tổng quát
                        </p>
                      )}

                      {channel.revoked_at && (
                        <p className="text-label text-danger">
                          Thu hồi lúc {formatDateTime(channel.revoked_at)}
                        </p>
                      )}
                    </div>

                    <div className="flex shrink-0 flex-wrap items-center gap-2">
                      {status.active ? (
                        <Button
                          variant="danger"
                          busy={busy === `revoke-${channel.id}`}
                          onClick={() => void handleRevokeChannel(channel)}
                        >
                          Thu hồi ngay
                        </Button>
                      ) : (
                        <Button
                          variant="secondary"
                          busy={busy === `delete-${channel.id}`}
                          onClick={() => void handleDeleteChannel(channel)}
                        >
                          Xóa
                        </Button>
                      )}
                    </div>
                  </div>
                </div>
              );
            })}
          </div>
        )}
      </Card>

      {/* Nhật ký bảo mật gần đây */}
      <Card
        title="Nhật ký bảo mật gần đây"
        aside={
          state && state.events.length > 0 ? (
            <Badge tone="neutral">{state.events.length} sự kiện</Badge>
          ) : undefined
        }
      >
        {loading && !state ? (
          <Empty>Đang tải nhật ký bảo mật…</Empty>
        ) : !state || state.events.length === 0 ? (
          <Empty>Chưa có sự kiện bảo mật nào.</Empty>
        ) : (
          <ul className="space-y-2">
            {state.events.map((ev) => {
              const alert = isSecurityAlertEvent(ev.kind) || ev.kind === "zalo_read_denied";
              const kindLabel = CONNECT_EVENT_LABELS[ev.kind] ?? ev.kind;
              return (
                <li
                  key={ev.id}
                  className={`rounded-tile border px-3.5 py-2.5 ${
                    alert
                      ? "border-danger-line bg-danger-soft"
                      : "border-line bg-surface"
                  }`}
                >
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div className="flex flex-wrap items-center gap-2">
                      <Badge tone={alert ? "danger" : "neutral"}>{kindLabel}</Badge>
                      {alert && <Badge tone="danger">Cảnh báo bảo mật</Badge>}
                      {ev.label && <span className="font-medium text-ink">{ev.label}</span>}
                    </div>
                    <div className="flex flex-wrap items-center gap-2 text-label text-ink-soft">
                      {ev.ip && <span className="font-mono">{ev.ip}</span>}
                      <span>{formatDateTime(ev.at)}</span>
                    </div>
                  </div>
                  {ev.detail && (
                    <p
                      className={`mt-1 text-small ${
                        alert ? "font-medium text-danger" : "text-ink-soft"
                      }`}
                    >
                      {ev.detail}
                    </p>
                  )}
                </li>
              );
            })}
          </ul>
        )}
      </Card>

      {confirmDialog}
    </div>
  );
}
