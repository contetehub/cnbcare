const TIME_ZONE = "Asia/Ho_Chi_Minh";

const dateTimeFormat = new Intl.DateTimeFormat("vi-VN", {
  timeZone: TIME_ZONE,
  day: "2-digit",
  month: "2-digit",
  hour: "2-digit",
  minute: "2-digit",
  hour12: false,
});

const fullDateTimeFormat = new Intl.DateTimeFormat("vi-VN", {
  timeZone: TIME_ZONE,
  day: "2-digit",
  month: "2-digit",
  year: "numeric",
  hour: "2-digit",
  minute: "2-digit",
  hour12: false,
});

const dateFormat = new Intl.DateTimeFormat("vi-VN", {
  timeZone: TIME_ZONE,
  day: "2-digit",
  month: "2-digit",
  year: "numeric",
});

const timeFormat = new Intl.DateTimeFormat("vi-VN", {
  timeZone: TIME_ZONE,
  hour: "2-digit",
  minute: "2-digit",
  hour12: false,
});

const dayKeyFormat = new Intl.DateTimeFormat("en-CA", {
  timeZone: TIME_ZONE,
  year: "numeric",
  month: "2-digit",
  day: "2-digit",
});

function parse(iso: string | null | undefined): Date | null {
  if (!iso) return null;
  const date = new Date(iso);
  return Number.isNaN(date.getTime()) ? null : date;
}

/** "20/09 09:30" in +07:00. */
export function formatDateTime(iso: string | null | undefined): string {
  const date = parse(iso);
  return date ? dateTimeFormat.format(date) : "";
}

/** "20/09/2026 09:30" in +07:00. */
export function formatFullDateTime(iso: string | null | undefined): string {
  const date = parse(iso);
  return date ? fullDateTimeFormat.format(date) : "";
}

/** "20/09/2026"; accepts a date-time or a plain YYYY-MM-DD. */
export function formatDate(iso: string | null | undefined): string {
  if (!iso) return "";
  const plain = /^\d{4}-\d{2}-\d{2}$/.test(iso) ? `${iso}T00:00:00+07:00` : iso;
  const date = parse(plain);
  return date ? dateFormat.format(date) : "";
}

export function formatTime(iso: string | null | undefined): string {
  const date = parse(iso);
  return date ? timeFormat.format(date) : "";
}

/** Day bucket (YYYY-MM-DD, +07:00) used to compare "today". */
export function dayKey(iso: string | Date): string {
  const date = typeof iso === "string" ? new Date(iso) : iso;
  return dayKeyFormat.format(date);
}

/** "Hôm nay 09:30", "Hôm qua 09:30" or "20/09 09:30". */
export function formatSmartDateTime(iso: string | null | undefined, now: Date = new Date()): string {
  const date = parse(iso);
  if (!date) return "";
  const key = dayKey(date);
  const today = dayKey(now);
  if (key === today) return `Hôm nay ${formatTime(iso)}`;
  const yesterday = dayKey(new Date(now.getTime() - 24 * 3600 * 1000));
  if (key === yesterday) return `Hôm qua ${formatTime(iso)}`;
  return formatDateTime(iso);
}

/** Whole days a due date is past `now` (positive = overdue), by +07:00 calendar day. */
export function overdueDays(iso: string, now: Date = new Date()): number {
  const due = parse(iso);
  if (!due) return 0;
  const a = Date.parse(`${dayKey(due)}T00:00:00Z`);
  const b = Date.parse(`${dayKey(now)}T00:00:00Z`);
  return Math.round((b - a) / (24 * 3600 * 1000));
}

/** `<input type="datetime-local">` value ("2026-09-20T09:30") to the BE format with +07:00. */
export function localInputToVnIso(value: string): string {
  const withSeconds = value.length === 16 ? `${value}:00` : value;
  return `${withSeconds}+07:00`;
}

export function formatPercent(part: number, whole: number): number {
  if (whole <= 0) return 0;
  return Math.min(100, Math.round((part / whole) * 100));
}
