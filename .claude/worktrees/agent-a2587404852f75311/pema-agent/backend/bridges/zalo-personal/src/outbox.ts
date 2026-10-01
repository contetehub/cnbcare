import type { SafetySettings } from './config.js';
import type { BridgeEvent, BridgeState, GuardCode } from './events.js';
import { EVENT_SCHEMA } from './events.js';
import type { Logger } from './log.js';
import { inSendWindow, randomGapMs, toVnIso, vnClock } from './safety.js';
import type { PersistedState } from './store.js';

export const MAX_TEXT_LENGTH = 2000;
const REPLY_MIN_GAP_SECONDS = 1;
const REPLY_MAX_GAP_SECONDS = 4;
const MAX_REMEMBERED_JOBS = 1000;

export interface ZaloSender {
  sendText(threadId: string, text: string): Promise<{ messageId: string | null }>;
}

export interface OutboxDeps {
  state: PersistedState;
  saveState: () => Promise<void>;
  defaults: SafetySettings;
  gateway: ZaloSender;
  /** Friend, or has messaged this account before. */
  isReachable: (zaloId: string) => Promise<boolean>;
  connectionState: () => BridgeState;
  emit: (event: BridgeEvent) => void;
  /** Called when sends keep failing, a sign the account is locked or rate limited. */
  onRepeatedFailure: (reason: string) => void;
  maxConsecutiveFailures: number;
  log: Logger;
  now: () => Date;
  random: () => number;
  /** Must resolve (not reject) as soon as the signal aborts. */
  sleep: (ms: number, signal: AbortSignal) => Promise<void>;
  newId: () => string;
}

export type JobStatus = 'queued' | 'sending' | 'sent' | 'failed' | 'rejected';

interface Job {
  id: string;
  lane: Lane;
  zaloId: string;
  text: string;
  proactive: boolean;
  status: JobStatus;
  errorCode: GuardCode | null;
  externalMessageId: string | null;
  createdAt: string;
  updatedAt: string;
}

export interface PublicJob {
  job_id: string;
  status: JobStatus;
  proactive: boolean;
  external_message_id: string | null;
  error_code: GuardCode | null;
  created_at: string;
  updated_at: string;
}

export type SubmitResult =
  | { ok: true; job: PublicJob }
  | { ok: false; code: GuardCode; message: string };

interface Lane {
  name: 'proactive' | 'reply';
  /** Jobs waiting for their turn. Replaced (never mutated) on every change. */
  pending: readonly Job[];
  /** Jobs run one after another by chaining onto this promise. */
  tail: Promise<void>;
  lastSentAt: number | null;
}

function newLane(name: Lane['name']): Lane {
  return { name, pending: [], tail: Promise.resolve(), lastSentAt: null };
}

const GUARD_MESSAGES: Record<GuardCode, string> = {
  channel_kill_switch_on: 'Kill switch is on',
  channel_daily_cap_reached: 'Daily proactive cap reached',
  channel_outside_send_window: 'Outside the configured send window',
  channel_recipient_not_reachable: 'Recipient is not a friend and never messaged this account',
  channel_unavailable: 'Zalo session is not connected',
  validation_failed: 'Invalid message',
};

/**
 * Every outbound Zalo message goes through here. Order of guards for a send request:
 * connection, kill switch, (proactive only) send window and daily cap, recipient reachability.
 * Proactive messages wait in a queue with a random gap of minGap..maxGap seconds between sends and
 * are checked again right before delivery, so a kill switch or the end of the working day stops
 * the whole backlog (those jobs are reported as rejected and fall back to manual sending).
 * Replies to a patient who just wrote are not proactive: they skip cap, window and the long gap,
 * but never the kill switch or the reachability rule.
 */
export class Outbox {
  private readonly proactive = newLane('proactive');
  private readonly reply = newLane('reply');
  private readonly jobs = new Map<string, Job>();
  private abort = new AbortController();
  private consecutiveFailures = 0;

  constructor(private readonly deps: OutboxDeps) {}

  safety(): SafetySettings {
    return { ...this.deps.defaults, ...this.deps.state.safety };
  }

  async updateSafety(update: Partial<SafetySettings>): Promise<SafetySettings> {
    const next = { ...this.safety(), ...update };
    if (next.minGapSeconds > next.maxGapSeconds) {
      throw new RangeError('minGapSeconds must not exceed maxGapSeconds');
    }
    this.deps.state.safety = next;
    await this.deps.saveState();
    return next;
  }

