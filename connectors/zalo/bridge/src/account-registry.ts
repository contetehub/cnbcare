// ported from: src/zalo/account-manager.ts (the `attachAccount` / `stopAccount` / running registry part)
// Deviations: there is no account store and no scheduler here: the accounts are driven over HTTP by the
// connector API, a credential arrives in the `start` call and lives only in zca-js' own memory, and what the
// original did in-process (message handling, friend events) is sent to the API as signed events.
import { ThreadType } from "zca-js";
import type { BridgeConfig } from "./config.js";
import type { BridgeEvent, EventPublisher, AccountStateEventState } from "./event-publisher.js";
import { normalizeFriendEvent } from "./friends.js";
import { createLogger, errorInfo } from "./logger.js";
import { ON_DINH_MS } from "./reconnect-planner.js";
import { AccountSafety } from "./safety.js";
import { createTypingFilter } from "./typing.js";
import { startListener, type ListenerReport } from "./zalo-listener.js";
import type { Credential, Gateway, ZaloApi, ZaloSession } from "./zalo-types.js";

const log = createLogger("account-registry");

export type AccountState =
  | "stopped"
  | "connecting"
  | "connected"
  | "disconnected"
  | "session_dead"
  | "logged_out"
  | "blocked";

type ListenerState = Exclude<AccountState, "blocked">;

/** States in which the session is unusable: sends are refused as `not_running`. */
const UNUSABLE: ReadonlySet<ListenerState> = new Set(["stopped", "session_dead", "logged_out"]);

/** Số tin nhắn nhóm tối đa giữ trong bộ đệm vòng RAM cho mỗi khóa `accountId:threadId`. */
const MAX_BUFFERED_GROUP_MESSAGES = 300;

/** Số sự kiện realtime tối đa giữ trong bộ đệm vòng RAM cho mỗi tài khoản. */
const MAX_BUFFERED_EVENTS = 200;

/** Nhóm sự kiện realtime quan trọng được đẩy tiếp qua webhook `realtime_event`. */
const PUBLISHED_REALTIME_EVENT_KINDS: ReadonlySet<string> = new Set([
  "reaction",
  "undo",
  "group_event",
]);

/** Sự kiện realtime đã chuẩn hóa sơ bộ để lưu bộ đệm vòng RAM theo từng tài khoản. */
export type BufferedRealtimeEvent = {
  seq: number;
  kind: string;
  ts_ms: number;
  thread_id: string;
  is_group: boolean;
  sender_id: string;
  data: unknown;
};

/** Tin nhắn nhóm đã chuẩn hóa để lưu bộ đệm vòng và trả về qua `/group-history`. */
export type BufferedGroupMessage = {
  msg_id: string;
  cli_msg_id: string;
  sender_id: string;
  sender_name: string;
  is_self: boolean;
  ts_ms: number;
  msg_type: string;
  text: string;
  quote: { sender_name: string; text: string } | null;
};

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null;
}

function pickFirstString(...values: unknown[]): string {
  for (const value of values) {
    if (typeof value === "string") {
      const trimmed = value.trim();
      if (trimmed.length > 0) return trimmed;
    } else if (typeof value === "number" && Number.isFinite(value)) {
      return String(value);
    }
  }
  return "";
}

function pickPositiveTimestamp(fallback: number, ...values: unknown[]): number {
  for (const value of values) {
    if (typeof value === "number" && Number.isFinite(value) && value > 0) {
      return value;
    }
    if (typeof value === "string" && value.trim().length > 0) {
      const parsed = Number(value);
      if (Number.isFinite(parsed) && parsed > 0) return parsed;
    }
  }
  return fallback;
}

/**
 * Khóa khử trùng tin nhắn nhóm: ưu tiên `msg_id`, fallback sang `cli_msg_id` khi `msg_id` rỗng.
 *
 * @param message Tin nhắn nhóm đã chuẩn hóa.
 * @returns Khóa khử trùng hoặc chuỗi rỗng nếu không có cả hai mã.
 */
export function groupMessageDedupeKey(message: BufferedGroupMessage): string {
  if (message.msg_id.length > 0) return `m:${message.msg_id}`;
  if (message.cli_msg_id.length > 0) return `c:${message.cli_msg_id}`;
  return "";
}

