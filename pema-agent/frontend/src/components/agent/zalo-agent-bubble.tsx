// Bong bóng nổi Trợ lý Zalo Agent hiển thị trên mọi màn CRM (ẩn ở `/admin/agent/*`) cho tài khoản có quyền
// `admin.agents`. Dùng cùng contract `/v1/chat` + polling 202 `/v1/ingress/<id>` như `chat-page.tsx`, hỗ trợ 3 vai
// Trưởng nhóm (`sub_channel: "lead"`, kênh `http-lead`, mặc định), Điều hành (`sub_channel: "ops"`, kênh `http-ops`)
// và Lễ tân (không gửi `sub_channel`), kèm danh sách nháp chờ duyệt (`SendGuardDraftList`) khi không chọn Lễ tân
// (tuyệt đối không tự duyệt thay người dùng), gợi ý thao tác nhanh theo ngữ cảnh màn CRM hiện tại và tùy chọn đính kèm
// ngữ cảnh màn hình khi gửi lên `/v1/chat`.
import { type FormEvent, useEffect, useMemo, useRef, useState } from "react";

import { Badge, Button } from "@/components/agent/plugin-kit";
import { SendGuardDraftList, usePendingDrafts } from "@/components/agent/send-guard-drafts";
import { ApiError, agentApi } from "@/lib/agent/api";
import { Link } from "@/lib/link";
import { usePathname } from "@/lib/navigation";
import { cx } from "@/ui/classnames";
import { FIELD_CONTROL_CLASS } from "@/ui/field";
import { IconChat, IconSettings } from "@/ui/icons";

type Staff = "truong_nhom" | "dieu_hanh" | "le_tan";

/** `truong_nhom` gửi `sub_channel: "lead"` (mặc định); `dieu_hanh` gửi `sub_channel: "ops"`; `le_tan` không gửi `sub_channel`. */
const SUB_CHANNEL: Record<Staff, string | undefined> = {
  truong_nhom: "lead",
  dieu_hanh: "ops",
  le_tan: undefined,
};

const STAFF_OPTIONS: readonly { id: Staff; label: string }[] = [
  { id: "truong_nhom", label: "Trưởng nhóm" },
  { id: "dieu_hanh", label: "Điều hành" },
  { id: "le_tan", label: "Lễ tân" },
];

interface QuickChip {
  label: string;
  prompt: string;
}

interface CrmScreenContext {
  label: string;
  chips: readonly QuickChip[];
}

const DEFAULT_CHIPS: readonly QuickChip[] = [
  {
    label: "Tóm tắt gửi điều hành",
    prompt: "Tóm tắt các đầu việc cần ưu tiên hôm nay để gửi nhóm Zalo điều hành.",
  },
  {
    label: "Tra Kho tri thức",
    prompt: "Tra cứu quy trình, dịch vụ hoặc phác đồ liên quan trong Kho tri thức.",
  },
];

function isUnder(pathname: string, base: string): boolean {
  return pathname === base || pathname.startsWith(`${base}/`);
}