  killSwitchOn(): boolean {
    return this.deps.state.killSwitch.on;
  }

  /** Instant: queued messages are cancelled and the gap timer is interrupted. */
  async setKillSwitch(on: boolean, reason: string | null): Promise<void> {
    this.deps.state.killSwitch = { on, reason, changedAt: toVnIso(this.deps.now()) };
    await this.deps.saveState();
    this.deps.log.warn('kill_switch', { on });
    if (!on) return;
    this.abort.abort();
    this.abort = new AbortController();
    [this.proactive, this.reply].forEach((lane) => {
      const cancelled = lane.pending;
      lane.pending = [];
      cancelled.forEach((job) => {
        this.reject(job, 'channel_kill_switch_on');
      });
    });
  }

  proactiveSentToday(): number {
    const counter = this.deps.state.counter;
    return counter.date === vnClock(this.deps.now()).dateKey ? counter.count : 0;
  }

  status(): {
    kill_switch_on: boolean;
    kill_switch_reason: string | null;
    kill_switch_changed_at: string | null;
    proactive_sent_today: number;
    queue_depth: { proactive: number; reply: number };
    safety: SafetySettings;
  } {
    const killSwitch = this.deps.state.killSwitch;
    return {
      kill_switch_on: killSwitch.on,
      kill_switch_reason: killSwitch.reason,
      kill_switch_changed_at: killSwitch.changedAt,
      proactive_sent_today: this.proactiveSentToday(),
      queue_depth: { proactive: this.proactive.pending.length, reply: this.reply.pending.length },
      safety: this.safety(),
    };
  }

  getJob(id: string): PublicJob | null {
    const job = this.jobs.get(id);
    return job ? toPublic(job) : null;
  }

  /** Resolves when both lanes are empty. Used by tests and graceful shutdown. */
  async whenIdle(): Promise<void> {
    await Promise.all([this.proactive.tail, this.reply.tail]);
  }

  async submit(request: {
    conversationRef: string;
    text: string;
    proactive: boolean;
  }): Promise<SubmitResult> {
    const text = request.text;
    if (text.trim().length === 0 || text.length > MAX_TEXT_LENGTH || request.conversationRef === '') {
      return denied('validation_failed');
    }
    const early = this.precheck(request.proactive);
    if (early) return denied(early);

    if (this.safety().requiresFriend) {
      const reachable = await this.deps.isReachable(request.conversationRef);
      if (!reachable) return denied('channel_recipient_not_reachable');
    }
    // State may have changed while awaiting reachability: check again, then reserve synchronously.
    const late = this.precheck(request.proactive);
    if (late) return denied(late);

    if (request.proactive) await this.reserveProactive();
    const lane = request.proactive ? this.proactive : this.reply;
    const stamp = toVnIso(this.deps.now());
    const job: Job = {
      id: this.deps.newId(),
      lane,
      zaloId: request.conversationRef,
      text,
      proactive: request.proactive,
      status: 'queued',
      errorCode: null,
      externalMessageId: null,
      createdAt: stamp,
      updatedAt: stamp,
    };
    this.remember(job);
    this.enqueue(lane, job);
    return { ok: true, job: toPublic(job) };
  }

  private precheck(proactive: boolean): GuardCode | null {
    if (this.deps.connectionState() !== 'connected') return 'channel_unavailable';
    if (this.deps.state.killSwitch.on) return 'channel_kill_switch_on';
    if (!proactive) return null;
    const safety = this.safety();
    const clock = vnClock(this.deps.now());
    if (!inSendWindow(clock.minutes, safety.windowStart, safety.windowEnd)) {
      return 'channel_outside_send_window';
    }
    if (this.proactiveSentToday() >= safety.dailyCap) return 'channel_daily_cap_reached';
    return null;
  }

  private async reserveProactive(): Promise<void> {
    const dateKey = vnClock(this.deps.now()).dateKey;
    const counter = this.deps.state.counter;
    this.deps.state.counter =
      counter.date === dateKey
        ? { date: dateKey, count: counter.count + 1 }
        : { date: dateKey, count: 1 };
    await this.deps.saveState();
  }