/**
 * Chuẩn hóa đối tượng `Message` từ zca-js thành `BufferedGroupMessage` cùng `threadId`.
 *
 * @param raw Đối tượng tin nhắn thô từ listener hoặc `getGroupChatHistory`.
 * @returns Đối tượng chứa `threadId` và `message`, hoặc `null` nếu dữ liệu không phải object.
 */
export function normalizeGroupMessage(
  raw: unknown,
): { threadId: string; message: BufferedGroupMessage } | null {
  if (!isRecord(raw)) return null;
  const data = isRecord(raw.data) ? raw.data : undefined;
  const threadId = String(raw.threadId ?? data?.idTo ?? "").trim();
  const msg_id = String(data?.msgId ?? "");
  const cli_msg_id = String(data?.cliMsgId ?? "");
  const sender_id = String(data?.uidFrom ?? "");
  const sender_name = typeof data?.dName === "string" ? data.dName.trim() : "";
  const is_self = Boolean(raw.isSelf);
  const ts_ms = Number(data?.ts ?? 0) || 0;
  const msg_type = String(data?.msgType ?? "");

  let text = "[media/đính kèm]";
  const content = data?.content;
  if (typeof content === "string") {
    text = content;
  } else if (isRecord(content) && typeof content.title === "string") {
    text = content.title;
  }

  const rawQuote = data?.quote;
  const quote = isRecord(rawQuote)
    ? {
        sender_name: String(rawQuote.fromD ?? ""),
        text: String(rawQuote.msg ?? ""),
      }
    : null;

  return {
    threadId,
    message: {
      msg_id,
      cli_msg_id,
      sender_id,
      sender_name,
      is_self,
      ts_ms,
      msg_type,
      text,
      quote,
    },
  };
}

function isGroupRawMessage(raw: unknown): boolean {
  if (!isRecord(raw)) return false;
  return raw.type === ThreadType.Group || raw.type === 1;
}

export class ManagedAccount {
  listenerState: ListenerState = "stopped";
  api: ZaloApi | null = null;
  ownId: string | null = null;
  /** Identifies the current attachment; callbacks of an older one see a different token and stop. */
  token: symbol | null = null;
  stopListener: (() => void) | null = null;
  stableTimer: ReturnType<typeof setTimeout> | null = null;
  /** The last state sent to the API, to send changes only. */
  reportedState: AccountStateEventState | null = null;

  constructor(
    readonly id: string,
    readonly safety: AccountSafety,
  ) {}

  /** `blocked` wins over the listener state while the account is running. */
  get state(): AccountState {
    if (this.listenerState === "stopped") return "stopped";
    return this.safety.blocked ? "blocked" : this.listenerState;
  }

  /** The session can send (the websocket may be down: sends are HTTP calls). */
  get canSend(): boolean {
    return this.api !== null && !UNUSABLE.has(this.listenerState);
  }
}

export type AccountSummary = {
  account_id: string;
  state: AccountState;
  own_id: string | null;
  proactive_sent_today: number;
};

export type AccountManagerDeps = {
  config: BridgeConfig;
  gateway: Gateway;
  publisher: EventPublisher;
  now?: () => number;
  /** A connection counts (and is reported) as connected after this long. Default: the planner's ON_DINH_MS. */
  stableMs?: number;
};

export class AccountManager {
  private readonly accounts = new Map<string, ManagedAccount>();
  private readonly locks = new Map<string, Promise<unknown>>();
  private readonly groupMessageBuffers = new Map<string, BufferedGroupMessage[]>();
  private readonly eventBuffers = new Map<string, BufferedRealtimeEvent[]>();
  private eventSeq = 0;
  private readonly now: () => number;
  private readonly stableMs: number;

  constructor(private readonly deps: AccountManagerDeps) {
    this.now = deps.now ?? (() => Date.now());
    this.stableMs = deps.stableMs ?? ON_DINH_MS;
  }

  get(accountId: string): ManagedAccount | undefined {
    return this.accounts.get(accountId);
  }

