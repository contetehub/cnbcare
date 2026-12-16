/** Archived Zalo images and files (deduplicated by SHA-256) saved before Zalo expires remote links. */
import { useCallback, useEffect, useRef, useState } from "react";

import { messageOf, zalo } from "../client";
import { AccountPicker, useAccounts } from "../parts";
import { ui } from "../sdk";
import type { Account, MediaItem, MediaStats } from "../types";

const PAGE_SIZE = 50;
const SEARCH_DELAY_MS = 300;

function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 0) return "0 B";
  if (bytes < 1024) return `${Math.round(bytes)} B`;
  const kb = bytes / 1024;
  if (kb < 1024) return `${kb.toFixed(kb >= 100 ? 0 : 1)} KB`;
  const mb = kb / 1024;
  if (mb < 1024) return `${mb.toFixed(mb >= 100 ? 1 : 2)} MB`;
  const gb = mb / 1024;
  return `${gb.toFixed(2)} GB`;
}

function formatSavedTime(iso: string): string {
  const date = new Date(iso);
  return Number.isNaN(date.getTime()) ? iso : date.toLocaleString("vi-VN");
}

function base64ToBytes(base64: string): Uint8Array<ArrayBuffer> {
  const binary = window.atob(base64);
  const bytes = new Uint8Array(new ArrayBuffer(binary.length));
  for (let i = 0; i < binary.length; i += 1) {
    bytes[i] = binary.charCodeAt(i);
  }
  return bytes;
}

export function MediaPage() {
  const { accounts, error: accountsError } = useAccounts();
  const [accountId, setAccountId] = useState("");
  const [typed, setTyped] = useState("");
  const [query, setQuery] = useState("");
  const [page, setPage] = useState(0);
  const [stats, setStats] = useState<MediaStats | null>(null);
  const [rows, setRows] = useState<MediaItem[]>([]);
  const [hasMore, setHasMore] = useState(false);
  const [loading, setLoading] = useState(false);
  const [downloadingId, setDownloadingId] = useState<string | null>(null);
  const [deletingId, setDeletingId] = useState<string | null>(null);
  const [error, setError] = useState("");
  const requestSeqRef = useRef(0);

  useEffect(() => {
    const timer = setTimeout(() => {
      setQuery(typed.trim());
      setPage(0);
    }, SEARCH_DELAY_MS);
    return () => clearTimeout(timer);
  }, [typed]);

  const reload = useCallback(async () => {
    const seq = requestSeqRef.current + 1;
    requestSeqRef.current = seq;
    setLoading(true);
    try {
      const [nextStats, found] = await Promise.all([
        zalo.mediaStats(),
        zalo.media({
          account_id: accountId || undefined,
          q: query || undefined,
          limit: PAGE_SIZE + 1,
          offset: page * PAGE_SIZE,
        }),
      ]);
      if (requestSeqRef.current !== seq) return;
      setStats(nextStats);
      setRows(found.slice(0, PAGE_SIZE));
      setHasMore(found.length > PAGE_SIZE);
      setError("");
    } catch (err) {
      if (requestSeqRef.current !== seq) return;
      setError(messageOf(err));
    } finally {
      if (requestSeqRef.current === seq) {
        setLoading(false);
      }
    }
  }, [accountId, query, page]);

  useEffect(() => {
    void reload();
  }, [reload]);

  async function handleDownload(item: MediaItem) {
    setDownloadingId(item.id);
    try {
      const data = await zalo.mediaContent(item.id);
      const bytes = base64ToBytes(data.data_base64);
      const blob = new Blob([bytes], { type: data.mime_type || "application/octet-stream" });
      const url = URL.createObjectURL(blob);
      const anchor = document.createElement("a");
      anchor.href = url;
      anchor.download = data.filename || item.filename || "download";
      document.body.appendChild(anchor);
      try {
        anchor.click();
      } finally {
        anchor.remove();
        URL.revokeObjectURL(url);
      }
      setError("");
    } catch (err) {
      setError(messageOf(err));
    } finally {
      setDownloadingId(null);
    }
  }

  async function handleDelete(item: MediaItem) {
    if (!window.confirm(`Xóa "${item.filename}" khỏi kho lưu trữ?`)) return;
    setDeletingId(item.id);
    try {
      await zalo.deleteMedia(item.id);
      setError("");
      setRows((prev) => prev.filter((row) => row.id !== item.id));
      if (rows.length <= 1 && page > 0) {
        setPage((prev) => Math.max(0, prev - 1));
      } else {
        await reload();
      }
    } catch (err) {
      setError(messageOf(err));
    } finally {
      setDeletingId(null);
    }
  }

  const byId = new Map((accounts ?? []).map((a) => [a.id, a]));
  return (
    <div>
      <ui.PageHeader
        title="Kho File & Ảnh Zalo"
        subtitle="Tự động tải và lưu trữ file, ảnh, tài liệu từ các cuộc trò chuyện 1-1 và nhóm đang lắng nghe (khử trùng theo SHA-256) trước khi Zalo tự xóa trên máy chủ sau ~2 tuần."
        aside={
          <ui.Button variant="secondary" busy={loading} onClick={() => void reload()}>
            Làm mới
          </ui.Button>
        }
      />
      {(error || accountsError) && (
        <div className="mb-4">
          <ui.Notice tone="danger">{error || accountsError}</ui.Notice>
        </div>
      )}
      <div className="mb-4 grid gap-3 sm:grid-cols-3">
        <div className="rounded-tile border border-line bg-surface px-4 py-3">
          <p className="text-label text-ink-soft">Bản ghi đã lưu</p>
          <p className="mt-1 text-section font-medium tabular-nums text-heading">
            {stats ? stats.total_items.toLocaleString("vi-VN") : "—"}
          </p>
        </div>
        <div className="rounded-tile border border-line bg-surface px-4 py-3">
          <p className="text-label text-ink-soft">File vật lý duy nhất (SHA-256)</p>
          <p className="mt-1 text-section font-medium tabular-nums text-heading">
            {stats ? stats.unique_files.toLocaleString("vi-VN") : "—"}
          </p>
        </div>
        <div className="rounded-tile border border-line bg-surface px-4 py-3">
          <p className="text-label text-ink-soft">Tổng dung lượng</p>
          <p className="mt-1 text-section font-medium tabular-nums text-heading">
            {stats ? formatBytes(stats.total_bytes) : "—"}
          </p>
        </div>
      </div>
      <div className="mb-4 grid gap-3 sm:grid-cols-[1fr_16rem]">
        <ui.Input
          type="search"
          aria-label="Tìm theo tên file, người gửi hoặc mã nhóm"
          placeholder="Tìm theo tên file, người gửi hoặc mã nhóm..."
          value={typed}
          onChange={(e) => setTyped(e.target.value)}
        />
        <AccountPicker
          accounts={accounts ?? []}
          value={accountId}
          all="Mọi tài khoản"
          onChange={(nextAccountId) => {
            setAccountId(nextAccountId);
            setPage(0);
          }}
        />
      </div>
      <ui.Card>
        {rows.length === 0 ? (
          <ui.Empty>
            Chưa có file hoặc ảnh nào trong kho lưu trữ. File và ảnh mới gửi vào tài khoản cá nhân (1-1 hoặc nhóm bật
            &quot;Lắng nghe&quot;) sẽ tự động được lưu tại đây.
          </ui.Empty>
        ) : (
          <ul className="divide-y divide-line">
            {rows.map((item) => (
              <MediaRow
                key={item.id}
                item={item}
                account={byId.get(item.account_id)}
                downloading={downloadingId === item.id}
                deleting={deletingId === item.id}
                onDownload={handleDownload}
                onDelete={handleDelete}
              />
            ))}
          </ul>
        )}
      </ui.Card>
      {(page > 0 || hasMore) && (
        <div className="mt-4 flex items-center justify-end gap-2">
          <ui.Button variant="secondary" disabled={page === 0 || loading} onClick={() => setPage((p) => p - 1)}>
            Trước
          </ui.Button>
          <span className="text-small text-ink-soft">Trang {page + 1}</span>
          <ui.Button variant="secondary" disabled={!hasMore || loading} onClick={() => setPage((p) => p + 1)}>
            Sau
          </ui.Button>
        </div>
      )}
    </div>
  );
}

