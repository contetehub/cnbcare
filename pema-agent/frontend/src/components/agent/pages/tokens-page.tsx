// Token của agent: một trang riêng cho phần đếm token - tổng hôm nay / theo khoảng ngày / từ trước tới nay, token theo
// ngày (biểu đồ và bảng) và token theo từng hội thoại (có tìm, lọc kênh và phân trang). Dữ liệu là `GET /v1/admin/usage`
// và `GET /v1/admin/sessions`; `days` của usage được backend giới hạn ở 1..90, trang chỉ đưa ba lựa chọn thường dùng.
import { Link } from "@/lib/link";
import { useCallback, useEffect, useState } from "react";

import { EmptyRow, formatTime, ListToolbar, TableShell } from "@/components/admin/shared/ui-bits";
import {
  Badge,
  Button,
  Card,
  Empty,
  Notice,
  PageHeader,
  Select,
} from "@/components/agent/plugin-kit";
import { usePersonNames } from "@/components/agent/use-person-names";
import {
  formatCount,
  listPath,
  type Paged,
  personKey,
  sessionHref,
  type SessionRow,
  SESSIONS_PATH,
  sessionTitle,
  totalTokens,
  type Usage,
  usageTotals,
  USAGE_PATH,
} from "@/lib/agent/activity";
import { agentApi as api } from "@/lib/agent/api";
import { buttonClass } from "@/ui/button";

const ALL_CHANNELS = "";
const DEFAULT_DAYS = 14;
const DAY_CHOICES = [7, 14, 30] as const;

export function TokensPage() {
  const [days, setDays] = useState<number>(DEFAULT_DAYS);
  const [usage, setUsage] = useState<Usage | null>(null);
  const [usageError, setUsageError] = useState("");
  const [rows, setRows] = useState<SessionRow[] | null>(null);
  const [hasMore, setHasMore] = useState(false);
  const [query, setQuery] = useState("");
  const [channel, setChannel] = useState(ALL_CHANNELS);
  const [channels, setChannels] = useState<string[]>([]);
  const [page, setPage] = useState(0);
  const [sessionsError, setSessionsError] = useState("");
  const names = usePersonNames(rows ?? []);

  const loadUsage = useCallback(async () => {
    setUsageError("");
    try {
      setUsage(await api.get<Usage>(`${USAGE_PATH}?days=${days}`));
    } catch (err) {
      setUsageError(err instanceof Error ? err.message : "Không tải được");
    }
  }, [days]);

  const loadSessions = useCallback(async () => {
    setSessionsError("");
    try {
      const listing = await api.get<Paged<SessionRow>>(
        listPath(SESSIONS_PATH, { channel, q: query.trim(), page }),
      );
      setRows(listing.items);
      setHasMore(listing.has_more);
    } catch (err) {
      setSessionsError(err instanceof Error ? err.message : "Không tải được");
    }
  }, [channel, query, page]);

  useEffect(() => {
    void loadUsage();
  }, [loadUsage]);

  useEffect(() => {
    void loadSessions();
  }, [loadSessions]);

  useEffect(() => {
    api
      .get<{ channels: { name: string }[] }>("/v1/admin/channels")
      .then((answer) => setChannels(answer.channels.map((c) => c.name)))
      .catch(() => setChannels([]));
  }, []);

  return (
    <div>
      <PageHeader
        title="Token"
        subtitle="Số token agent đã dùng: theo ngày và theo từng cuộc trò chuyện"
        aside={
          <Button
            variant="secondary"
            onClick={() => {
              void loadUsage();
              void loadSessions();
            }}
          >
            Tải lại
          </Button>
        }
      />
      {usageError && <Notice tone="danger">{usageError}</Notice>}
      <div className="mb-4 flex flex-wrap items-center justify-between gap-3">
        <h2 className="text-body-lg font-bold text-heading">Theo ngày</h2>
        <div className="w-full sm:w-44">
          <Select
            aria-label="Khoảng ngày"
            value={String(days)}
            onChange={(e) => setDays(Number(e.target.value))}
            options={DAY_CHOICES.map((n) => ({ value: String(n), label: `${n} ngày qua` }))}
          />
        </div>
      </div>
      {!usage && !usageError && <p className="mb-4 text-small text-ink-soft">Đang tải...</p>}
      {usage && <UsageSection usage={usage} days={days} />}

      <h2 className="mb-3 text-body-lg font-bold text-heading">Theo hội thoại</h2>
      {sessionsError && <Notice tone="danger">{sessionsError}</Notice>}
      <ListToolbar
        query={query}
        onQuery={(next) => {
          setQuery(next);
          setPage(0);
        }}
        placeholder="Tìm theo người hoặc mã phiên..."
        filter={
          <Select
            aria-label="Lọc theo kênh"
            value={channel}
            onChange={(e) => {
              setChannel(e.target.value);
              setPage(0);
            }}
            options={[
              { value: ALL_CHANNELS, label: "Mọi kênh" },
              ...channels.map((name) => ({ value: name, label: name })),
            ]}
          />
        }
        page={page}
        hasMore={hasMore}
        onPage={setPage}
      />
      <TableShell
        headers={["Người", "Kênh", "Lượt", "Token vào", "Token ra", "Tổng", "Cập nhật", ""]}
        minWidth={900}
      >
        {rows === null && !sessionsError && <EmptyRow colSpan={8} text="Đang tải..." />}
        {rows?.length === 0 && <EmptyRow colSpan={8} text="Chưa có hội thoại nào" />}
        {rows?.map((row) => {
          const name = names.get(personKey(row.channel, row.user_id));
          return (
            <tr
              key={row.session_id}
              className="border-b border-line/60 last:border-0 hover:bg-row-hover"
            >
              <td className="px-4 py-3">
                <div className="truncate font-medium text-ink">{name ?? sessionTitle(row)}</div>
                <div className="truncate text-label text-ink-soft">
                  {name !== undefined && `${row.user_id} · `}
                  {row.session_id}
                </div>
              </td>
              <td className="px-4 py-3">
                {row.channel ? (
                  <Badge>{row.channel}</Badge>
                ) : (
                  <span className="text-ink-soft">-</span>
                )}
              </td>
              <td className="px-4 py-3 text-ink-soft">{formatCount(row.turns)}</td>
              <td className="px-4 py-3 whitespace-nowrap text-ink-soft">
                {formatCount(row.input_tokens)}
              </td>
              <td className="px-4 py-3 whitespace-nowrap text-ink-soft">
                {formatCount(row.output_tokens)}
              </td>
              <td className="px-4 py-3 font-medium whitespace-nowrap text-ink">
                {formatCount(totalTokens(row))}
              </td>
              <td className="px-4 py-3 text-ink-soft">{formatTime(row.updated_at)}</td>
              <td className="px-4 py-3 text-right">
                <Link
                  href={sessionHref(row.session_id)}
                  aria-label={`Xem phiên của ${sessionTitle(row)}`}
                  className={buttonClass("quiet")}
                >
                  Xem phiên
                </Link>
              </td>
            </tr>
          );
        })}
      </TableShell>
    </div>
  );
}

