/** The connector's queue of answers: what waits, what went out and what failed. */
import { useQuery } from "@tanstack/react-query";
import { useState } from "react";

import { messageOf, useHub } from "../client";
import { type KitTone, ui } from "../sdk";
import type { OutboxItem, OutboxStatus } from "../types";

const PAGE_SIZE = 50;
const REFRESH_MS = 10_000;

const STATUS: Record<OutboxStatus, { label: string; tone: KitTone }> = {
  pending: { label: "Chờ gửi", tone: "warning" },
  sent: { label: "Đã gửi", tone: "success" },
  failed: { label: "Lỗi", tone: "danger" },
};

const FILTERS: { value: OutboxStatus | ""; label: string }[] = [
  { value: "", label: "Tất cả" },
  { value: "pending", label: STATUS.pending.label },
  { value: "sent", label: STATUS.sent.label },
  { value: "failed", label: STATUS.failed.label },
];

function when(iso: string): string {
  const at = new Date(iso);
  if (Number.isNaN(at.getTime())) return iso;
  return at.toLocaleString("vi-VN", { timeZone: "Asia/Ho_Chi_Minh", dateStyle: "short", timeStyle: "medium" });
}

export function OutboxPage() {
  const hub = useHub();
  const [status, setStatus] = useState<OutboxStatus | "">("");
  const [accountId, setAccountId] = useState("");
  const [page, setPage] = useState(0);
  const accounts = useQuery({ queryKey: hub.keys.accounts, queryFn: hub.accounts });
  const { data, error, isFetching, refetch } = useQuery({
    queryKey: [...hub.keys.outbox, status, accountId, page],
    // One row more than a page tells whether a next page exists.
    queryFn: () =>
      hub.outbox({
        account_id: accountId || undefined,
        status: status || undefined,
        limit: PAGE_SIZE + 1,
        offset: page * PAGE_SIZE,
      }),
    refetchInterval: REFRESH_MS,
  });

  const labels = new Map(accounts.data?.map((account) => [account.id, account.label]));
  const rows = data?.slice(0, PAGE_SIZE) ?? [];
  const hasMore = (data?.length ?? 0) > PAGE_SIZE;

  return (
    <div>
      <ui.PageHeader
        title="Hàng đợi gửi"
        subtitle="Tin agent trả lời, chờ connector gửi ra kênh. Tự làm mới mỗi 10 giây."
        aside={
          <ui.Button variant="secondary" busy={isFetching} onClick={() => void refetch()}>
            Làm mới
          </ui.Button>
        }
      />
      {error && <ui.Notice tone="danger">{messageOf(error)}</ui.Notice>}
      {accounts.error && (
        <ui.Notice tone="warning">Chưa tải được danh sách trang. {messageOf(accounts.error)}</ui.Notice>
      )}
      <div className="my-4 grid gap-3 sm:grid-cols-2">
        <ui.Select
          aria-label="Trạng thái"
          value={status}
          options={FILTERS}
          onChange={(event) => {
            setStatus(event.target.value as OutboxStatus | "");
            setPage(0);
          }}
        />
        <ui.Select
          aria-label="Trang"
          value={accountId}
          options={[
            { value: "", label: "Mọi trang" },
            ...(accounts.data ?? []).map((account) => ({ value: account.id, label: account.label })),
          ]}
          onChange={(event) => {
            setAccountId(event.target.value);
            setPage(0);
          }}
        />
      </div>
      {(data || !error) && (
        <ui.Card>
          {!data ? (
            <ui.Empty>Đang tải hàng đợi...</ui.Empty>
          ) : rows.length === 0 ? (
            <ui.Empty>{status || accountId ? "Không có tin nào khớp bộ lọc." : "Chưa có tin nào."}</ui.Empty>
          ) : (
            <ul className="divide-y divide-line">
              {rows.map((item) => (
                <OutboxRow key={item.id} item={item} account={labels.get(item.account_id) ?? item.account_id} />
              ))}
            </ul>
          )}
        </ui.Card>
      )}
      <div className="mt-4 flex items-center justify-end gap-2">
        <ui.Button variant="secondary" disabled={page === 0} onClick={() => setPage(page - 1)}>
          Trước
        </ui.Button>
        <span className="text-small text-ink-soft">Trang {page + 1}</span>
        <ui.Button variant="secondary" disabled={!hasMore} onClick={() => setPage(page + 1)}>
          Sau
        </ui.Button>
      </div>
    </div>
  );
}

function OutboxRow({ item, account }: { item: OutboxItem; account: string }) {
  // A status this page does not know shows as it came.
  const status = (STATUS as Partial<typeof STATUS>)[item.status] ?? { label: item.status, tone: "neutral" as const };
  return (
    <li className="space-y-1 py-3">
      <div className="flex flex-wrap items-center gap-2">
        <ui.Badge tone={status.tone}>{status.label}</ui.Badge>
        <span className="min-w-0 font-medium break-all text-ink">{item.user_name || item.conversation_id}</span>
        <span className="text-label text-ink-soft">{account}</span>
      </div>
      <p className="text-small break-words whitespace-pre-wrap text-ink">{item.text || "(tin không có chữ)"}</p>
      <p className="text-label text-ink-soft">
        Tạo {when(item.created_at)}
        {item.sent_at && ` · gửi ${when(item.sent_at)}`}
        {item.status === "pending" && item.next_attempt_at && ` · thử lại ${when(item.next_attempt_at)}`}
        {item.attempts > 0 && ` · ${item.attempts} lần gửi`}
      </p>
      {item.last_error && item.status !== "sent" && (
        <p className="text-small break-words text-danger">{item.last_error}</p>
      )}
    </li>
  );
}