function MediaRow({
  item,
  account,
  downloading,
  deleting,
  onDownload,
  onDelete,
}: {
  item: MediaItem;
  account: Account | undefined;
  downloading: boolean;
  deleting: boolean;
  onDownload: (item: MediaItem) => Promise<void>;
  onDelete: (item: MediaItem) => Promise<void>;
}) {
  const sender = item.sender_name || item.sender_id;
  return (
    <li className="flex flex-wrap items-center justify-between gap-3 py-3">
      <div className="min-w-0 flex-1">
        <div className="flex flex-wrap items-center gap-2">
          <span className="font-medium break-words text-ink">{item.filename || "(không tên)"}</span>
          <ui.Badge tone={item.kind === "image" ? "info" : "neutral"}>{item.kind}</ui.Badge>
          <ui.Badge tone={item.is_group ? "warning" : "neutral"}>{item.is_group ? "Nhóm" : "1-1"}</ui.Badge>
        </div>
        <p className="mt-0.5 text-label break-all text-ink-soft">
          {sender} · {formatBytes(item.size_bytes)} · {formatSavedTime(item.created_at)} ·{" "}
          {account?.label ?? item.account_id} · <span className="font-mono">{item.thread_id}</span>
        </p>
      </div>
      <div className="flex shrink-0 items-center gap-2">
        <ui.Button variant="secondary" busy={downloading} disabled={deleting} onClick={() => void onDownload(item)}>
          Tải xuống
        </ui.Button>
        <ui.Button variant="ghost" busy={deleting} disabled={downloading} onClick={() => void onDelete(item)}>
          Xóa
        </ui.Button>
      </div>
    </li>
  );
}