  /**
   * Trả danh sách tin nhắn nhóm gần nhất đang được giữ trong bộ đệm vòng RAM.
   *
   * @param accountId Mã tài khoản Zalo.
   * @param threadId Mã nhóm Zalo.
   * @returns Bản sao danh sách tin nhắn nhóm đã chuẩn hóa.
   */
  getBufferedGroupMessages(accountId: string, threadId: string): BufferedGroupMessage[] {
    const buffer = this.groupMessageBuffers.get(`${accountId}:${threadId}`);
    return buffer ? [...buffer] : [];
  }

  /**
   * Trả danh sách sự kiện realtime gần nhất trong bộ đệm vòng RAM của một tài khoản,
   * sắp xếp mới nhất trước theo `seq` giảm dần.
   */
  getBufferedEvents(accountId: string, kind?: string, limit = 50): BufferedRealtimeEvent[] {
    const buffer = this.eventBuffers.get(accountId);
    if (!buffer || buffer.length === 0) return [];
    const trimmedKind = kind?.trim() ?? "";
    const filtered =
      trimmedKind.length > 0 ? buffer.filter((event) => event.kind === trimmedKind) : [...buffer];
    const safeLimit = Number.isFinite(limit) ? Math.floor(limit) : 50;
    const capped = Math.min(Math.max(safeLimit, 1), MAX_BUFFERED_EVENTS);
    filtered.sort((a, b) => b.seq - a.seq);
    return filtered.slice(0, capped);
  }

  private recordRealtimeEvent(
    accountId: string,
    kind: string,
    payload: unknown,
  ): BufferedRealtimeEvent {
    const sample = Array.isArray(payload)
      ? isRecord(payload[0])
        ? payload[0]
        : undefined
      : isRecord(payload)
        ? payload
        : undefined;
    const inner = sample && isRecord(sample.data) ? sample.data : undefined;
    const firstReaction =
      sample && Array.isArray(sample.reactions) && isRecord(sample.reactions[0])
        ? sample.reactions[0]
        : undefined;
    const firstReactionData =
      firstReaction && isRecord(firstReaction.data) ? firstReaction.data : undefined;

    const thread_id = pickFirstString(
      sample?.threadId,
      sample?.thread_id,
      sample?.idTo,
      sample?.groupId,
      sample?.group_id,
      inner?.threadId,
      inner?.idTo,
      inner?.groupId,
      inner?.group_id,
      firstReaction?.threadId,
      firstReactionData?.idTo,
    );
    const is_group =
      kind === "group_event" ||
      sample?.isGroup === true ||
      sample?.is_group === true ||
      sample?.type === ThreadType.Group ||
      sample?.type === 1 ||
      firstReaction?.isGroup === true;
    const sender_id = pickFirstString(
      sample?.uidFrom,
      sample?.actorId,
      sample?.fromUid,
      sample?.sourceId,
      inner?.uidFrom,
      inner?.actorId,
      inner?.fromUid,
      inner?.sourceId,
      inner?.creatorId,
      firstReactionData?.uidFrom,
    );
    const ts_ms = pickPositiveTimestamp(
      this.now(),
      sample?.ts,
      sample?.time,
      inner?.ts,
      inner?.time,
      inner?.mSTs,
      firstReactionData?.ts,
    );

    this.eventSeq += 1;
    const entry: BufferedRealtimeEvent = {
      seq: this.eventSeq,
      kind,
      ts_ms,
      thread_id,
      is_group,
      sender_id,
      data: payload,
    };

    let buffer = this.eventBuffers.get(accountId);
    if (!buffer) {
      buffer = [];
      this.eventBuffers.set(accountId, buffer);
    }
    buffer.push(entry);
    if (buffer.length > MAX_BUFFERED_EVENTS) {
      buffer.splice(0, buffer.length - MAX_BUFFERED_EVENTS);
    }
    return entry;
  }

