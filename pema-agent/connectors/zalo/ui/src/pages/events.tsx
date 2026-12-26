/** Realtime Zalo personal events stream buffered by the bridge and connector service. */
import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import { messageOf, zalo } from "../client";
import { AccountPicker, Switch, useAccounts } from "../parts";
import { ui, type KitTone } from "../sdk";
import type { ZcaRealtimeEvent } from "../types";

const AUTO_REFRESH_MS = 5000;

const EVENT_KIND_OPTIONS: readonly { value: string; label: string }[] = [
  { value: "", label: "Tất cả" },
  { value: "reaction", label: "reaction — Thả cảm xúc" },
  { value: "old_reactions", label: "old_reactions — Cảm xúc cũ" },
  { value: "undo", label: "undo — Thu hồi tin nhắn" },
  { value: "group_event", label: "group_event — Sự kiện nhóm" },
  { value: "friend_event", label: "friend_event — Sự kiện bạn bè" },
  { value: "seen_messages", label: "seen_messages — Đã xem tin nhắn" },
  { value: "delivered_messages", label: "delivered_messages — Đã nhận tin nhắn" },
  { value: "upload_attachment", label: "upload_attachment — Tải lên tệp" },
  { value: "account_state", label: "account_state — Trạng thái tài khoản" },
];

const LIMIT_OPTIONS: readonly { value: string; label: string }[] = [
  { value: "50", label: "50 sự kiện" },
  { value: "100", label: "100 sự kiện" },
  { value: "200", label: "200 sự kiện" },
];

function kindTone(kind: string): KitTone {
  switch (kind) {
    case "group_event":
    case "reaction":
    case "old_reactions":
      return "info";
    case "friend_event":
    case "seen_messages":
    case "delivered_messages":
      return "success";
    case "undo":
    case "upload_attachment":
      return "warning";
    case "account_state":
      return "danger";
    default:
      return "neutral";
  }
}

function formatEventTime(tsMs: number): string {
  if (!Number.isFinite(tsMs) || tsMs <= 0) return "—";
  const date = new Date(tsMs);
  return Number.isNaN(date.getTime()) ? String(tsMs) : date.toLocaleString("vi-VN");
}

function formatPayload(event: ZcaRealtimeEvent): string {
  const payload = event.data !== undefined ? event.data : event;
  try {
    return JSON.stringify(payload, null, 2);
  } catch {
    return String(payload);
  }
}

function eventRowKey(event: ZcaRealtimeEvent, index: number): string {
  if (event.seq !== undefined) {
    return `seq:${event.seq}:${event.kind}:${event.ts_ms}`;
  }
  return `idx:${index}:${event.kind}:${event.ts_ms}:${event.thread_id ?? ""}:${event.sender_id ?? ""}`;
}