function resolveCrmContext(pathname: string): CrmScreenContext {
  if (isUnder(pathname, "/today")) {
    return {
      label: "Hôm nay",
      chips: [
        {
          label: "Nhắc khách đến khám",
          prompt: "Soạn tin Zalo nhắc khách hàng đến khám đúng giờ hẹn hôm nay.",
        },
        {
          label: "Kiểm tra nhóm Zalo",
          prompt: "Kiểm tra tin nhắn mới trong nhóm Zalo nội bộ hôm nay và tóm tắt việc cần xử lý.",
        },
      ],
    };
  }
  if (isUnder(pathname, "/schedule")) {
    return {
      label: "Điều phối lịch",
      chips: [
        {
          label: "Xác nhận / đổi lịch Zalo",
          prompt: "Soạn tin Zalo xác nhận hoặc thông báo đổi lịch hẹn cho khách hàng.",
        },
        {
          label: "Báo ca trực nhóm nội bộ",
          prompt: "Soạn tin báo lịch khám và ca trực cập nhật gửi nhóm Zalo điều hành nội bộ.",
        },
      ],
    };
  }
  if (isUnder(pathname, "/patients")) {
    const isDetail = pathname.length > "/patients".length;
    return {
      label: isDetail ? "Hồ sơ bệnh nhân" : "Tìm bệnh nhân",
      chips: [
        {
          label: "Chăm sóc sau thủ thuật",
          prompt: "Soạn tin Zalo hướng dẫn chăm sóc sau thủ thuật cho bệnh nhân đang xem.",
        },
        {
          label: "Tra phác đồ Kho tri thức",
          prompt: "Tra cứu phác đồ và lưu ý chăm sóc trong Kho tri thức cho bệnh nhân này.",
        },
      ],
    };
  }
  if (isUnder(pathname, "/cashier") || isUnder(pathname, "/orders")) {
    const label = isUnder(pathname, "/orders") ? "Đơn hàng" : "Thu ngân";
    return {
      label,
      chips: [
        {
          label: "Xác nhận đơn qua Zalo",
          prompt: "Soạn tin Zalo xác nhận đơn hàng và thông tin thanh toán cho khách hàng.",
        },
        {
          label: "Hướng dẫn dùng sản phẩm",
          prompt: "Soạn tin Zalo hướng dẫn cách dùng sản phẩm theo đơn hàng này cho khách hàng.",
        },
      ],
    };
  }
  if (isUnder(pathname, "/finance")) {
    return {
      label: "Tài chính & tiền thủ thuật",
      chips: [
        {
          label: "Báo cáo gửi điều hành",
          prompt: "Soạn báo cáo tổng kết tài chính ngắn gọn gửi nhóm Zalo điều hành.",
        },
        {
          label: "Nhắc đối soát cuối ngày",
          prompt: "Soạn tin nhắc đối soát thu chi và tiền thủ thuật cuối ngày gửi nhóm nội bộ.",
        },
      ],
    };
  }
  if (isUnder(pathname, "/crm")) {
    return {
      label: "Vòng đời khách hàng",
      chips: [
        {
          label: "Kịch bản chăm sóc lại",
          prompt: "Soạn kịch bản tin nhắn Zalo chăm sóc lại nhóm khách hàng cần theo dõi.",
        },
        {
          label: "Nhắc tái khám định kỳ",
          prompt: "Soạn mẫu tin Zalo hỏi thăm và mời khách hàng đặt lịch tái khám định kỳ.",
        },
      ],
    };
  }
  // Trợ lý không đọc được dữ liệu PemaHub, không gửi tin và không duyệt đơn thuốc: gợi ý chỉ nhờ soạn nháp hoặc tra cứu.
  if (isUnder(pathname, "/hub")) {
    if (isUnder(pathname, "/hub/inbox")) {
      return {
        label: "Hộp thư đa kênh",
        chips: [
          {
            label: "Soạn nháp trả lời khách",
            prompt: "Soạn nháp câu trả lời lịch sự cho tin nhắn khách hàng tôi dán dưới đây để tôi xem lại trước khi gửi: ",
          },
          {
            label: "Tra thông tin dịch vụ",
            prompt: "Tra Kho tri thức về dịch vụ khách đang hỏi và tóm tắt các ý chính để tôi trả lời khách.",
          },
        ],
      };
    }
    if (isUnder(pathname, "/hub/channels")) {
      return {
        label: "Kết nối kênh",
        chips: [
          {
            label: "Soạn lời chào kênh mới",
            prompt: "Soạn nháp lời chào ngắn gọn cho khách nhắn tin lần đầu qua kênh mới kết nối của phòng khám.",
          },
          {
            label: "Tra quy trình trực kênh",
            prompt: "Tra Kho tri thức về quy trình tiếp nhận và trả lời khách trên các kênh chat.",
          },
        ],
      };
    }
    if (isUnder(pathname, "/hub/shipping")) {
      return {
        label: "Vận chuyển & COD",
        chips: [
          {
            label: "Soạn tin báo vận đơn",
            prompt: "Soạn nháp tin báo khách đơn hàng đã giao cho GHTK, chừa chỗ trống cho mã vận đơn và tiền COD.",
          },
          {
            label: "Soạn tin giao chưa được",
            prompt: "Soạn nháp tin hỏi lại địa chỉ và giờ nhận hàng khi GHTK giao chưa thành công.",
          },
        ],
      };
    }
    if (isUnder(pathname, "/hub/prescriptions")) {
      return {
        label: "Đơn thuốc Quốc gia",
        chips: [
          {
            label: "Tra quy định đơn thuốc",
            prompt: "Tra Kho tri thức về quy trình và các thông tin bắt buộc khi lập đơn thuốc để tôi tự đối chiếu.",
          },
          {
            label: "Soạn lời nhắc dùng thuốc",
            prompt: "Soạn nháp lời nhắc khách dùng thuốc đúng theo đơn bác sĩ đã duyệt, không thêm thuốc hay liều dùng.",
          },
        ],
      };
    }
    if (isUnder(pathname, "/hub/misa")) {
      return {
        label: "Kế toán MISA",
        chips: [
          {
            label: "Checklist đối soát MISA",
            prompt: "Soạn checklist đối soát chứng từ thu chi giữa CRM và MISA cuối ngày cho kế toán.",
          },
          {
            label: "Soạn tin nhắc chứng từ",
            prompt: "Soạn nháp tin nhắc bộ phận liên quan bổ sung chứng từ còn thiếu trước khi hạch toán MISA.",
          },
        ],
      };
    }
    return { label: "Kênh & Liên thông", chips: DEFAULT_CHIPS };
  }
  if (isUnder(pathname, "/dashboard")) {
    return { label: "Tổng quan", chips: DEFAULT_CHIPS };
  }
  if (isUnder(pathname, "/studio")) return { label: "Ảnh trước / sau", chips: DEFAULT_CHIPS };
  if (isUnder(pathname, "/resources")) return { label: "Bác sĩ & phòng", chips: DEFAULT_CHIPS };
  if (isUnder(pathname, "/services")) return { label: "Dịch vụ", chips: DEFAULT_CHIPS };
  if (isUnder(pathname, "/ask")) return { label: "Hỏi Pema", chips: DEFAULT_CHIPS };
  if (isUnder(pathname, "/guide")) return { label: "Hướng dẫn", chips: DEFAULT_CHIPS };
  return { label: "Tổng quan CRM", chips: DEFAULT_CHIPS };
}

