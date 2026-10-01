import type { BridgeEvent } from './events.js';
import type { Logger } from './log.js';

export type PostFn = (url: string, init: RequestInit) => Promise<{ ok: boolean; status: number }>;

export interface BeClientOptions {
  url: string;
  token: string;
  log: Logger;
  post?: PostFn;
  sleep?: (ms: number) => Promise<void>;
  /** Wait before each retry; the number of entries is the number of retries. */
  retryDelaysMs?: readonly number[];
  maxPending?: number;
}

const DEFAULT_RETRY_DELAYS_MS = [1000, 2000, 4000, 8000, 16000, 30000, 60000, 60000] as const;
const DEFAULT_MAX_PENDING = 1000;
const REQUEST_TIMEOUT_MS = 10_000;

const defaultPost: PostFn = (url, init) =>
  fetch(url, { ...init, signal: AbortSignal.timeout(REQUEST_TIMEOUT_MS) });

const defaultSleep = (ms: number): Promise<void> =>
  new Promise((resolve) => {
    setTimeout(resolve, ms);
  });

/**
 * Delivers events to the BE webhook in order, retrying with backoff. Events are held in memory
 * only (message text is patient data and is never written to disk by the bridge), so a BE outage
 * longer than the retry budget loses the event; that is logged as a count, never as content.
 */
export class BeClient {
  private tail: Promise<void> = Promise.resolve();
  private pending = 0;
  private readonly post: PostFn;
  private readonly sleep: (ms: number) => Promise<void>;
  private readonly retryDelaysMs: readonly number[];
  private readonly maxPending: number;

  constructor(private readonly options: BeClientOptions) {
    this.post = options.post ?? defaultPost;
    this.sleep = options.sleep ?? defaultSleep;
    this.retryDelaysMs = options.retryDelaysMs ?? DEFAULT_RETRY_DELAYS_MS;
    this.maxPending = options.maxPending ?? DEFAULT_MAX_PENDING;
  }

  publish(event: BridgeEvent): void {
    if (this.pending >= this.maxPending) {
      this.options.log.error('be_event_dropped', { reason: 'queue_full', type: event.type });
      return;
    }
    this.pending += 1;
    this.tail = this.tail
      .then(() => this.deliver(event))
      .catch(() => {
        this.options.log.error('be_event_unexpected_error', { type: event.type });
      })
      .finally(() => {
        this.pending -= 1;
      });
  }

  async flush(): Promise<void> {
    await this.tail;
  }

  /** Success, or a client error that retrying cannot fix (bad token, rejected payload). */
  private isFinal(response: { ok: boolean; status: number }): boolean {
    if (response.ok) return true;
    const retryable = response.status >= 500 || response.status === 429 || response.status === 408;
    if (retryable) return false;
    this.options.log.error('be_event_rejected', { status: response.status });
    return true;
  }

  private async attempt(body: string): Promise<boolean> {
    try {
      const response = await this.post(this.options.url, {
        method: 'POST',
        headers: { 'content-type': 'application/json', 'x-pema-bridge-token': this.options.token },
        body,
      });
      return this.isFinal(response);
    } catch {
      return false;
    }
  }

  private async deliver(event: BridgeEvent): Promise<void> {
    const body = JSON.stringify(event);
    const delivered = await this.retryDelaysMs.reduce<Promise<boolean>>(
      async (previous, delay) => {
        if (await previous) return true;
        await this.sleep(delay);
        return this.attempt(body);
      },
      this.attempt(body),
    );
    if (!delivered) {
      this.options.log.error('be_event_dropped', { reason: 'retries_exhausted', type: event.type });
    }
  }
}
