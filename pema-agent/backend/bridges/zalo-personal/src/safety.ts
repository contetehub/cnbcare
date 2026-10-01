/** Pure helpers for the send guards. Time is always evaluated at +07:00, whatever the host zone. */

const VN_OFFSET_MS = 7 * 60 * 60 * 1000;

export interface VnClock {
  /** `YYYY-MM-DD` of the Vietnam calendar day. */
  dateKey: string;
  /** Minutes since local midnight (0..1439). */
  minutes: number;
}

export function vnClock(now: Date): VnClock {
  const shifted = new Date(now.getTime() + VN_OFFSET_MS);
  return {
    dateKey: shifted.toISOString().slice(0, 10),
    minutes: shifted.getUTCHours() * 60 + shifted.getUTCMinutes(),
  };
}

/** ISO 8601 with an explicit +07:00 offset, as the contracts require on the wire. */
export function toVnIso(now: Date): string {
  return `${new Date(now.getTime() + VN_OFFSET_MS).toISOString().slice(0, 19)}+07:00`;
}

export function parseHhmm(value: string): number {
  const [hours, minutes] = value.split(':').map(Number);
  return (hours ?? 0) * 60 + (minutes ?? 0);
}

/**
 * Is `minutes` inside [start, end)? `start === end` means always open; `start > end` is a window
 * that crosses midnight.
 */
export function inSendWindow(minutes: number, start: string, end: string): boolean {
  const from = parseHhmm(start);
  const to = parseHhmm(end);
  if (from === to) return true;
  if (from < to) return minutes >= from && minutes < to;
  return minutes >= from || minutes < to;
}

/** Uniform random integer gap in milliseconds within [minSeconds, maxSeconds]. */
export function randomGapMs(minSeconds: number, maxSeconds: number, random: () => number): number {
  const low = Math.min(minSeconds, maxSeconds);
  const high = Math.max(minSeconds, maxSeconds);
  return Math.round((low + random() * (high - low)) * 1000);
}