const POLL_MS = 2000;
/** Đủ cho lượt Trưởng nhóm chạy tối đa 300 giây. */
const POLL_TRIES = 170;
const MAX_TEXT = 8000;
const CLOSED_DRAFT_POLL_MS = 15000;
const OPEN_DRAFT_POLL_MS = 4000;

interface ChatLine {
  role: "user" | "assistant" | "error";
  text: string;
}

interface TurnReply {
  text: string;
  session_id?: string;
  ingress_id?: number;
  status?: string;
}

interface IngressStatus {
  status: string;
  session_id?: string;
  reply?: { text: string };
  error_kind?: string;
}

function newId(prefix: string): string {
  const random =
    typeof crypto !== "undefined" && "randomUUID" in crypto
      ? crypto.randomUUID()
      : `${Date.now()}-${Math.random().toString(36).slice(2)}`;
  return `${prefix}-${random}`;
}

const wait = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

async function askAgent(
  body: Record<string, string>,
  isStale: () => boolean,
): Promise<{ text: string; sessionId?: string } | null> {
  const first = await agentApi.post<TurnReply>("/v1/chat", body);
  if (isStale()) return null;
  if (typeof first.text === "string" && first.status === undefined) {
    return { text: first.text, sessionId: first.session_id };
  }
  if (first.ingress_id === undefined) throw new Error("Agent không trả lời.");
  for (let tries = 0; tries < POLL_TRIES; tries += 1) {
    await wait(POLL_MS);
    if (isStale()) return null;
    const now = await agentApi.get<IngressStatus>(`/v1/ingress/${first.ingress_id}`);
    if (isStale()) return null;
    if (now.status === "done" && now.reply) {
      return { text: now.reply.text, sessionId: now.session_id };
    }
    if (now.status === "failed" || now.status === "dead") {
      throw new Error(`Agent không trả lời được tin này (${now.error_kind ?? now.status}).`);
    }
  }
  throw new Error("Agent trả lời quá lâu. Xem kết quả sau ở trang Phiên chat.");
}

function formatErrorMessage(err: unknown): string {
  if (err instanceof ApiError) {
    if (err.status === 403) {
      return "Bạn không có quyền trò chuyện ở chế độ này (lỗi 403). Chỉ quản trị viên đã đăng nhập mới dùng được nhân sự này.";
    }
    if (err.status === 0) {
      return "Không kết nối được tới máy chủ Zalo Agent. Vui lòng kiểm tra kết nối mạng và thử lại.";
    }
    return err.message || `Không gửi được tin nhắn (lỗi ${err.status}).`;
  }
  return err instanceof Error ? err.message : "Không gửi được tin nhắn. Vui lòng thử lại.";
}

