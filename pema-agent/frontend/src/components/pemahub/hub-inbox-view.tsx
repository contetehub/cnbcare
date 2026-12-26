// "Hộp thư đa kênh": the conversations of every connected channel (list, chat, CRM file with the booking form).
// The open conversation is in the URL (`?k=<provider:id>&thread=<id>`). Every request belongs to one conversation:
// an answer that comes back after the person moved on is dropped. `?view=outbox` shows the send queue of the channel
// instead; the conversation stays mounted below it, so nothing typed there is lost.
import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ChangeEvent,
  type FormEvent,
} from "react";

import { IconChevronLeft } from "@/components/admin/shared/ops-icons";
import {
  ChipRow,
  EmptyState,
  FilterChip,
  Notice,
  RetryNotice,
  Spinner,
} from "@/components/ops/ops-ui";
import { useToast } from "@/components/ops/toast";
import { useHub } from "@/components/pemahub/hub-shell";
import { foldForSearch } from "@/lib/admin/shared/fold-for-search";
import { ApiError, errorMessage, http, unwrap } from "@/lib/api/client";
import { Link } from "@/lib/link";
import { useRouter, useSearchParams } from "@/lib/navigation";
import { clinicDateKey, formatDateTime, localInputToIso } from "@/lib/ops/format";
import { APPOINTMENT_STATUS_LABEL } from "@/lib/ops/labels";
import {
  extractChatHints,
  pemaHubBookCrm,
  pemaHubGetLink,
  pemaHubPhotoUrl,
  pemaHubRpc,
} from "@/lib/pemahub/client";
import type {
  PemaHubAccount,
  PemaHubBookInput,
  PemaHubConversation,
  PemaHubCrmLinkView,
  PemaHubMessage,
  PemaHubProvider,
  PemaHubThread,
} from "@/lib/pemahub/types";
import { useSession } from "@/lib/session/session-context";
import { useLoad } from "@/lib/use-load";
import { Badge, type BadgeTone } from "@/ui/badge";
import { Button, buttonClass } from "@/ui/button";
import { Card } from "@/ui/card";
import { cx } from "@/ui/classnames";
import { Field, FIELD_BASE_CLASS, FIELD_CONTROL_CLASS } from "@/ui/field";
import { IconConversations } from "@/ui/icons";
import { Tabs } from "@/ui/tabs";

/** The simulated Facebook page, which never leaves the clinic. */
const SANDBOX_KEY = "facebook:fb-sandbox-pema";
/** The server refuses a request over 750,000 bytes and an image over 500,000 bytes once decoded. */
const MAX_IMAGE_CHARS = 650 * 1024;
const POLL_MS = 8_000;
const PRIVATE_REPLY_MS = 7 * 86_400_000;
const DAY_MS = 86_400_000;

const PROVIDER_LABEL: Record<PemaHubProvider, string> = {
  facebook: "Facebook",
  pancake: "Pancake",
  tiktok: "TikTok",
  zalo: "Zalo OA",
};

const FILTERS = [
  { id: "all", label: "Tất cả" },
  { id: "message", label: "Tin nhắn" },
  { id: "comment", label: "Bình luận" },
  { id: "unread", label: "Chưa đọc" },
] as const;

const VIEW_TABS = [
  { id: "chats", label: "Hội thoại" },
  { id: "outbox", label: "Hàng đợi gửi" },
] as const;

type ViewId = (typeof VIEW_TABS)[number]["id"];

type FilterId = (typeof FILTERS)[number]["id"];

type ThreadList = { k: string; threads: PemaHubThread[]; error: string };
type Chat = { key: string; data: PemaHubConversation | null; error: string };

/** `private`: a direct message to the author of a comment instead of a public answer below it. */
type ReplyTarget = { id: string; private: boolean };

/**
 * What is being written in one conversation. `requestId` is what the server uses to refuse a double send: it stays the
 * same when the person presses "Gửi" again after a failure, and is cleared when the content changes or was sent.
 */
type Draft = {
  text: string;
  image: string;
  imageName: string;
  target: ReplyTarget | null;
  requestId: string;
};

const EMPTY_DRAFT: Draft = { text: "", image: "", imageName: "", target: null, requestId: "" };

const accountKey = (a: PemaHubAccount) => `${a.p}:${a.id}`;
const conversationKey = (k: string, id: string) => JSON.stringify([k, id]);
const timeLabel = (at: number) => (at > 0 ? formatDateTime(new Date(at).toISOString()) : "");

function inboxHref(k: string, threadId = "", view: ViewId = "chats"): string {
  const query = new URLSearchParams({ k });
  if (threadId) query.set("thread", threadId);
  if (view === "outbox") query.set("view", view);
  return `/hub/inbox?${query.toString()}`;
}

