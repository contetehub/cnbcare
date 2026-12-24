// Chat thử: an admin talks to the agent from the dashboard, as Lễ tân (channel `http`, the way a customer is answered)
// or as Điều hành (`sub_channel: "ops"`, channel `http-ops`: internal Zalo work on the owner's orders, dashboard admins
// only) or as Trưởng nhóm (`sub_channel: "lead"`, channel `http-lead`: hands work to the other two, dashboard admins
// only). Each pick has its own conversation: switching starts a new one, so the staff never share a session.
// Calls `POST /agent/v1/chat` (not streamed); an answer that takes longer than the gateway waits comes back as 202
// and is polled on `/agent/v1/ingress/<id>` until it is done.
// With Điều hành or Trưởng nhóm picked, the drafts the send tools made (phanh gửi tin) show under the chat with
// "Gửi" / "Hủy": they reload after every answer and every few seconds while some are pending. Nothing is approved for the user.
import { type FormEvent, useEffect, useRef, useState } from "react";

import { Badge, Button, Card, Empty, Notice, PageHeader } from "@/components/agent/plugin-kit";
import { SendGuardDraftList, usePendingDrafts } from "@/components/agent/send-guard-drafts";
import { Link } from "@/lib/link";
import { ApiError, agentApi as api } from "@/lib/agent/api";
import { FIELD_CONTROL_CLASS } from "@/ui/field";
import { cx } from "@/ui/classnames";
import { Tabs } from "@/ui/tabs";

type Staff = "le_tan" | "dieu_hanh" | "truong_nhom";

/** The `sub_channel` each pick sends; Lễ tân sends none (plain `http`). Must match `^[a-z0-9]{1,16}$`. */
const SUB_CHANNEL: Record<Staff, string | undefined> = {
  le_tan: undefined,
  dieu_hanh: "ops",
  truong_nhom: "lead",
};

const STAFF_TABS = [
  { id: "le_tan", label: "Lễ tân" },
  { id: "dieu_hanh", label: "Điều hành" },
  { id: "truong_nhom", label: "Trưởng nhóm" },
] as const;

const FORBIDDEN_TEXT = "Chỉ quản trị viên đã đăng nhập mới chat được với nhân sự này.";
const POLL_MS = 2000;
/** Long enough for a Trưởng nhóm turn, which may run up to 300 seconds. */
const POLL_TRIES = 170;
const MAX_TEXT = 8000;
const DRAFT_POLL_MS = 4000;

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

function isStaff(id: string): id is Staff {
  return id === "le_tan" || id === "dieu_hanh" || id === "truong_nhom";
}

/** The reply of a turn: answered at once, or (202) polled until the agent is done. */
async function askAgent(body: Record<string, string>): Promise<{ text: string; sessionId?: string }> {
  const first = await api.post<TurnReply>("/v1/chat", body);
  if (typeof first.text === "string" && first.status === undefined) {
    return { text: first.text, sessionId: first.session_id };
  }
  if (first.ingress_id === undefined) throw new Error("Agent không trả lời.");
  for (let tries = 0; tries < POLL_TRIES; tries += 1) {
    await wait(POLL_MS);
    const now = await api.get<IngressStatus>(`/v1/ingress/${first.ingress_id}`);
    if (now.status === "done" && now.reply) {
      return { text: now.reply.text, sessionId: now.session_id };
    }
    if (now.status === "failed" || now.status === "dead") {
      throw new Error(`Agent không trả lời được tin này (${now.error_kind ?? now.status}).`);
    }
  }
  throw new Error("Agent trả lời quá lâu. Xem kết quả sau ở trang Phiên chat.");
}

function errorMessage(err: unknown): string {
  if (err instanceof ApiError && err.status === 403) return FORBIDDEN_TEXT;
  return err instanceof Error ? err.message : "Không gửi được";
}