  private refundProactive(): void {
    const counter = this.deps.state.counter;
    if (counter.count > 0) {
      this.deps.state.counter = { date: counter.date, count: counter.count - 1 };
      void this.deps.saveState().catch(() => {
        this.deps.log.error('state_save_failed');
      });
    }
  }

  private remember(job: Job): void {
    this.jobs.set(job.id, job);
    if (this.jobs.size <= MAX_REMEMBERED_JOBS) return;
    const finished = [...this.jobs.values()].filter(isFinished);
    const surplus = this.jobs.size - MAX_REMEMBERED_JOBS;
    finished.slice(0, surplus).forEach((old) => this.jobs.delete(old.id));
  }

  private enqueue(lane: Lane, job: Job): void {
    lane.pending = [...lane.pending, job];
    lane.tail = lane.tail.then(() => this.process(lane, job)).catch(() => {
      this.deps.log.error('outbox_unexpected_error', { lane: lane.name });
    });
  }

  private gapMs(lane: Lane): number {
    if (lane.name === 'reply') {
      return randomGapMs(REPLY_MIN_GAP_SECONDS, REPLY_MAX_GAP_SECONDS, this.deps.random);
    }
    const safety = this.safety();
    return randomGapMs(safety.minGapSeconds, safety.maxGapSeconds, this.deps.random);
  }

  private async waitForGap(lane: Lane): Promise<void> {
    if (lane.lastSentAt === null) return;
    const wait = this.gapMs(lane) - (this.deps.now().getTime() - lane.lastSentAt);
    if (wait > 0) await this.deps.sleep(wait, this.abort.signal);
  }

  private async process(lane: Lane, job: Job): Promise<void> {
    if (job.status !== 'queued') return; // cancelled before its turn
    await this.waitForGap(lane);
    if (job.status !== 'queued') return; // cancelled while waiting (kill switch)
    lane.pending = lane.pending.filter((candidate) => candidate !== job);
    const blocked = this.precheck(job.proactive);
    if (blocked) {
      this.reject(job, blocked);
      return;
    }
    await this.deliver(job, lane);
  }

  private async deliver(job: Job, lane: Lane): Promise<void> {
    this.update(job, 'sending', null);
    try {
      const result = await this.deps.gateway.sendText(job.zaloId, job.text);
      job.externalMessageId = result.messageId;
      this.consecutiveFailures = 0;
      this.finish(job, 'sent', null);
    } catch (error) {
      this.consecutiveFailures += 1;
      this.deps.log.warn('send_failed', {
        lane: lane.name,
        error: error instanceof Error ? error.name : 'unknown',
        consecutive: this.consecutiveFailures,
      });
      this.finish(job, 'failed', 'channel_unavailable');
      if (this.consecutiveFailures >= this.deps.maxConsecutiveFailures) {
        this.deps.onRepeatedFailure('consecutive_send_failures');
      }
    } finally {
      lane.lastSentAt = this.deps.now().getTime();
    }
  }

  private reject(job: Job, code: GuardCode): void {
    if (job.proactive) this.refundProactive();
    this.finish(job, 'rejected', code);
  }

  private update(job: Job, status: JobStatus, code: GuardCode | null): void {
    job.status = status;
    job.errorCode = code;
    job.updatedAt = toVnIso(this.deps.now());
  }

  private finish(job: Job, status: 'sent' | 'failed' | 'rejected', code: GuardCode | null): void {
    this.update(job, status, code);
    job.text = ''; // do not keep message bodies in memory longer than needed
    this.deps.emit({
      schema: EVENT_SCHEMA,
      type: 'delivery',
      job_id: job.id,
      status,
      external_message_id: job.externalMessageId,
      error_code: code,
      occurred_at: job.updatedAt,
    });
  }
}

function isFinished(job: Job): boolean {
  return job.status !== 'queued' && job.status !== 'sending';
}

function denied(code: GuardCode): SubmitResult {
  return { ok: false, code, message: GUARD_MESSAGES[code] };
}

function toPublic(job: Job): PublicJob {
  return {
    job_id: job.id,
    status: job.status,
    proactive: job.proactive,
    external_message_id: job.externalMessageId,
    error_code: job.errorCode,
    created_at: job.createdAt,
    updated_at: job.updatedAt,
  };
}