  private recordGroupMessage(accountId: string, raw: unknown): void {
    if (!isGroupRawMessage(raw)) return;
    const normalized = normalizeGroupMessage(raw);
    if (!normalized || normalized.threadId.length === 0) return;

    const bufferKey = `${accountId}:${normalized.threadId}`;
    let buffer = this.groupMessageBuffers.get(bufferKey);
    if (!buffer) {
      buffer = [];
      this.groupMessageBuffers.set(bufferKey, buffer);
    }

    const dedupeKey = groupMessageDedupeKey(normalized.message);
    if (dedupeKey.length > 0) {
      const existingIndex = buffer.findIndex((item) => groupMessageDedupeKey(item) === dedupeKey);
      if (existingIndex !== -1) {
        buffer[existingIndex] = normalized.message;
        return;
      }
    }

    buffer.push(normalized.message);
    if (buffer.length > MAX_BUFFERED_GROUP_MESSAGES) {
      buffer.sort((a, b) => a.ts_ms - b.ts_ms);
      buffer.splice(0, buffer.length - MAX_BUFFERED_GROUP_MESSAGES);
    }
  }

  /** Accounts that are not stopped (the `accounts` count of /health). */
  activeCount(): number {
    return [...this.accounts.values()].filter((account) => account.state !== "stopped").length;
  }

  list(): AccountSummary[] {
    return [...this.accounts.values()].map((account) => ({
      account_id: account.id,
      state: account.state,
      own_id: account.ownId,
      proactive_sent_today: account.safety.proactiveSentToday(),
    }));
  }

  /**
   * Log in with the credential and start the listener. Replaces a running account of the same id (stop
   * first). A start is the operator's decision, so it also clears the breaker (`blocked`). The
   * credential is passed to zca-js and not kept anywhere else.
   */
  start(accountId: string, credential: Credential): Promise<{ ownId: string }> {
    return this.runExclusive(accountId, async () => {
      this.stopNow(accountId);
      const account = this.getOrCreate(accountId);
      account.listenerState = "connecting";
      try {
        const session = await this.deps.gateway.login(credential);
        this.attachSession(account, session, false);
        return { ownId: session.ownId };
      } catch (err) {
        this.stopNow(accountId);
        throw err;
      }
    });
  }

  /** Attach the session of a successful QR login and tell the API the new credential. */
  attachFromQr(accountId: string, session: ZaloSession): Promise<void> {
    return this.runExclusive(accountId, async () => {
      this.stopNow(accountId);
      this.attachSession(this.getOrCreate(accountId), session, true);
    });
  }

  stop(accountId: string): Promise<void> {
    return this.runExclusive(accountId, async () => {
      this.stopNow(accountId);
    });
  }

  async stopAll(): Promise<void> {
    await Promise.all([...this.accounts.keys()].map((accountId) => this.stop(accountId)));
  }

  /** The breaker just opened for this account: tell the API (the listener keeps running). */
  reportBlocked(account: ManagedAccount): void {
    this.publishState(account, "blocked", "send_rejected_repeatedly");
  }

  private getOrCreate(accountId: string): ManagedAccount {
    const existing = this.accounts.get(accountId);
    if (existing) return existing;
    const { config } = this.deps;
    const safety = new AccountSafety(
      {
        maxSendsPerMinute: config.maxSendsPerMinutePerAccount,
        maxProactivePerDay: config.maxProactivePerDayPerAccount,
        blockAfterRejectedSends: config.blockAfterRejectedSends,
        timeZone: config.timezone,
      },
      this.now,
    );
    const account = new ManagedAccount(accountId, safety);
    this.accounts.set(accountId, account);
    return account;
  }