export function ChatPage() {
  const [staff, setStaff] = useState<Staff>("le_tan");
  const [conversation, setConversation] = useState(() => newId("dashboard"));
  const [lines, setLines] = useState<ChatLine[]>([]);
  const [sessionId, setSessionId] = useState<string | null>(null);
  const [draft, setDraft] = useState("");
  const [busy, setBusy] = useState(false);
  /** Bumped on every new chat: an answer that arrives for an older chat is dropped. */
  const generation = useRef(0);
  const endRef = useRef<HTMLDivElement | null>(null);
  const showsDrafts = staff !== "le_tan";
  const drafts = usePendingDrafts(showsDrafts, DRAFT_POLL_MS);
  const reloadDrafts = drafts.reload;

  useEffect(() => {
    endRef.current?.scrollIntoView({ block: "end" });
  }, [lines, busy]);

  function startNewChat(next: Staff = staff) {
    generation.current += 1;
    setStaff(next);
    setConversation(newId("dashboard"));
    setLines([]);
    setSessionId(null);
    setBusy(false);
  }

  async function send(e: FormEvent<HTMLFormElement>) {
    e.preventDefault();
    const text = draft.trim();
    if (!text || busy) return;
    const mine = generation.current;
    setDraft("");
    setBusy(true);
    setLines((now) => [...now, { role: "user", text }]);
    const body: Record<string, string> = {
      message_id: newId("msg"),
      user_id: conversation,
      conversation_id: conversation,
      text,
    };
    const sub = SUB_CHANNEL[staff];
    if (sub !== undefined) body.sub_channel = sub;
    try {
      const answer = await askAgent(body);
      if (generation.current !== mine) return;
      if (answer.sessionId) setSessionId(answer.sessionId);
      setLines((now) => [...now, { role: "assistant", text: answer.text }]);
    } catch (err) {
      if (generation.current !== mine) return;
      setLines((now) => [...now, { role: "error", text: errorMessage(err) }]);
    } finally {
      if (generation.current === mine) {
        setBusy(false);
        if (showsDrafts) void reloadDrafts();
      }
    }
  }

  const staffLabel = STAFF_TABS.find((tab) => tab.id === staff)?.label ?? "";

  return (
    <div>
      <PageHeader
        title="Chat thử"
        subtitle="Nói chuyện thử với agent ngay trên bảng điều khiển"
        aside={
          <Button variant="secondary" type="button" onClick={() => startNewChat()}>
            Cuộc chat mới
          </Button>
        }
      />
      <Tabs
        label="Chọn nhân sự trả lời"
        idPrefix="chat-staff"
        items={STAFF_TABS}
        value={staff}
        onChange={(id) => {
          if (isStaff(id) && id !== staff) startNewChat(id);
        }}
        segmented
      />
      <p className="-mt-2 mb-4 text-small text-ink-soft">
        Lễ tân: trả lời như với khách. Điều hành: việc Zalo nội bộ theo lệnh, chỉ quản trị viên.{" "}
        Trưởng nhóm: nhận việc rồi giao cho Điều hành hoặc Lễ tân, chỉ quản trị viên.
      </p>
      <div id={`chat-staff-panel-${staff}`} role="tabpanel" aria-labelledby={`chat-staff-tab-${staff}`}>
        <Card
          title={`Đang chat với ${staffLabel}`}
          aside={
            sessionId ? (
              <span className="font-mono text-label break-all text-ink-soft">{sessionId}</span>
            ) : undefined
          }
        >
          {lines.length === 0 && !busy && (
            <Empty>Chưa có tin nào. Gõ tin đầu tiên ở ô bên dưới.</Empty>
          )}
          <ul className="flex flex-col gap-2" aria-live="polite">
            {lines.map((line, index) => (
              <li
                key={index}
                className={cx(
                  "max-w-[85%] rounded-tile border p-3",
                  line.role === "user" && "self-end border-line bg-tile",
                  line.role === "assistant" && "self-start border-line",
                  line.role === "error" && "self-start border-danger text-danger",
                )}
              >
                <b className="mb-1 block text-label text-ink-soft">
                  {line.role === "user" ? "Bạn" : line.role === "assistant" ? staffLabel : "Lỗi"}
                </b>
                <p className="text-body break-words whitespace-pre-wrap">{line.text}</p>
              </li>
            ))}
            {busy && (
              <li className="self-start text-small text-ink-soft">{staffLabel} đang trả lời…</li>
            )}
          </ul>
          <div ref={endRef} />
          <form className="mt-4 flex flex-col gap-2 sm:flex-row sm:items-end" onSubmit={send}>
            <label className="block flex-1">
              <span className="sr-only">Tin nhắn</span>
              <textarea
                className={cx(FIELD_CONTROL_CLASS, "min-h-20 resize-y")}
                value={draft}
                maxLength={MAX_TEXT}
                placeholder={`Nhắn cho ${staffLabel}…`}
                onChange={(e) => setDraft(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) {
                    e.preventDefault();
                    e.currentTarget.form?.requestSubmit();
                  }
                }}
              />
            </label>
            <Button type="submit" busy={busy} disabled={!draft.trim()}>
              Gửi
            </Button>
          </form>
        </Card>
      </div>
      {showsDrafts && (
        <div className="mt-3">
          <Card
            title="Nháp chờ duyệt"
            aside={
              <div className="flex flex-wrap items-center gap-2">
                {drafts.drafts.length > 0 && (
                  <Badge tone="warning">{drafts.drafts.length} nháp</Badge>
                )}
                <Link href="/admin/agent/send-log" className="text-small text-link">
                  Mở Sổ gửi tin
                </Link>
              </div>
            }
          >
            <p className="mb-3 text-small text-ink-soft">
              Tin Zalo đang chờ bạn duyệt. Bấm Gửi mới gửi thật.
            </p>
            <SendGuardDraftList
              drafts={drafts.drafts}
              loaded={drafts.loaded}
              error={drafts.error}
              onChanged={reloadDrafts}
              emptyText="Chưa có nháp nào đang chờ."
            />
          </Card>
        </div>
      )}
      {showsDrafts && (
        <div className="mt-3">
          <Notice tone="warning">
            {staff === "truong_nhom"
              ? "Trưởng nhóm giao việc thật cho Điều hành trên Zalo. Kiểm kỹ lệnh trước khi gửi."
              : "Điều hành làm việc thật trên Zalo (đọc tin, gửi tin nhóm). Kiểm kỹ lệnh trước khi gửi."}
          </Notice>
        </div>
      )}
    </div>
  );
}