/** `crypto.randomUUID` only exists on https and localhost; the clinic also opens the CRM over plain http. */
function newRequestId(): string {
  if (typeof crypto.randomUUID === "function") return crypto.randomUUID();
  const hex = [...crypto.getRandomValues(new Uint8Array(16))]
    .map((byte) => byte.toString(16).padStart(2, "0"))
    .join("");
  return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`;
}

function readAsDataUrl(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result));
    reader.onerror = () => reject(new Error("Không đọc được tệp ảnh."));
    reader.readAsDataURL(file);
  });
}

const canAnswer = (m: PemaHubMessage) => m.direction === "in" && !m.removed && m.canReply === true;
const canAnswerPrivately = (m: PemaHubMessage) =>
  m.direction === "in" &&
  !m.removed &&
  m.canPrivate === true &&
  !m.privateSent &&
  Date.now() - m.at < PRIVATE_REPLY_MS;

export function HubInboxView() {
  const { state, loading, error, openSandbox } = useHub();
  const router = useRouter();
  const [opening, setOpening] = useState(false);

  async function trySandbox() {
    if (opening) return;
    setOpening(true);
    const thread = await openSandbox();
    setOpening(false);
    if (thread) router.push(inboxHref(thread.k, thread.threadId), { scroll: false });
  }

  if (loading) return <Spinner label="Đang tải hộp thư" />;
  if (error || !state?.reachable) {
    return (
      <EmptyState
        title="Chưa xem được hộp thư"
        hint="CRM chưa tải được kênh nhắn tin. Bấm Làm mới kênh để thử lại."
        icon={<IconConversations size={20} />}
      />
    );
  }
  if (state.accounts.length === 0) {
    return (
      <EmptyState
        title="Chưa có kênh nào"
        hint="Kết nối Facebook, Pancake, TikTok hoặc Zalo OA, hoặc thử bằng kênh giả lập."
        icon={<IconConversations size={20} />}
        action={
          <div className="flex flex-wrap justify-center gap-2">
            <Link href="/hub/channels" className={buttonClass()}>
              Kết nối kênh
            </Link>
            <Button variant="secondary" disabled={opening} onClick={() => void trySandbox()}>
              {opening ? "Đang mở…" : "🧪 Thử tin FB hẹn khám"}
            </Button>
          </div>
        }
      />
    );
  }
  return <Inbox accounts={state.accounts} opening={opening} onSandbox={() => void trySandbox()} />;
}

function Inbox({
  accounts,
  opening,
  onSandbox,
}: {
  accounts: PemaHubAccount[];
  opening: boolean;
  onSandbox: () => void;
}) {
  const router = useRouter();
  const search = useSearchParams();
  const { push } = useToast();

  const wantedK = search.get("k") ?? "";
  const matched = accounts.find((a) => accountKey(a) === wantedK);
  const account = matched ?? accounts[0];
  const k = accountKey(account);
  // A thread belongs to its channel: without that channel the id means nothing.
  const threadId = matched ? (search.get("thread") ?? "") : "";
  const chatKey = conversationKey(k, threadId);
  const view: ViewId = search.get("view") === "outbox" ? "outbox" : "chats";
  const sandbox = k === SANDBOX_KEY;
  const livePull = account.p === "pancake";

  const [list, setList] = useState<ThreadList | null>(null);
  const [chat, setChat] = useState<Chat | null>(null);
  const [filter, setFilter] = useState<FilterId>("all");
  const [query, setQuery] = useState("");
  const [syncing, setSyncing] = useState(false);
  const [fetching, setFetching] = useState(false);
  const [pane, setPane] = useState<"chat" | "crm">("chat");
  const [drafts, setDrafts] = useState<Record<string, Draft>>({});
  const [sending, setSending] = useState<Record<string, boolean>>({});
  const [sendErrors, setSendErrors] = useState<Record<string, string>>({});

  // Each counter names the latest request of its kind: an older answer is ignored.
  const listRun = useRef(0);
  const chatRun = useRef(0);
  const inflight = useRef(new Set<string>());
  const current = useRef({ k, chatKey });
  useEffect(() => {
    current.current = { k, chatKey };
  }, [k, chatKey]);

  const loadList = useCallback(async () => {
    listRun.current += 1;
    const run = listRun.current;
    try {
      const { threads } = await pemaHubRpc<{ threads: PemaHubThread[] }>("threads", { k });
      if (listRun.current === run) setList({ k, threads, error: "" });
    } catch (e: unknown) {
      if (listRun.current === run) setList({ k, threads: [], error: errorMessage(e) });
    }
  }, [k]);

  const loadChat = useCallback(async () => {
    chatRun.current += 1;
    const run = chatRun.current;
    if (!threadId) return;
    const key = conversationKey(k, threadId);
    try {
      const data = await pemaHubRpc<PemaHubConversation>("history", { k, id: threadId });
      if (chatRun.current === run) setChat({ key, data, error: "" });
    } catch (e: unknown) {
      if (chatRun.current === run) setChat({ key, data: null, error: errorMessage(e) });
    }
  }, [k, threadId]);

  useEffect(() => {
    void loadList();
    return () => {
      listRun.current += 1;
    };
  }, [loadList]);

  useEffect(() => {
    void loadChat();
    return () => {
      chatRun.current += 1;
    };
  }, [loadChat]);

  useEffect(() => {
    setPane("chat");
  }, [chatKey]);

  // Quiet update. Pancake does not push its messages, so `watch` asks it; the other channels arrive by webhook and
  // are read from the server's own store. A failure keeps what is on screen.
  useEffect(() => {
    let running = false;
    const timer = setInterval(() => {
      if (running || document.visibilityState !== "visible") return;
      running = true;
      const listAtStart = listRun.current;
      const chatAtStart = chatRun.current;
      const id = threadId || undefined;
      const work: Promise<{ threads: PemaHubThread[]; chat?: PemaHubConversation }> = livePull
        ? pemaHubRpc("watch", { k, id })
        : Promise.all([
            pemaHubRpc<{ threads: PemaHubThread[] }>("threads", { k }),
            id ? pemaHubRpc<PemaHubConversation>("history", { k, id }) : undefined,
          ]).then(([{ threads }, conversation]) => ({ threads, chat: conversation }));
      work
        .then((next) => {
          if (listRun.current === listAtStart) setList({ k, threads: next.threads, error: "" });
          if (next.chat && chatRun.current === chatAtStart) {
            setChat({ key: chatKey, data: next.chat, error: "" });
          }
        })
        .catch(() => undefined)
        .finally(() => {
          running = false;
        });
    }, POLL_MS);
    return () => clearInterval(timer);
  }, [k, threadId, chatKey, livePull]);

  const shownList = list?.k === k ? list : null;
  const shownChat = chat?.key === chatKey ? chat : null;
  const thread = useMemo<PemaHubThread | null>(() => {
    if (!threadId) return null;
    const found = shownList?.threads.find((t) => t.id === threadId);
    return found ?? { id: threadId, name: "Hội thoại", at: 0 };
  }, [shownList, threadId]);

  const visible = useMemo(() => {
    const needle = foldForSearch(query);
    return (shownList?.threads ?? []).filter((t) => {
      if (filter === "message" && t.comment) return false;
      if (filter === "comment" && !t.comment) return false;
      if (filter === "unread" && !t.unread) return false;
      if (!needle) return true;
      const tags = (t.tags ?? []).map((tag) => tag.name);
      return foldForSearch([t.name, t.peer, t.snippet, ...tags].join(" ")).includes(needle);
    });
  }, [shownList, filter, query]);
  const unread = (shownList?.threads ?? []).filter((t) => t.unread).length;

  /** Puts an answer on screen when its conversation is still the open one, and outdates the requests before it. */
  function showChat(key: string, data: PemaHubConversation) {
    if (current.current.chatKey !== key) return;
    chatRun.current += 1;
    setChat({ key, data, error: "" });
  }

  async function sync() {
    if (syncing) return;
    setSyncing(true);
    try {
      const { threads } = await pemaHubRpc<{ threads: PemaHubThread[] }>("sync", { k });
      if (current.current.k === k) {
        listRun.current += 1;
        setList({ k, threads, error: "" });
        push("success", "Đã đồng bộ hội thoại.");
      }
    } catch (e: unknown) {
      push("error", errorMessage(e));
    } finally {
      setSyncing(false);
    }
  }

  async function fetchChat() {
    if (fetching || !threadId) return;
    setFetching(true);
    try {
      showChat(chatKey, await pemaHubRpc<PemaHubConversation>("fetch", { k, id: threadId }));
    } catch (e: unknown) {
      push("error", errorMessage(e));
    } finally {
      setFetching(false);
    }
  }

  const draft = drafts[chatKey] ?? EMPTY_DRAFT;

  /** New content is a new request: only an unchanged draft keeps its `requestId`. */
  function editDraft(key: string, patch: Partial<Omit<Draft, "requestId">>) {
    setDrafts((all) => ({
      ...all,
      [key]: { ...(all[key] ?? EMPTY_DRAFT), ...patch, requestId: "" },
    }));
    setSendErrors((all) => ({ ...all, [key]: "" }));
  }

  function setRequestId(key: string, requestId: string) {
    setDrafts((all) => ({ ...all, [key]: { ...(all[key] ?? EMPTY_DRAFT), requestId } }));
  }

  async function send() {
    const key = chatKey;
    const id = threadId;
    const text = draft.text.trim();
    if (!id || (!text && !draft.image) || inflight.current.has(key)) return;
    const requestId = draft.requestId || newRequestId();
    inflight.current.add(key);
    setRequestId(key, requestId);
    setSending((all) => ({ ...all, [key]: true }));
    setSendErrors((all) => ({ ...all, [key]: "" }));

    const sent = (data: PemaHubConversation) => {
      setDrafts((all) => ({ ...all, [key]: EMPTY_DRAFT }));
      showChat(key, data);
    };
    const target = draft.target;
    try {
      const data = await pemaHubRpc<PemaHubConversation>("reply", {
        k,
        id,
        requestId,
        text: text || undefined,
        image: draft.image || undefined,
        ...(target && {
          commentId: target.id,
          publicReply: !target.private,
          privateReply: target.private,
        }),
      });
      sent(data);
      if (current.current.k === k) void loadList();
    } catch (e: unknown) {
      // The message may have left even though the answer did not arrive: ask the server before saying it failed.
      const after = await pemaHubRpc<PemaHubConversation>("history", { k, id }).catch(() => null);
      if (after?.messages.some((m) => m.clientId === requestId)) {
        sent(after);
        return;
      }
      if (after) showChat(key, after);
      let message = errorMessage(e);
      // The server knows this request, keeps nothing pending and has no such message: the platform refused it. The same
      // id would be refused forever, so the next press starts a new request.
      const refused =
        e instanceof ApiError && e.status === 409 && message.startsWith("Yêu cầu đã xử lý");
      if (refused && after && !after.pending && !target?.private) {
        setRequestId(key, "");
        message =
          "Lần gửi trước đã bị nền tảng từ chối. Kiểm tra lại nội dung, bấm Gửi để gửi lại.";
      }
      setSendErrors((all) => ({ ...all, [key]: message }));
    } finally {
      inflight.current.delete(key);
      setSending((all) => ({ ...all, [key]: false }));
    }
  }

  async function resolvePending(at: number) {
    const key = chatKey;
    try {
      const data = await pemaHubRpc<PemaHubConversation>("resolve", { k, id: threadId, at });
      // The checked request is closed on the server; sending again is a new one.
      setRequestId(key, "");
      setSendErrors((all) => ({ ...all, [key]: "" }));
      showChat(key, data);
    } catch (e: unknown) {
      push("error", errorMessage(e));
    }
  }

  return (
    <>
      <Tabs
        label="Hộp thư"
        idPrefix="hub-inbox"
        items={VIEW_TABS}
        value={view}
        onChange={(id) =>
          router.push(inboxHref(k, threadId, id === "outbox" ? "outbox" : "chats"), {
            scroll: false,
          })
        }
        segmented
      />
      {view === "outbox" && (
        <div role="tabpanel" id="hub-inbox-panel-outbox" aria-labelledby="hub-inbox-tab-outbox">
          {/* `key`: the queue of one channel never shows up under another one. */}
          <OutboxPanel key={k} k={k} accounts={accounts} />
        </div>
      )}
      <div
        role="tabpanel"
        id="hub-inbox-panel-chats"
        aria-labelledby="hub-inbox-tab-chats"
        hidden={view !== "chats"}
      >
        <div className="grid gap-4 lg:grid-cols-[280px_minmax(0,1fr)] xl:grid-cols-[280px_minmax(0,1fr)_340px]">
          <section
            aria-label="Danh sách hội thoại"
            className={cx(
              "min-w-0 flex-col gap-3 lg:flex lg:h-[calc(100dvh-16.5rem)] lg:min-h-[480px]",
              thread ? "hidden" : "flex",
            )}
          >
            <div className="flex gap-2">
              <ChannelSelect
                accounts={accounts}
                value={k}
                onChange={(next) => router.push(inboxHref(next), { scroll: false })}
              />
              <Button variant="secondary" disabled={syncing} onClick={() => void sync()}>
                {syncing ? "Đang tải…" : "Đồng bộ"}
              </Button>
            </div>
            {account.expired && (
              <Notice tone="warn">
                Kênh này hết hạn kết nối.{" "}
                <Link href="/hub/channels" className="font-semibold underline">
                  Kết nối lại
                </Link>
              </Notice>
            )}
            <Button variant="secondary" disabled={opening} onClick={onSandbox}>
              {opening ? "Đang mở…" : "🧪 Thử tin FB hẹn khám"}
            </Button>
            <input
              type="search"
              aria-label="Tìm hội thoại"
              placeholder="Tìm tên, nội dung, nhãn"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              className={cx(FIELD_CONTROL_CLASS, "min-h-11 lg:min-h-10")}
            />
            <ChipRow label="Lọc hội thoại">
              {FILTERS.map((f) => (
                <FilterChip
                  key={f.id}
                  selected={filter === f.id}
                  onClick={() => setFilter(f.id)}
                  count={f.id === "unread" && unread > 0 ? unread : undefined}
                >
                  {f.label}
                </FilterChip>
              ))}
            </ChipRow>
            <div className="min-h-0 flex-1 overflow-y-auto rounded-card border border-line bg-surface shadow-card">
              {!shownList ? (
                <Spinner label="Đang tải hội thoại" />
              ) : shownList.error ? (
                <div className="p-3">
                  <RetryNotice
                    message={shownList.error}
                    onRetry={() => {
                      setList(null);
                      void loadList();
                    }}
                  />
                </div>
              ) : visible.length === 0 ? (
                <p className="px-4 py-10 text-center text-body text-ink-soft">
                  {shownList.threads.length === 0
                    ? "Chưa có hội thoại. Bấm Đồng bộ để tải từ kênh."
                    : "Không có hội thoại nào khớp bộ lọc."}
                </p>
              ) : (
                <ul className="divide-y divide-line">
                  {visible.map((t) => (
                    <li key={t.id}>
                      <button
                        type="button"
                        aria-current={t.id === threadId ? "true" : undefined}
                        onClick={() => router.push(inboxHref(k, t.id), { scroll: false })}
                        className={cx(
                          "block w-full px-3 py-2.5 text-left",
                          t.id === threadId ? "bg-brand-50" : "hover:bg-row-hover",
                        )}
                      >
                        <span className="flex items-baseline justify-between gap-2">
                          <span
                            className={cx(
                              "min-w-0 truncate text-body text-ink",
                              t.unread ? "font-bold" : "font-medium",
                            )}
                          >
                            {t.name || "Khách"}
                          </span>
                          <span className="shrink-0 text-micro text-ink-soft">
                            {timeLabel(t.at)}
                          </span>
                        </span>
                        {t.snippet && (
                          <span className="mt-0.5 block truncate text-small text-ink-soft">
                            {t.snippet}
                          </span>
                        )}
                        {(t.unread || t.comment || (t.tags?.length ?? 0) > 0) && (
                          <span className="mt-1 flex flex-wrap gap-1">
                            {t.unread && <Badge tone="brand">Chưa đọc</Badge>}
                            {t.comment && (
                              <Badge dot={false}>{t.livestream ? "Livestream" : "Bình luận"}</Badge>
                            )}
                            {t.tags?.slice(0, 2).map((tag, i) => (
                              <Badge key={`${i}-${tag.name}`} dot={false} tone="info">
                                {tag.name}
                              </Badge>
                            ))}
                          </span>
                        )}
                      </button>
                    </li>
                  ))}
                </ul>
              )}
            </div>
          </section>

          {!thread ? (
            <div className="hidden lg:block xl:col-span-2">
              <EmptyState
                title="Chọn một hội thoại"
                hint="Nội dung chat, hồ sơ CRM và form chốt lịch hiện ở đây."
                icon={<IconConversations size={20} />}
              />
            </div>
          ) : (
            <>
              <section
                aria-label={`Hội thoại với ${thread.name}`}
                className={cx(
                  "h-[calc(100dvh-16.5rem)] min-h-[480px] min-w-0 flex-col rounded-card border border-line bg-surface shadow-card xl:flex",
                  pane === "chat" ? "flex" : "hidden",
                )}
              >
                <header className="flex items-center gap-2 border-b border-line px-3 py-2">
                  <button
                    type="button"
                    aria-label="Về danh sách hội thoại"
                    onClick={() => router.push(inboxHref(k), { scroll: false })}
                    className="flex h-11 w-9 shrink-0 items-center justify-center rounded-control text-ink-soft hover:bg-tile lg:hidden"
                  >
                    <IconChevronLeft size={20} />
                  </button>
                  <div className="min-w-0 flex-1">
                    <h2 className="truncate text-body-lg font-bold text-heading">{thread.name}</h2>
                    <p className="truncate text-label text-ink-soft">
                      {PROVIDER_LABEL[account.p]} · {account.name}
                    </p>
                  </div>
                  {!sandbox && (
                    <Button
                      variant="quiet"
                      className="px-2"
                      disabled={fetching}
                      onClick={() => void fetchChat()}
                    >
                      {fetching ? "Đang tải…" : "Tải tin mới"}
                    </Button>
                  )}
                  <Button variant="secondary" className="xl:hidden" onClick={() => setPane("crm")}>
                    Hồ sơ
                  </Button>
                </header>
                <MessageList
                  key={chatKey}
                  k={k}
                  thread={thread}
                  chat={shownChat}
                  shown={view === "chats"}
                  photos={sandbox || account.p === "pancake"}
                  privateReplies={account.p === "pancake"}
                  onRetry={() => {
                    setChat(null);
                    void loadChat();
                  }}
                  onTarget={(target) => editDraft(chatKey, { target })}
                  onResolve={resolvePending}
                />
                <Composer
                  draft={draft}
                  thread={thread}
                  provider={account.p}
                  sandbox={sandbox}
                  ready={!!shownChat?.data}
                  pending={!!shownChat?.data?.pending}
                  sending={sending[chatKey] === true}
                  error={sendErrors[chatKey] ?? ""}
                  messages={shownChat?.data?.messages ?? []}
                  onEdit={(patch) => editDraft(chatKey, patch)}
                  onError={(message) => setSendErrors((all) => ({ ...all, [chatKey]: message }))}
                  onSend={() => void send()}
                />
              </section>
              <section
                aria-label="Hồ sơ CRM"
                className={cx(
                  "min-w-0 xl:block xl:h-[calc(100dvh-16.5rem)] xl:min-h-[480px] xl:overflow-y-auto",
                  pane === "crm" ? "block" : "hidden",
                )}
              >
                <Button
                  variant="secondary"
                  className="mb-3 xl:hidden"
                  onClick={() => setPane("chat")}
                >
                  <IconChevronLeft size={18} /> Về hội thoại
                </Button>
                <CrmPane
                  key={chatKey}
                  k={k}
                  channelName={account.name}
                  thread={thread}
                  messages={shownChat?.data?.messages ?? []}
                  onBooked={() => {
                    if (current.current.chatKey === chatKey) void loadChat();
                  }}
                />
              </section>
            </>
          )}
        </div>
      </div>
    </>
  );
}

function ChannelSelect({
  accounts,
  value,
  onChange,
}: {
  accounts: PemaHubAccount[];
  value: string;
  onChange: (k: string) => void;
}) {
  return (
    <select
      aria-label="Kênh"
      value={value}
      onChange={(e) => onChange(e.target.value)}
      className={cx(FIELD_BASE_CLASS, "min-h-11 min-w-0 flex-1 lg:min-h-10")}
    >
      {accounts.map((a) => (
        <option key={accountKey(a)} value={accountKey(a)}>
          {PROVIDER_LABEL[a.p]} · {a.name}
        </option>
      ))}
    </select>
  );
}

/** One line of the send queue. An empty value means the server did not say it, and the screen says so too. */
type OutboxItem = {
  id: string;
  threadId: string;
  name: string;
  text: string;
  status: string;
  at: string;
  attempts: number | null;
  error: string;
};

type Outbox = { items: OutboxItem[]; unreadable: number };

const isRecord = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value);

function firstText(row: Record<string, unknown>, names: readonly string[]): string {
  for (const name of names) {
    const value = row[name];
    if (typeof value === "string" && value.trim()) return value.trim();
    if (typeof value === "number" && Number.isFinite(value)) return String(value);
  }
  return "";
}

/** Milliseconds like the other channel answers, or an ISO 8601 string. */
function firstTime(row: Record<string, unknown>, names: readonly string[]): string {
  for (const name of names) {
    const value = row[name];
    if (!value || (typeof value !== "number" && typeof value !== "string")) continue;
    const date = new Date(value);
    if (!Number.isNaN(date.getTime())) return formatDateTime(date.toISOString());
  }
  return "";
}

/**
 * The answer of `outbox` has no contract yet, so it is read field by field: a missing field leaves its place empty.
 * An answer without a list is an error, never "the queue is empty".
 */
function readOutbox(answer: unknown): Outbox {
  const rows = isRecord(answer) ? (answer.items ?? answer.outbox) : answer;
  if (!Array.isArray(rows))
    throw new Error("Chưa đọc được hàng đợi gửi: máy chủ trả về dữ liệu không đúng dạng.");
  const records = rows.filter(isRecord);
  return {
    items: records.map((row) => ({
      id: firstText(row, ["id", "requestId", "request_id"]),
      threadId: firstText(row, ["threadId", "thread_id"]),
      name: firstText(row, ["peerName", "peer_name", "name"]),
      text: firstText(row, ["text"]),
      status: firstText(row, ["status", "state"]),
      at: firstTime(row, ["createdAt", "created_at", "at"]),
      attempts: typeof row.attempts === "number" ? row.attempts : null,
      error: firstText(row, ["error", "lastError", "last_error"]),
    })),
    unreadable: rows.length - records.length,
  };
}

const OUTBOX_STATUS = new Map<string, { label: string; tone: BadgeTone }>([
  ["pending", { label: "Chờ gửi", tone: "info" }],
  ["queued", { label: "Chờ gửi", tone: "info" }],
  ["sending", { label: "Đang gửi", tone: "info" }],
  ["sent", { label: "Đã gửi", tone: "success" }],
  ["failed", { label: "Gửi lỗi", tone: "danger" }],
  ["rejected", { label: "Bị từ chối", tone: "danger" }],
  ["unknown_outcome", { label: "Chưa rõ kết quả", tone: "warning" }],
]);

function OutboxBadge({ status }: { status: string }) {
  if (!status) return <Badge>Chưa có trạng thái</Badge>;
  const known = OUTBOX_STATUS.get(status);
  // A status this screen does not know is shown as the server wrote it.
  return known ? (
    <Badge tone={known.tone}>{known.label}</Badge>
  ) : (
    <Badge>Trạng thái: {status}</Badge>
  );
}

/** Read only: a message whose outcome is unclear may have reached the customer, so nothing here sends again. */
function OutboxPanel({ k, accounts }: { k: string; accounts: PemaHubAccount[] }) {
  const router = useRouter();
  const load = useCallback(() => pemaHubRpc<unknown>("outbox", { k }).then(readOutbox), [k]);
  const { data, error, loading, reload } = useLoad<Outbox>(load);

  return (
    <Card title="Hàng đợi gửi" subtitle="Tin trả lời của kênh đang chọn và tình trạng gửi.">
      <div className="mb-4 flex max-w-xl gap-2">
        <ChannelSelect
          accounts={accounts}
          value={k}
          onChange={(next) => router.push(inboxHref(next, "", "outbox"), { scroll: false })}
        />
        <Button variant="secondary" disabled={loading} onClick={reload}>
          {loading ? "Đang tải…" : "Tải lại"}
        </Button>
      </div>
      {error ? (
        <RetryNotice message={error} onRetry={reload} />
      ) : !data ? (
        <Spinner label="Đang tải hàng đợi gửi" />
      ) : (
        <>
          {data.unreadable > 0 && (
            <div className="mb-3">
              <Notice tone="warn">
                Có {data.unreadable} mục chưa đọc được nên không hiện ở đây.
              </Notice>
            </div>
          )}
          {data.items.length === 0 ? (
            data.unreadable === 0 && (
              <p className="py-8 text-center text-body text-ink-soft">
                Không có tin nào trong hàng đợi của kênh này.
              </p>
            )
          ) : (
            <ul className="divide-y divide-line">
              {data.items.map((item, index) => (
                <li
                  key={`${index}-${item.id}`}
                  className="flex flex-col gap-2 py-3 lg:flex-row lg:items-center lg:justify-between"
                >
                  <div className="min-w-0">
                    <div className="flex flex-wrap items-center gap-2">
                      <span className="text-body font-semibold break-words text-ink">
                        {item.name || "Chưa rõ tên khách"}
                      </span>
                      <OutboxBadge status={item.status} />
                    </div>
                    <p className="mt-1 text-body break-words whitespace-pre-wrap text-ink">
                      {item.text || <span className="text-ink-soft">Không có nội dung chữ</span>}
                    </p>
                    <p className="mt-1 text-label text-ink-soft">
                      {item.at || "Chưa rõ thời gian"}
                      {item.attempts !== null && ` · đã thử ${item.attempts} lần`}
                    </p>
                    {item.error && (
                      <p className="mt-1 text-small break-words text-danger">{item.error}</p>
                    )}
                    {item.status === "unknown_outcome" && (
                      <p className="mt-1 text-small text-warning">
                        Tin có thể đã tới khách. Kiểm tra trên ứng dụng gốc trước khi nhắn lại.
                      </p>
                    )}
                  </div>
                  {item.threadId && (
                    <Link
                      href={inboxHref(k, item.threadId)}
                      className={buttonClass("secondary", "shrink-0")}
                    >
                      Mở hội thoại
                    </Link>
                  )}
                </li>
              ))}
            </ul>
          )}
        </>
      )}
    </Card>
  );
}

function MessageList({
  k,
  thread,
  chat,
  shown,
  photos,
  privateReplies,
  onRetry,
  onTarget,
  onResolve,
}: {
  k: string;
  thread: PemaHubThread;
  chat: Chat | null;
  /** False while the send queue covers the conversation: a hidden box cannot be scrolled. */
  shown: boolean;
  /** The server only has the pictures of Pancake and of the sandbox. */
  photos: boolean;
  privateReplies: boolean;
  onRetry: () => void;
  onTarget: (target: ReplyTarget) => void;
  onResolve: (at: number) => Promise<void>;
}) {
  const box = useRef<HTMLDivElement>(null);
  const [resolving, setResolving] = useState(false);
  const messages = chat?.data?.messages ?? [];
  const pending = chat?.data?.pending;
  const lastId = messages[messages.length - 1]?.id;

  useEffect(() => {
    if (shown && box.current) box.current.scrollTop = box.current.scrollHeight;
  }, [lastId, pending?.at, shown]);

  return (
    <div ref={box} className="min-h-0 flex-1 overflow-y-auto px-3 py-3">
      {!chat ? (
        <Spinner label="Đang tải tin nhắn" />
      ) : chat.error ? (
        <RetryNotice message={chat.error} onRetry={onRetry} />
      ) : messages.length === 0 ? (
        <p className="py-10 text-center text-body text-ink-soft">Chưa có tin nhắn nào.</p>
      ) : (
        <ul className="flex flex-col gap-2" aria-live="polite">
          {messages.map((m) => (
            <li
              key={m.id}
              className={cx(
                "max-w-[85%] rounded-tile border px-3 py-2",
                m.direction === "out"
                  ? "self-end border-brand-100 bg-brand-50"
                  : "self-start border-line bg-tile",
              )}
            >
              {m.removed ? (
                <p className="text-body text-ink-soft italic">Tin đã bị gỡ</p>
              ) : (
                <>
                  {m.text && (
                    <p className="text-body break-words whitespace-pre-wrap text-ink">{m.text}</p>
                  )}
                  {photos
                    ? m.images &&
                      m.images.length > 0 && (
                        <div className="mt-1 flex flex-wrap gap-1.5">
                          {m.images.map((ref, index) => {
                            const url = pemaHubPhotoUrl({
                              k,
                              id: thread.id,
                              mid: m.id,
                              index,
                              ref,
                            });
                            return (
                              <a
                                key={`${index}-${ref}`}
                                href={url}
                                target="_blank"
                                rel="noreferrer"
                              >
                                <img
                                  src={url}
                                  alt={`Ảnh ${index + 1} trong tin nhắn`}
                                  loading="lazy"
                                  className="max-h-56 max-w-full rounded-lg border border-line object-contain"
                                />
                              </a>
                            );
                          })}
                        </div>
                      )
                    : (m.images?.length ?? 0) > 0 && (
                        <p className="text-small text-ink-soft">Có ảnh, xem trên ứng dụng gốc.</p>
                      )}
                </>
              )}
              <p className="mt-1 text-micro text-ink-soft">
                {m.direction === "out" ? "Phòng khám" : "Khách"} · {timeLabel(m.at)}
              </p>
              {thread.comment && !thread.livestream && (
                <div className="flex flex-wrap gap-3">
                  {canAnswer(m) && (
                    <button
                      type="button"
                      onClick={() => onTarget({ id: m.id, private: false })}
                      className="min-h-9 text-small font-semibold text-link hover:underline"
                    >
                      Trả lời bình luận
                    </button>
                  )}
                  {privateReplies && canAnswerPrivately(m) && (
                    <button
                      type="button"
                      onClick={() => onTarget({ id: m.id, private: true })}
                      className="min-h-9 text-small font-semibold text-link hover:underline"
                    >
                      Nhắn riêng
                    </button>
                  )}
                </div>
              )}
            </li>
          ))}
        </ul>
      )}
      {pending && (
        <div className="mt-3">
          <Notice
            tone="warn"
            action={
              <Button
                variant="secondary"
                disabled={resolving}
                onClick={() => {
                  setResolving(true);
                  void onResolve(pending.at).finally(() => setResolving(false));
                }}
              >
                Đã đối chiếu
              </Button>
            }
          >
            Chưa rõ tin lúc {timeLabel(pending.at)} đã tới khách hay chưa: “{pending.text}”. Kiểm
            tra trên ứng dụng gốc rồi bấm Đã đối chiếu để gửi tiếp.
          </Notice>
        </div>
      )}
    </div>
  );
}

function Composer({
  draft,
  thread,
  provider,
  sandbox,
  ready,
  pending,
  sending,
  error,
  messages,
  onEdit,
  onError,
  onSend,
}: {
  draft: Draft;
  thread: PemaHubThread;
  provider: PemaHubProvider;
  sandbox: boolean;
  ready: boolean;
  pending: boolean;
  sending: boolean;
  error: string;
  messages: PemaHubMessage[];
  onEdit: (patch: Partial<Omit<Draft, "requestId">>) => void;
  onError: (message: string) => void;
  onSend: () => void;
}) {
  const file = useRef<HTMLInputElement>(null);
  const canAttach = sandbox || provider === "pancake";
  const types = sandbox
    ? ["image/jpeg", "image/png", "image/webp", "image/gif"]
    : ["image/jpeg", "image/png", "image/webp"];
  // Real channels take a picture and a text as two messages; the sandbox takes both at once.
  const mixed = !sandbox && !!draft.image && !!draft.text.trim();
  const needsTarget = thread.comment === true && !sandbox && !draft.target;
  const target = draft.target ? messages.find((m) => m.id === draft.target?.id) : undefined;
  const empty = !draft.text.trim() && !draft.image;
  const locked = sending || !ready || pending || thread.livestream === true;
  const blocked = locked || empty || mixed || needsTarget;

  async function attach(e: ChangeEvent<HTMLInputElement>) {
    const picked = e.target.files?.[0];
    e.target.value = "";
    if (!picked) return;
    if (!types.includes(picked.type)) {
      onError(`Chọn ảnh JPG, PNG${sandbox ? ", WebP hoặc GIF" : " hoặc WebP"}.`);
      return;
    }
    try {
      const image = await readAsDataUrl(picked);
      if (image.length >= MAX_IMAGE_CHARS) {
        const kb = Math.ceil(picked.size / 1024);
        onError(
          `Ảnh nặng ${kb} KB, quá mức cho phép (khoảng 480 KB). Chọn ảnh nhỏ hơn hoặc nén lại.`,
        );
        return;
      }
      onEdit({ image, imageName: picked.name });
    } catch (err: unknown) {
      onError(errorMessage(err));
    }
  }

  function submit(e: FormEvent) {
    e.preventDefault();
    if (!blocked) onSend();
  }

  return (
    <form onSubmit={submit} className="space-y-2 border-t border-line p-3">
      {thread.livestream ? (
        <p className="text-small text-ink-soft">
          Bình luận livestream chỉ trả lời được trên ứng dụng gốc.
        </p>
      ) : (
        needsTarget && (
          <p className="text-small text-ink-soft">
            Bấm “Trả lời bình luận”{provider === "pancake" && " hoặc “Nhắn riêng”"} ở một bình luận
            để trả lời.
          </p>
        )
      )}
      {draft.target && (
        <div className="flex items-center justify-between gap-2 rounded-tile bg-tile px-3 py-1.5 text-small text-ink">
          <span className="min-w-0 truncate">
            {draft.target.private ? "Nhắn riêng" : "Trả lời công khai"}:{" "}
            {target?.text || "bình luận đã chọn"}
          </span>
          <button
            type="button"
            disabled={sending}
            onClick={() => onEdit({ target: null })}
            className="min-h-9 shrink-0 font-semibold text-link hover:underline"
          >
            Bỏ chọn
          </button>
        </div>
      )}
      {draft.image && (
        <div className="flex items-center gap-2 rounded-tile bg-tile p-2">
          <img
            src={draft.image}
            alt="Ảnh sẽ gửi"
            className="h-14 w-14 rounded-lg border border-line object-cover"
          />
          <span className="min-w-0 flex-1 truncate text-small text-ink">{draft.imageName}</span>
          <button
            type="button"
            disabled={sending}
            onClick={() => onEdit({ image: "", imageName: "" })}
            className="min-h-9 shrink-0 px-1 text-small font-semibold text-link hover:underline"
          >
            Bỏ ảnh
          </button>
        </div>
      )}
      <label className="block">
        <span className="sr-only">Tin nhắn</span>
        <textarea
          value={draft.text}
          maxLength={provider === "tiktok" ? 6000 : 2000}
          disabled={locked}
          placeholder="Nhập tin trả lời…"
          onChange={(e) => onEdit({ text: e.target.value })}
          onKeyDown={(e) => {
            if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) {
              e.preventDefault();
              e.currentTarget.form?.requestSubmit();
            }
          }}
          className={cx(FIELD_CONTROL_CLASS, "min-h-16 resize-none")}
        />
      </label>
      {mixed && (
        <p className="text-small text-warning">
          Kênh này gửi ảnh và chữ thành hai tin. Bỏ ảnh hoặc xóa chữ, gửi xong rồi gửi phần còn lại.
        </p>
      )}
      {error && (
        <p role="alert" className="text-small text-danger">
          {error}
        </p>
      )}
      <div className="flex items-center justify-between gap-2">
        {canAttach ? (
          <>
            <input
              ref={file}
              type="file"
              accept={types.join(",")}
              onChange={(e) => void attach(e)}
              className="hidden"
              aria-label="Chọn ảnh gửi kèm"
            />
            <Button variant="secondary" disabled={locked} onClick={() => file.current?.click()}>
              Đính ảnh
            </Button>
          </>
        ) : (
          <span className="text-label text-ink-soft">Kênh này chỉ gửi được chữ.</span>
        )}
        <Button type="submit" disabled={blocked}>
          {sending ? "Đang gửi…" : "Gửi"}
        </Button>
      </div>
    </form>
  );
}

/** Mounted once per conversation (`key`), so nothing typed or loaded for one customer shows up for the next one. */
function CrmPane({
  k,
  channelName,
  thread,
  messages,
  onBooked,
}: {
  k: string;
  channelName: string;
  thread: PemaHubThread;
  messages: PemaHubMessage[];
  onBooked: () => void;
}) {
  const { can } = useSession();
  const threadId = thread.id;
  const load = useCallback(() => pemaHubGetLink({ accountKey: k, threadId }), [k, threadId]);
  const { data, error, loading, reload, refresh } = useLoad<PemaHubCrmLinkView>(load);

  return (
    <div className="space-y-4">
      <Card title="Hồ sơ CRM">
        {error ? (
          <RetryNotice message={error} onRetry={reload} />
        ) : loading && !data ? (
          <Spinner label="Đang tải hồ sơ CRM" />
        ) : (
          data && <LinkSummary view={data} />
        )}
      </Card>
      {can("appointment.write") ? (
        <BookingForm
          k={k}
          channelName={channelName}
          thread={thread}
          messages={messages}
          view={data}
          onBooked={() => {
            refresh();
            onBooked();
          }}
        />
      ) : (
        <Notice>Tài khoản của bạn không có quyền đặt lịch.</Notice>
      )}
    </div>
  );
}

function LinkSummary({ view }: { view: PemaHubCrmLinkView }) {
  const [now] = useState(() => Date.now());
  const link = view.links[0];
  const patient = view.patient;
  const patientId = patient?.id ?? link?.patientId;
  if (!patientId) {
    return (
      <p className="text-body text-ink-soft">
        Hội thoại này chưa gắn với hồ sơ nào. Chốt lịch ở dưới để tạo hồ sơ và gắn luôn.
      </p>
    );
  }
  const upcoming = view.appointments
    .filter(
      (a) => Date.parse(a.starts_at) >= now && a.status !== "cancelled" && a.status !== "missed",
    )
    .sort((a, b) => Date.parse(a.starts_at) - Date.parse(b.starts_at));
  const phone = patient?.phone ?? link?.phone;
  return (
    <div className="space-y-4">
      <div>
        <p className="text-body-lg font-semibold break-words text-ink">
          {patient?.full_name ?? link?.patientName ?? "Khách hàng"}
        </p>
        <p className="text-small text-ink-soft">
          Mã BN {patient?.code ?? link?.patientCode ?? "-"}
          {phone && ` · ${phone}`}
        </p>
        <Link href={`/patients/${patientId}`} className={buttonClass("secondary", "mt-2 w-full")}>
          Mở Patient 360
        </Link>
      </div>
      <div>
        <h3 className="mb-1 text-small font-semibold text-ink">Lịch hẹn sắp tới</h3>
        {upcoming.length === 0 ? (
          <p className="text-small text-ink-soft">Chưa có lịch hẹn.</p>
        ) : (
          <ul className="space-y-1.5">
            {upcoming.map((a) => (
              <li key={a.id} className="rounded-tile bg-tile px-3 py-2 text-small text-ink">
                <span className="font-semibold">{formatDateTime(a.starts_at)}</span> ·{" "}
                {a.duration_min} phút ·{" "}
                {(APPOINTMENT_STATUS_LABEL as Record<string, string>)[a.status] ?? a.status}
              </li>
            ))}
          </ul>
        )}
      </div>
      <div>
        <h3 className="mb-1 text-small font-semibold text-ink">Ảnh đã gửi cho khách</h3>
        {view.pushes.length === 0 ? (
          <p className="text-small text-ink-soft">Chưa gửi ảnh nào.</p>
        ) : (
          <ul className="space-y-1.5">
            {view.pushes.slice(0, 5).map((p) => (
              <li key={p.id} className="rounded-tile bg-tile px-3 py-2 text-small text-ink">
                <span className="font-semibold">{formatDateTime(p.pushedAt)}</span>
                {p.caption && <span className="break-words"> · {p.caption}</span>}
              </li>
            ))}
          </ul>
        )}
      </div>
    </div>
  );
}

type Gender = NonNullable<PemaHubBookInput["gender"]>;

type BookingFields = {
  fullName: string;
  phone: string;
  gender: Gender;
  startsAt: string;
  durationMin: string;
  doctorId: string;
  roomId: string;
  note: string;
};

const GENDERS: { id: Gender; label: string }[] = [
  { id: "unknown", label: "Chưa rõ" },
  { id: "female", label: "Nữ" },
  { id: "male", label: "Nam" },
  { id: "other", label: "Khác" },
];

function BookingForm({
  k,
  channelName,
  thread,
  messages,
  view,
  onBooked,
}: {
  k: string;
  channelName: string;
  thread: PemaHubThread;
  messages: PemaHubMessage[];
  view: PemaHubCrmLinkView | undefined;
  onBooked: () => void;
}) {
  const { push } = useToast();
  // Only what the person typed. Everything else keeps following the chat and the linked patient.
  const [typed, setTyped] = useState<Partial<BookingFields>>({});
  const [tomorrow] = useState(() => `${clinicDateKey(new Date(Date.now() + DAY_MS))}T09:30`);
  const [syncImages, setSyncImages] = useState(true);
  const [confirmed, setConfirmed] = useState(false);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState("");
  const [booked, setBooked] = useState<{ patientId: string; label: string } | null>(null);
  const busy = useRef(false);

  const loadResources = useCallback(
    (signal: AbortSignal) => unwrap(http.GET("/api/v1/resources", { signal })),
    [],
  );
  const resources = useLoad(loadResources);
  const doctors = (resources.data?.doctors ?? []).filter((d) => d.active);
  const rooms = (resources.data?.rooms ?? []).filter((r) => r.active);

  const fields = useMemo<BookingFields>(() => {
    const hints = extractChatHints(messages, thread.name);
    return {
      fullName: view?.patient?.full_name ?? hints.name,
      phone: view?.patient?.phone ?? hints.phone,
      gender: "unknown",
      startsAt: tomorrow,
      durationMin: "30",
      doctorId: "",
      roomId: "",
      note: hints.need,
      ...typed,
    };
  }, [messages, thread.name, view, tomorrow, typed]);

  function edit(patch: Partial<BookingFields>) {
    setTyped((old) => ({ ...old, ...patch }));
    // The tick approves what is on screen: a change has to be approved again.
    setConfirmed(false);
    setError("");
  }

  async function submit(e: FormEvent) {
    e.preventDefault();
    if (busy.current) return;
    const fullName = fields.fullName.trim();
    const phone = fields.phone.replace(/[\s.-]/g, "");
    if (!fullName) return setError("Nhập họ tên khách.");
    if (!/^(\+?84|0)\d{9,10}$/.test(phone))
      return setError("Số điện thoại chưa đúng, ví dụ 0912345678.");
    if (!fields.startsAt) return setError("Chọn ngày giờ hẹn.");
    const startsAt = localInputToIso(fields.startsAt);
    if (Date.parse(startsAt) <= Date.now()) return setError("Giờ hẹn đã qua. Chọn giờ khác.");
    if (!confirmed) return setError("Tick xác nhận trước khi chốt lịch.");
    busy.current = true;
    setSaving(true);
    setError("");
    try {
      const result = await pemaHubBookCrm({
        accountKey: k,
        channelName,
        threadId: thread.id,
        peerName: thread.name,
        fullName,
        phone,
        gender: fields.gender,
        startsAt,
        durationMin: Number(fields.durationMin),
        doctorId: fields.doctorId || null,
        roomId: fields.roomId || null,
        note: fields.note.trim() || null,
        syncImages,
        confirm: true,
      });
      const { patient, appointment, syncedMediaCount } = result;
      const photos = syncedMediaCount > 0 ? `, đã lưu ${syncedMediaCount} ảnh` : "";
      const label = `${patient.full_name} (${patient.code}) hẹn ${formatDateTime(appointment.starts_at)}${photos}`;
      push("success", `Đã chốt lịch: ${label}.`);
      setBooked({ patientId: patient.id, label });
      setTyped({});
      onBooked();
    } catch (err: unknown) {
      setError(
        err instanceof ApiError && err.status === 0
          ? "Mất kết nối khi đang chốt lịch. Kiểm tra lịch hẹn của khách trước khi bấm lại."
          : errorMessage(err),
      );
    } finally {
      busy.current = false;
      setConfirmed(false);
      setSaving(false);
    }
  }

  return (
    <Card
      title="📅 Chốt lịch tư vấn & Tạo hồ sơ CRM"
      subtitle="Điền sẵn từ nội dung chat, kiểm tra lại trước khi chốt."
    >
      {booked && (
        <div className="mb-3">
          <Notice tone="success">
            Đã chốt lịch: {booked.label}.{" "}
            <Link href={`/patients/${booked.patientId}`} className="font-semibold underline">
              Mở Patient 360
            </Link>
          </Notice>
        </div>
      )}
      <form onSubmit={(e) => void submit(e)} noValidate>
        <fieldset disabled={saving} className="min-w-0">
          <Field label="Họ tên" required>
            {(control) => (
              <input
                {...control}
                value={fields.fullName}
                maxLength={120}
                autoComplete="off"
                onChange={(e) => edit({ fullName: e.target.value })}
                className={FIELD_CONTROL_CLASS}
              />
            )}
          </Field>
          <Field label="Số điện thoại" required>
            {(control) => (
              <input
                {...control}
                type="tel"
                value={fields.phone}
                maxLength={20}
                autoComplete="off"
                onChange={(e) => edit({ phone: e.target.value })}
                className={FIELD_CONTROL_CLASS}
              />
            )}
          </Field>
          <Field label="Giới tính">
            {(control) => (
              <select
                {...control}
                value={fields.gender}
                onChange={(e) => edit({ gender: e.target.value as Gender })}
                className={FIELD_CONTROL_CLASS}
              >
                {GENDERS.map((g) => (
                  <option key={g.id} value={g.id}>
                    {g.label}
                  </option>
                ))}
              </select>
            )}
          </Field>
          <Field label="Ngày giờ hẹn" hint="Theo giờ Việt Nam" required>
            {(control) => (
              <input
                {...control}
                type="datetime-local"
                value={fields.startsAt}
                onChange={(e) => edit({ startsAt: e.target.value })}
                className={FIELD_CONTROL_CLASS}
              />
            )}
          </Field>
          <Field label="Thời lượng">
            {(control) => (
              <select
                {...control}
                value={fields.durationMin}
                onChange={(e) => edit({ durationMin: e.target.value })}
                className={FIELD_CONTROL_CLASS}
              >
                {["15", "30", "45", "60", "90"].map((minutes) => (
                  <option key={minutes} value={minutes}>
                    {minutes} phút
                  </option>
                ))}
              </select>
            )}
          </Field>
          <Field label="Bác sĩ">
            {(control) => (
              <select
                {...control}
                value={fields.doctorId}
                onChange={(e) => edit({ doctorId: e.target.value })}
                className={FIELD_CONTROL_CLASS}
              >
                <option value="">Chưa chọn</option>
                {doctors.map((d) => (
                  <option key={d.user_id} value={d.user_id}>
                    {d.name}
                  </option>
                ))}
              </select>
            )}
          </Field>
          <Field label="Phòng">
            {(control) => (
              <select
                {...control}
                value={fields.roomId}
                onChange={(e) => edit({ roomId: e.target.value })}
                className={FIELD_CONTROL_CLASS}
              >
                <option value="">Chưa chọn</option>
                {rooms.map((r) => (
                  <option key={r.id} value={r.id}>
                    {r.name}
                  </option>
                ))}
              </select>
            )}
          </Field>
          {resources.error && (
            <div className="mb-3.5">
              <RetryNotice
                message={`Chưa tải được bác sĩ và phòng: ${resources.error}`}
                onRetry={resources.reload}
              />
            </div>
          )}
          <Field label="Nhu cầu / ghi chú">
            {(control) => (
              <textarea
                {...control}
                value={fields.note}
                maxLength={500}
                onChange={(e) => edit({ note: e.target.value })}
                className={cx(FIELD_CONTROL_CLASS, "min-h-20 resize-y")}
              />
            )}
          </Field>
          <label className="flex min-h-11 items-center gap-2 text-body text-ink">
            <input
              type="checkbox"
              checked={syncImages}
              onChange={(e) => {
                setSyncImages(e.target.checked);
                setConfirmed(false);
              }}
              className="h-4 w-4 shrink-0"
            />
            Lưu ảnh khách gửi vào hồ sơ
          </label>
          <label className="flex min-h-11 items-center gap-2 text-body text-ink">
            <input
              type="checkbox"
              checked={confirmed}
              onChange={(e) => {
                // Freeze what is being approved: a message arriving now must not change the prefilled fields.
                if (e.target.checked) setTyped(fields);
                setConfirmed(e.target.checked);
                setError("");
              }}
              className="h-4 w-4 shrink-0"
            />
            Tôi đã kiểm tra thông tin và xác nhận chốt lịch
          </label>
          {error && (
            <p role="alert" className="mt-1 text-small text-danger">
              {error}
            </p>
          )}
          <Button type="submit" disabled={saving || !confirmed} className="mt-2 w-full">
            {saving ? "Đang chốt lịch…" : "Chốt lịch và tạo hồ sơ"}
          </Button>
        </fieldset>
      </form>
    </Card>
  );
}