  private attachSession(
    account: ManagedAccount,
    session: ZaloSession,
    announceCredential: boolean,
  ): void {
    const token = Symbol(account.id);
    account.safety.clearBlocked();
    account.api = session.api;
    account.ownId = session.ownId;
    account.token = token;
    account.listenerState = "connecting";
    account.reportedState = null;
    const target = { accountId: account.id };
    const current = (): boolean => account.token === token;
    const typingEvent = createTypingFilter(this.now);

    if (announceCredential) {
      this.deps.publisher.publish(target, {
        type: "credential_updated",
        credential: session.exportCredential(),
      });
    }

    try {
      account.stopListener = startListener(
        account.id,
        session.api,
        (message) => {
          if (!current()) return;
          this.recordGroupMessage(account.id, message);
          this.deps.publisher.publish(target, {
            type: "message",
            self_id: session.ownId,
            message,
          });
        },
        (event) => {
          if (!current()) return;
          const normalized = normalizeFriendEvent(event);
          this.recordRealtimeEvent(account.id, "friend_event", normalized);
          this.deps.publisher.publish(target, {
            type: "friend_event",
            event: normalized,
          });
        },
        {
          onReport: (report) => {
            if (!current()) return;
            this.onListenerReport(account, report);
          },
          onTyping: (typing) => {
            if (!current()) return;
            const event = typingEvent(typing);
            if (event === null) return;
            this.deps.publisher.publish(target, event);
          },
          onOldMessages: (messages) => {
            if (!current()) return;
            for (const message of messages) {
              this.recordGroupMessage(account.id, message);
              this.deps.publisher.publish(target, {
                type: "message",
                self_id: session.ownId,
                message,
                catchup: true,
              });
            }
          },
          onRealtimeEvent: (kind, payload) => {
            if (!current()) return;
            const recorded = this.recordRealtimeEvent(account.id, kind, payload);
            if (PUBLISHED_REALTIME_EVENT_KINDS.has(kind)) {
              this.deps.publisher.publish(target, {
                type: "realtime_event",
                event_kind: kind,
                thread_id: recorded.thread_id,
                is_group: recorded.is_group,
                sender_id: recorded.sender_id,
                ts_ms: recorded.ts_ms,
                data: recorded.data,
              });
            }
          },
          now: this.now,
        },
      );
    } catch (err) {
      log.error({ accountId: account.id, ...errorInfo(err) }, "Listener did not start");
      this.stopNow(account.id);
      throw err;
    }
  }

  private onListenerReport(account: ManagedAccount, report: ListenerReport): void {
    if (report.state === "connected") {
      this.onConnected(account);
      return;
    }
    this.clearStableTimer(account);
    if (report.state === "disconnected") {
      // A terminal verdict stays until a stable connection replaces it.
      if (account.listenerState === "session_dead" || account.listenerState === "logged_out")
        return;
      account.listenerState = "disconnected";
      // Only a state the API was told is connected needs a "disconnected": flaps never were connected.
      if (account.reportedState === "connected") {
        this.publishState(account, "disconnected", report.reason);
      }
      return;
    }
    account.listenerState = report.state;
    this.publishState(account, report.state, report.reason);
  }

  private onConnected(account: ManagedAccount): void {
    account.listenerState = "connected";
    this.clearStableTimer(account);
    const token = account.token;
    account.stableTimer = setTimeout(() => {
      account.stableTimer = null;
      if (account.token !== token || account.listenerState !== "connected") return;
      if (account.safety.blocked) return;
      this.publishState(account, "connected", "connected");
    }, this.stableMs);
    account.stableTimer.unref?.();
  }

  private clearStableTimer(account: ManagedAccount): void {
    if (!account.stableTimer) return;
    clearTimeout(account.stableTimer);
    account.stableTimer = null;
  }

  private publishState(
    account: ManagedAccount,
    state: AccountStateEventState,
    reason: string,
  ): void {
    if (account.reportedState === state) return;
    account.reportedState = state;
    const event: BridgeEvent = { type: "account_state", state, reason };
    this.deps.publisher.publish({ accountId: account.id }, event);
  }

  private stopNow(accountId: string): void {
    const account = this.accounts.get(accountId);
    if (!account) return;
    account.token = null;
    this.clearStableTimer(account);
    account.stopListener?.();
    account.stopListener = null;
    account.api = null;
    account.listenerState = "stopped";
    account.reportedState = null;
  }

  /** One operation at a time per account (start while a start is logging in must not interleave). */
  private runExclusive<T>(accountId: string, task: () => Promise<T>): Promise<T> {
    const previous = this.locks.get(accountId) ?? Promise.resolve();
    const run = previous.then(task);
    const tail = run.then(
      () => undefined,
      () => undefined,
    );
    this.locks.set(accountId, tail);
    void tail.then(() => {
      if (this.locks.get(accountId) === tail) this.locks.delete(accountId);
    });
    return run;
  }
}