/** The cards, the bar per day and the table per day (newest first) of one usage answer. */
function UsageSection({ usage, days }: { usage: Usage; days: number }) {
  const today = usage.days[usage.days.length - 1];
  const totals = usageTotals(usage.days);
  const allTime = usage.all_time;
  const tallest = Math.max(1, ...usage.days.map((day) => totalTokens(day)));
  const newestFirst = [...usage.days].reverse();
  return (
    <>
      <div className="mb-4 grid gap-4 sm:grid-cols-2 lg:grid-cols-3">
        <Card title="Token hôm nay">
          <p className="text-title font-bold text-heading">
            {formatCount(today ? totalTokens(today) : 0)}
          </p>
          <p className="text-label text-ink-soft">
            {formatCount(today?.input_tokens ?? 0)} vào / {formatCount(today?.output_tokens ?? 0)}{" "}
            ra
          </p>
        </Card>
        <Card title={`${days} ngày qua`}>
          <p className="text-title font-bold text-heading">{formatCount(totals.tokens)}</p>
          <p className="text-label text-ink-soft">{formatCount(totals.turns)} lượt trả lời</p>
        </Card>
        <Card title="Tổng từ trước tới nay">
          <p className="text-title font-bold text-heading">
            {formatCount((allTime?.input_tokens ?? 0) + (allTime?.output_tokens ?? 0))}
          </p>
          <p className="text-label text-ink-soft">
            {formatCount(allTime?.turns ?? 0)} lượt · {formatCount(allTime?.input_tokens ?? 0)} vào
            / {formatCount(allTime?.output_tokens ?? 0)} ra
          </p>
        </Card>
      </div>
      <div className="mb-4">
        <Card title="Token mỗi ngày">
          {usage.days.length === 0 ? (
            <Empty>Chưa có lượt trả lời nào trong khoảng này.</Empty>
          ) : (
            <div
              role="img"
              aria-label={`Số token mỗi ngày trong ${days} ngày qua`}
              className="flex h-24 items-end gap-1"
            >
              {usage.days.map((day) => (
                <div
                  key={day.day}
                  title={`${day.day}: ${formatCount(totalTokens(day))} token (${formatCount(day.input_tokens)} vào / ${formatCount(day.output_tokens)} ra)`}
                  className={`min-h-0.5 flex-1 rounded-sm ${day.failed > 0 ? "bg-danger" : "bg-brand-500"}`}
                  style={{ height: `${Math.max(3, (totalTokens(day) / tallest) * 100)}%` }}
                />
              ))}
            </div>
          )}
        </Card>
      </div>
      <div className="mb-6">
        <TableShell
          headers={["Ngày", "Lượt", "Lỗi", "Token vào", "Token ra", "Tổng"]}
          minWidth={560}
        >
          {newestFirst.length === 0 && <EmptyRow colSpan={6} text="Chưa có dữ liệu theo ngày" />}
          {newestFirst.map((day) => (
            <tr key={day.day} className="border-b border-line/60 last:border-0 hover:bg-row-hover">
              <td className="px-4 py-3 whitespace-nowrap text-ink">{day.day}</td>
              <td className="px-4 py-3 text-ink-soft">{formatCount(day.turns)}</td>
              <td className={`px-4 py-3 ${day.failed > 0 ? "text-danger" : "text-ink-soft"}`}>
                {formatCount(day.failed)}
              </td>
              <td className="px-4 py-3 whitespace-nowrap text-ink-soft">
                {formatCount(day.input_tokens)}
              </td>
              <td className="px-4 py-3 whitespace-nowrap text-ink-soft">
                {formatCount(day.output_tokens)}
              </td>
              <td className="px-4 py-3 font-medium whitespace-nowrap text-ink">
                {formatCount(totalTokens(day))}
              </td>
            </tr>
          ))}
        </TableShell>
      </div>
    </>
  );
}