export function ZaloAgentBubble() {
  const pathname = usePathname();
  const isAgentArea = pathname.startsWith("/admin/agent");
  const crmContext = useMemo(() => resolveCrmContext(pathname), [pathname]);

  const [open, setOpen] = useState(false);
  const [staff, setStaff] = useState<Staff>("truong_nhom");
  const [conversation, setConversation] = useState(() => newId("bubble"));
  const [lines, setLines] = useState<ChatLine[]>([]);
  const [draft, setDraft] = useState("");
  const [busy, setBusy] = useState(false);
  const [draftsExpanded, setDraftsExpanded] = useState(true);
  const [attachContext, setAttachContext] = useState(true);

  /** Tăng mỗi khi đổi vai hoặc tạo phiên mới để bỏ qua câu trả lời của phiên cũ. */
  const generation = useRef(0);
  const endRef = useRef<HTMLDivElement | null>(null);
  const inputRef = useRef<HTMLTextAreaElement | null>(null);

  const showsDrafts = staff !== "le_tan";
  const drafts = usePendingDrafts(
    !isAgentArea && (!open || showsDrafts),
    open ? OPEN_DRAFT_POLL_MS : CLOSED_DRAFT_POLL_MS,
  );
  const reloadDrafts = drafts.reload;
  const pendingCount = drafts.drafts.length;

  useEffect(() => {
    if (open && !isAgentArea && showsDrafts) {
      void reloadDrafts();
    }
  }, [open, isAgentArea, showsDrafts, reloadDrafts]);

  useEffect(() => {
    if (open) {
      endRef.current?.scrollIntoView({ block: "end" });
    }
  }, [open, lines, busy]);

  if (isAgentArea) return null;

  function startNewChat(next: Staff = staff) {
    generation.current += 1;
    setStaff(next);
    setConversation(newId("bubble"));
    setLines([]);
    setBusy(false);
  }

  function applyQuickChip(prompt: string) {
    setDraft(prompt);
    window.requestAnimationFrame(() => {
      const el = inputRef.current;
      if (!el) return;
      el.focus();
      const end = prompt.length;
      el.setSelectionRange(end, end);
    });
  }

  async function handleSubmit(e: FormEvent<HTMLFormElement>) {
    e.preventDefault();
    const text = draft.trim();
    if (!text || busy) return;
    const mine = generation.current;
    const currentStaff = staff;
    setDraft("");
    setBusy(true);
    setLines((now) => [...now, { role: "user", text }]);

    const contextPrefix = `[Ngữ cảnh màn hình CRM đang mở: ${crmContext.label} (${pathname})]\n`;
    const outgoingText = attachContext ? `${contextPrefix}${text}` : text;

    const body: Record<string, string> = {
      message_id: newId("msg"),
      user_id: conversation,
      conversation_id: conversation,
      text: outgoingText,
    };
    const sub = SUB_CHANNEL[currentStaff];
    if (sub !== undefined) body.sub_channel = sub;

    try {
      const answer = await askAgent(body, () => generation.current !== mine);
      if (!answer || generation.current !== mine) return;
      setLines((now) => [...now, { role: "assistant", text: answer.text }]);
    } catch (err) {
      if (generation.current !== mine) return;
      setLines((now) => [...now, { role: "error", text: formatErrorMessage(err) }]);
    } finally {
      if (generation.current === mine) {
        setBusy(false);
        if (showsDrafts) void reloadDrafts();
      }
    }
  }

  const staffLabel = STAFF_OPTIONS.find((option) => option.id === staff)?.label ?? "";

  if (!open) {
    return (
      <button
        type="button"
        onClick={() => setOpen(true)}
        aria-label={
          pendingCount > 0
            ? `Mở Trợ lý Zalo Agent (${pendingCount} nháp chờ duyệt)`
            : "Mở Trợ lý Zalo Agent"
        }
        title="Trợ lý Zalo Agent"
        className="fixed right-4 bottom-20 z-40 flex h-13 w-13 items-center justify-center rounded-full border border-brand-500 bg-brand-500 text-surface shadow-lg transition-transform hover:scale-105 hover:bg-brand-600 focus-visible:ring-2 focus-visible:ring-brand-200 focus-visible:outline-none lg:bottom-5 print:hidden"
      >
        <IconChat size={22} />
        {pendingCount > 0 && (
          <span
            aria-hidden
            className="absolute -top-1 -right-1 flex min-w-5 items-center justify-center rounded-full bg-danger px-1.5 py-0.5 text-[11px] leading-none font-bold text-surface shadow"
          >
            {pendingCount > 99 ? "99+" : pendingCount}
          </span>
        )}
      </button>
    );
  }

  return (
    <section
      role="dialog"
      aria-label="Trợ lý Zalo Agent"
      className="fixed right-4 bottom-20 lg:bottom-5 z-40 flex w-[min(420px,calc(100vw-2rem))] max-h-[min(620px,calc(100dvh-6rem))] flex-col overflow-hidden rounded-tile border border-line-strong bg-surface shadow-xl print:hidden"
    >
      <header className="shrink-0 border-b border-line bg-tile/50 px-3 py-2.5">
        <div className="flex items-center justify-between gap-2">
          <div className="flex min-w-0 items-center gap-2">
            <span className="flex h-7 w-7 shrink-0 items-center justify-center rounded-full bg-brand-500 text-surface">
              <IconChat size={15} />
            </span>
            <h2 className="truncate text-body font-bold text-heading">Trợ lý Zalo Agent</h2>
          </div>
          <div className="flex shrink-0 items-center gap-1">
            <button
              type="button"
              onClick={() => startNewChat()}
              className="rounded-control border border-line-strong bg-surface px-2 py-1 text-label font-semibold text-ink hover:bg-tile"
            >
              Phiên mới
            </button>
            <Link
              href="/admin/agent/overview"
              title="Cấu hình Zalo, QR, Model & Kho tri thức"
              aria-label="Cấu hình Zalo, QR, Model & Kho tri thức"
              onClick={() => setOpen(false)}
              className="inline-flex h-8 w-8 items-center justify-center rounded-control text-ink-soft hover:bg-tile hover:text-ink"
            >
              <IconSettings size={17} />
            </Link>
            <button
              type="button"
              onClick={() => setOpen(false)}
              title="Đóng"
              aria-label="Đóng"
              className="inline-flex h-8 w-8 items-center justify-center rounded-control text-ink-soft hover:bg-tile hover:text-ink"
            >
              <svg
                width={16}
                height={16}
                viewBox="0 0 24 24"
                fill="none"
                stroke="currentColor"
                strokeWidth={2}
                strokeLinecap="round"
                strokeLinejoin="round"
                aria-hidden
              >
                <path d="M18 6 6 18M6 6l12 12" />
              </svg>
            </button>
          </div>
        </div>
        <div className="mt-2 flex flex-wrap items-center justify-between gap-x-2 gap-y-1">
          <div
            role="group"
            aria-label="Chọn vai trò trợ lý"
            className="inline-flex rounded-control border border-line bg-surface p-0.5"
          >
            {STAFF_OPTIONS.map((option) => {
              const active = staff === option.id;
              return (
                <button
                  key={option.id}
                  type="button"
                  aria-pressed={active}
                  onClick={() => {
                    if (option.id !== staff) startNewChat(option.id);
                  }}
                  className={cx(
                    "whitespace-nowrap rounded-[7px] px-2.5 py-1 text-label font-semibold transition-colors",
                    active ? "bg-brand-500 text-surface" : "text-ink-soft hover:text-ink",
                  )}
                >
                  {option.label}
                </button>
              );
            })}
          </div>
          <span className="truncate text-label text-ink-soft">
            {staff === "truong_nhom"
              ? "Điều phối & giao việc"
              : staff === "dieu_hanh"
                ? "Tác vụ Zalo nội bộ"
                : "Trả lời như với khách"}
          </span>
        </div>
      </header>

      <div className="shrink-0 border-b border-line bg-surface px-3 py-2">
        <div
          role="group"
          aria-label={`Gợi ý nhanh cho màn ${crmContext.label}`}
          className="flex flex-wrap gap-1.5"
        >
          {crmContext.chips.map((chip) => (
            <button
              key={chip.label}
              type="button"
              onClick={() => applyQuickChip(chip.prompt)}
              className="rounded-full border border-line-strong bg-tile/60 px-2.5 py-1 text-label font-medium text-ink transition-colors hover:border-brand-500 hover:bg-brand-50 hover:text-brand-700"
            >
              {chip.label}
            </button>
          ))}
        </div>
      </div>

      <div className="min-h-0 flex-1 overflow-y-auto px-3 py-3">
        {lines.length === 0 && !busy ? (
          <p className="py-6 text-center text-small text-ink-soft">
            {staff === "truong_nhom"
              ? "Nhập lệnh cho Trưởng nhóm để tự điều phối cho Điều hành hoặc Lễ tân. Tin gửi Zalo sẽ tạo nháp chờ bạn duyệt."
              : staff === "dieu_hanh"
                ? "Nhập lệnh cho Điều hành. Tin gửi Zalo sẽ tạo nháp chờ bạn duyệt."
                : "Gõ tin nhắn để thử trò chuyện với Lễ tân."}
          </p>
        ) : (
          <ul className="flex flex-col gap-2" aria-live="polite">
            {lines.map((line, index) => (
              <li
                key={index}
                className={cx(
                  "max-w-[88%] rounded-tile border px-3 py-2",
                  line.role === "user" && "self-end border-line bg-tile",
                  line.role === "assistant" && "self-start border-line bg-surface",
                  line.role === "error" && "self-start border-danger bg-surface text-danger",
                )}
              >
                <b className="mb-0.5 block text-label text-ink-soft">
                  {line.role === "user" ? "Bạn" : line.role === "assistant" ? staffLabel : "Lỗi"}
                </b>
                <p className="text-small break-words whitespace-pre-wrap">{line.text}</p>
              </li>
            ))}
            {busy && (
              <li className="self-start text-small text-ink-soft">{staffLabel} đang trả lời…</li>
            )}
          </ul>
        )}
        <div ref={endRef} />
      </div>

      {showsDrafts && pendingCount > 0 && (
        <div className="shrink-0 border-t border-line bg-tile/30">
          <div className="flex items-center justify-between gap-2 px-3 py-2">
            <button
              type="button"
              aria-expanded={draftsExpanded}
              onClick={() => setDraftsExpanded((prev) => !prev)}
              className="flex min-w-0 items-center gap-2 text-left text-small font-semibold text-heading hover:text-link"
            >
              <span>Nháp chờ duyệt</span>
              <Badge tone="warning">{pendingCount}</Badge>
              <span className="text-label font-normal text-ink-soft">
                {draftsExpanded ? "Thu gọn" : "Mở rộng"}
              </span>
            </button>
            <Link
              href="/admin/agent/send-log"
              onClick={() => setOpen(false)}
              className="shrink-0 text-label text-link hover:underline"
            >
              Sổ gửi tin
            </Link>
          </div>
          {draftsExpanded && (
            <div className="max-h-52 overflow-y-auto px-3 pb-3">
              <SendGuardDraftList
                drafts={drafts.drafts}
                loaded={drafts.loaded}
                error={drafts.error}
                onChanged={reloadDrafts}
                emptyText="Chưa có nháp nào đang chờ."
              />
            </div>
          )}
        </div>
      )}

      <form onSubmit={handleSubmit} className="shrink-0 border-t border-line bg-surface p-2.5">
        <div className="mb-2 flex items-center justify-between gap-2">
          <label className="inline-flex min-w-0 cursor-pointer items-center gap-1.5 text-label text-ink-soft select-none">
            <input
              type="checkbox"
              checked={attachContext}
              onChange={(e) => setAttachContext(e.target.checked)}
              className="h-3.5 w-3.5 shrink-0 accent-brand-500"
            />
            <span className="truncate">Đính kèm ngữ cảnh màn CRM</span>
          </label>
          {attachContext && (
            <span
              title={`${crmContext.label} (${pathname})`}
              className="max-w-[44%] truncate rounded-full border border-line bg-tile/60 px-2 py-0.5 text-[11px] font-medium text-ink-soft"
            >
              {crmContext.label}
            </span>
          )}
        </div>
        <div className="flex items-end gap-2">
          <label className="block min-w-0 flex-1">
            <span className="sr-only">Tin nhắn</span>
            <textarea
              ref={inputRef}
              rows={2}
              maxLength={MAX_TEXT}
              value={draft}
              placeholder={`Nhắn cho ${staffLabel}…`}
              onChange={(e) => setDraft(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) {
                  e.preventDefault();
                  e.currentTarget.form?.requestSubmit();
                }
              }}
              className={cx(FIELD_CONTROL_CLASS, "min-h-11 max-h-28 resize-none text-small")}
            />
          </label>
          <Button type="submit" busy={busy} disabled={!draft.trim()}>
            Gửi
          </Button>
        </div>
      </form>
    </section>
  );
}