export function EventsPage() {
  const { accounts, error: accountsError } = useAccounts();
  const personal = useMemo(() => (accounts ?? []).filter((a) => a.channel === "zalo_personal"), [accounts]);
  const [pickedAccountId, setPickedAccountId] = useState("");
  const accountId = personal.some((a) => a.id === pickedAccountId) ? pickedAccountId : (personal[0]?.id ?? "");
  const selectedAccount = personal.find((a) => a.id === accountId);

  const [kindFilter, setKindFilter] = useState("");
  const [limit, setLimit] = useState(50);
  const [autoRefresh, setAutoRefresh] = useState(true);
  const [events, setEvents] = useState<ZcaRealtimeEvent[]>([]);
  const [lastUpdatedAt, setLastUpdatedAt] = useState<number | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState("");
  const [expandedKeys, setExpandedKeys] = useState<ReadonlySet<string>>(() => new Set());
  const requestSeqRef = useRef(0);

  const loadEvents = useCallback(async () => {
    if (!accountId) {
      setEvents([]);
      setError("");
      return;
    }
    const seq = requestSeqRef.current + 1;
    requestSeqRef.current = seq;
    setLoading(true);
    try {
      const res = await zalo.events({
        account_id: accountId,
        kind: kindFilter || undefined,
        limit,
      });
      if (requestSeqRef.current !== seq) return;
      setEvents(res.events);
      setLastUpdatedAt(Date.now());
      setError("");
    } catch (err) {
      if (requestSeqRef.current !== seq) return;
      setError(messageOf(err));
    } finally {
      if (requestSeqRef.current === seq) {
        setLoading(false);
      }
    }
  }, [accountId, kindFilter, limit]);

  useEffect(() => {
    void loadEvents();
  }, [loadEvents]);

  useEffect(() => {
    if (!autoRefresh || !accountId) return;
    const timer = setInterval(() => {
      void loadEvents();
    }, AUTO_REFRESH_MS);
    return () => clearInterval(timer);
  }, [autoRefresh, accountId, loadEvents]);

  function toggleExpanded(key: string) {
    setExpandedKeys((prev) => {
      const next = new Set(prev);
      if (next.has(key)) {
        next.delete(key);
      } else {
        next.add(key);
      }
      return next;
    });
  }

  return (
    <div className="space-y-6">
      <ui.PageHeader
        title="Sự kiện Realtime"
        subtitle="Theo dõi luồng sự kiện thời gian thực từ listener Zalo cá nhân (cảm xúc, thu hồi, sự kiện nhóm/bạn bè, đã xem/đã nhận, tải tệp, trạng thái phiên)."
        aside={
          <ui.Button type="button" variant="secondary" busy={loading} disabled={!accountId} onClick={() => void loadEvents()}>
            Làm mới ngay
          </ui.Button>
        }
      />

      <div className="flex flex-wrap items-center gap-2">
        <ui.Badge tone="info">16 sự kiện listener</ui.Badge>
        <ui.Badge>{events.length} bản ghi đang hiển thị</ui.Badge>
        <ui.Badge tone={autoRefresh ? "success" : "neutral"}>
          {autoRefresh ? "Tự làm mới 5s" : "Tắt tự làm mới"}
        </ui.Badge>
        {lastUpdatedAt !== null && <ui.Badge>Cập nhật: {formatEventTime(lastUpdatedAt)}</ui.Badge>}
      </div>

      {(accountsError || error) && <ui.Notice tone="danger">{accountsError || error}</ui.Notice>}

      {accounts !== null && personal.length === 0 && (
        <ui.Empty>Chưa có nick cá nhân (zalo_personal) nào để theo dõi sự kiện realtime.</ui.Empty>
      )}

      {personal.length > 0 && (
        <>
          {selectedAccount && !selectedAccount.running && (
            <ui.Notice tone="warning">
              Nick "{selectedAccount.label}" hiện không chạy. Bật nick và đăng nhập QR ở tab "Tài khoản Zalo" để nhận sự
              kiện realtime mới.
            </ui.Notice>
          )}

          <div className="grid gap-3 sm:grid-cols-[1fr_1fr_10rem]">
            <AccountPicker accounts={personal} value={accountId} onChange={setPickedAccountId} />
            <ui.Select
              aria-label="Lọc loại sự kiện"
              value={kindFilter}
              onChange={(e) => setKindFilter(e.target.value)}
              options={EVENT_KIND_OPTIONS}
            />
            <ui.Select
              aria-label="Số lượng sự kiện"
              value={String(limit)}
              onChange={(e) => setLimit(Number(e.target.value) || 50)}
              options={LIMIT_OPTIONS}
            />
          </div>

          <ui.Card
            title={`Nhật ký sự kiện (${events.length})`}
            aside={
              <div className="min-w-[14rem]">
                <Switch
                  label="Tự làm mới mỗi 5s"
                  checked={autoRefresh}
                  onChange={setAutoRefresh}
                />
              </div>
            }
          >
            {events.length === 0 ? (
              <ui.Empty>
                {loading
                  ? "Đang tải sự kiện realtime..."
                  : "Chưa có sự kiện nào trong bộ đệm với bộ lọc hiện tại."}
              </ui.Empty>
            ) : (
              <ul className="divide-y divide-line">
                {events.map((ev, index) => {
                  const key = eventRowKey(ev, index);
                  const expanded = expandedKeys.has(key);
                  return (
                    <li key={key} className="space-y-2 py-3">
                      <div className="flex flex-wrap items-start justify-between gap-3">
                        <div className="min-w-0 space-y-1">
                          <div className="flex flex-wrap items-center gap-2">
                            <ui.Badge tone={kindTone(ev.kind)}>{ev.kind}</ui.Badge>
                            {ev.seq !== undefined && <ui.Badge>#{ev.seq}</ui.Badge>}
                            {ev.is_group !== undefined && (
                              <ui.Badge tone={ev.is_group ? "info" : "neutral"}>
                                {ev.is_group ? "Nhóm" : "Cá nhân"}
                              </ui.Badge>
                            )}
                            <span className="text-label text-ink-soft">{formatEventTime(ev.ts_ms)}</span>
                          </div>
                          <div className="flex flex-wrap items-center gap-x-4 gap-y-1 text-label text-ink-soft">
                            <span>
                              thread_id:{" "}
                              <span className="font-mono text-ink">{ev.thread_id || "—"}</span>
                            </span>
                            <span>
                              sender_id:{" "}
                              <span className="font-mono text-ink">{ev.sender_id || "—"}</span>
                            </span>
                          </div>
                        </div>
                        <ui.Button type="button" variant="secondary" onClick={() => toggleExpanded(key)}>
                          {expanded ? "Ẩn JSON" : "Xem JSON"}
                        </ui.Button>
                      </div>
                      {expanded && (
                        <pre className="max-h-72 overflow-auto rounded-tile border border-line bg-tile p-3 font-mono text-label whitespace-pre-wrap break-words text-ink">
                          {formatPayload(ev)}
                        </pre>
                      )}
                    </li>
                  );
                })}
              </ul>
            )}
          </ui.Card>
        </>
      )}
    </div>
  );
}
