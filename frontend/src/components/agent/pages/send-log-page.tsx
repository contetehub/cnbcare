// Trang Sổ gửi tin: phanh cho tin Zalo gửi đi qua Kết nối nhanh (`/connect/zalo/send`, `/connect/zalo/call`) và qua
// công cụ gửi của agent. Xem tổng theo người nhận trong một ngày (giờ Việt Nam) so với trần, từng lần gửi (đã gửi, bị
// chặn, lỗi, thành nháp; sổ không lưu nội dung tin), chỉnh trần mỗi người / mỗi nhóm mỗi ngày và công tắc bắt agent chờ
// duyệt, rồi duyệt hoặc hủy các nháp agent đang chờ.
import { type FormEvent, useCallback, useEffect, useState } from "react";

import { EmptyRow, TableShell } from "@/components/admin/shared/ui-bits";
import {
  Badge,
  Button,
  Card,
  Field,
  Input,
  type KitTone,
  Notice,
  PageHeader,
  Toggle,
} from "@/components/agent/plugin-kit";
import {
  isOpenDraft,
  SendGuardDraftList,
  usePendingDrafts,
} from "@/components/agent/send-guard-drafts";
import {
  getSendGuardLedger,
  getSendGuardSettings,
  recipientLabel,
  saveSendGuardSettings,
  SEND_GUARD_KIND_LABELS,
  SEND_GUARD_LIMIT_MAX,
  SEND_GUARD_LIMIT_MIN,
  SEND_GUARD_SOURCE_LABELS,
  SEND_GUARD_STATUS_LABELS,
  type SendGuardLedger,
  type SendGuardLedgerEntry,
  type SendGuardSettings,
  type SendGuardStatus,
  vietnamToday,
} from "@/lib/agent/quick-connect";
import { cx } from "@/ui/classnames";

type BannerMessage = { tone: KitTone; text: string };

const STATUS_TONE: Record<SendGuardStatus, KitTone> = {
  sent: "success",
  refused: "danger",
  failed: "warning",
  drafted: "info",
};


function errorText(err: unknown): string {
  return err instanceof Error ? err.message : "Đã xảy ra lỗi không xác định.";
}

function formatClock(iso: string): string {
  const parsed = Date.parse(iso);
  if (Number.isNaN(parsed)) return iso;
  return new Date(parsed).toLocaleTimeString("vi-VN", {
    timeZone: "Asia/Ho_Chi_Minh",
    hour: "2-digit",
    minute: "2-digit",
    second: "2-digit",
  });
}

function sourceText(entry: SendGuardLedgerEntry): string {
  const base = SEND_GUARD_SOURCE_LABELS[entry.source];
  return entry.source === "qc" && entry.source_name ? `${base}: ${entry.source_name}` : base;
}

function parseLimit(value: string): number | null {
  if (!/^\d+$/.test(value.trim())) return null;
  const n = Number.parseInt(value, 10);
  return n >= SEND_GUARD_LIMIT_MIN && n <= SEND_GUARD_LIMIT_MAX ? n : null;
}

export function SendLogPage() {
  const [day, setDay] = useState(() => vietnamToday());
  const [ledger, setLedger] = useState<SendGuardLedger | null>(null);
  const [ledgerError, setLedgerError] = useState("");
  const [loadingLedger, setLoadingLedger] = useState(true);

  const [settings, setSettings] = useState<SendGuardSettings | null>(null);
  const [personLimit, setPersonLimit] = useState("");
  const [groupLimit, setGroupLimit] = useState("");
  const [requiresApproval, setRequiresApproval] = useState(true);
  const [limitError, setLimitError] = useState("");
  const [saving, setSaving] = useState(false);
  const [banner, setBanner] = useState<BannerMessage | null>(null);

  const drafts = usePendingDrafts(true, 5000, true, "all");
  const openDrafts = drafts.drafts.filter(isOpenDraft);
  const doneDrafts = drafts.drafts
    .filter((d) => !isOpenDraft(d))
    .toSorted((a, b) => (b.decided_at ?? b.created_at).localeCompare(a.decided_at ?? a.created_at));

  const loadLedger = useCallback(async (forDay: string) => {
    setLoadingLedger(true);
    try {
      setLedger(await getSendGuardLedger(forDay, 200));
      setLedgerError("");
    } catch (err) {
      setLedgerError(errorText(err));
    } finally {
      setLoadingLedger(false);
    }
  }, []);

  const applySettings = useCallback((fresh: SendGuardSettings) => {
    setSettings(fresh);
    setPersonLimit(String(fresh.per_person_daily));
    setGroupLimit(String(fresh.per_group_daily));
    setRequiresApproval(fresh.agent_requires_approval);
  }, []);

  useEffect(() => {
    getSendGuardSettings()
      .then(applySettings)
      .catch((err: unknown) => setBanner({ tone: "danger", text: errorText(err) }));
  }, [applySettings]);

  useEffect(() => {
    if (/^\d{4}-\d{2}-\d{2}$/.test(day)) void loadLedger(day);
  }, [day, loadLedger]);

  async function refreshAll() {
    await Promise.all([loadLedger(day), drafts.reload()]);
  }

  async function handleSave(e: FormEvent<HTMLFormElement>) {
    e.preventDefault();
    const perPerson = parseLimit(personLimit);
    const perGroup = parseLimit(groupLimit);
    if (perPerson === null || perGroup === null) {
      setLimitError(`Trần phải là số nguyên từ ${SEND_GUARD_LIMIT_MIN} đến ${SEND_GUARD_LIMIT_MAX}.`);
      return;
    }
    setLimitError("");
    setSaving(true);
    setBanner(null);
    try {
      const saved = await saveSendGuardSettings({
        per_person_daily: perPerson,
        per_group_daily: perGroup,
        agent_requires_approval: requiresApproval,
      });
      applySettings(saved);
      setBanner({ tone: "success", text: "Đã lưu cài đặt phanh gửi tin." });
      void loadLedger(day);
    } catch (err) {
      setBanner({ tone: "danger", text: errorText(err) });
    } finally {
      setSaving(false);
    }
  }

  const dirty =
    settings !== null &&
    (personLimit !== String(settings.per_person_daily) ||
      groupLimit !== String(settings.per_group_daily) ||
      requiresApproval !== settings.agent_requires_approval);

  const totals = ledger?.totals ?? [];
  const entries = ledger?.entries ?? [];
  const atCap = totals.filter((t) => t.limit > 0 && t.sent >= t.limit).length;
  const isToday = day === vietnamToday();

  return (
    <div className="space-y-4">
      <PageHeader
        title="Sổ gửi tin"
        subtitle="Mọi tin Zalo gửi đi qua Kết nối nhanh và công cụ của agent: trần theo người nhận mỗi ngày và nháp chờ duyệt."
        aside={
          <Button variant="secondary" busy={loadingLedger} onClick={() => void refreshAll()}>
            Làm mới
          </Button>
        }
      />

      {banner && <Notice tone={banner.tone}>{banner.text}</Notice>}

      {/* Nháp chờ duyệt */}
      <Card
        title="Nháp chờ duyệt"
        aside={
          openDrafts.length > 0 ? (
            <Badge tone="warning">{openDrafts.length} nháp đang chờ</Badge>
          ) : undefined
        }
      >
        <p className="mb-3 text-small text-ink-soft">
          Tin agent định gửi chưa đi đâu cả. Bấm Gửi để gửi thật (vẫn tính trần và ghi sổ), Hủy để bỏ. Nháp tự hết hạn sau
          24 giờ.
        </p>
        <h3 className="mb-2 text-body font-semibold text-heading">Đang chờ</h3>
        <SendGuardDraftList
          drafts={openDrafts}
          loaded={drafts.loaded}
          error={drafts.error}
          onChanged={refreshAll}
        />
        <h3 className="mt-5 mb-2 text-body font-semibold text-heading">Đã xử lý</h3>
        <SendGuardDraftList
          drafts={doneDrafts}
          loaded={drafts.loaded}
          error=""
          onChanged={refreshAll}
          emptyText="Chưa có nháp nào đã xử lý gần đây."
        />
      </Card>

      {/* Cài đặt trần */}
      <Card title="Cài đặt">
        <form onSubmit={(e) => void handleSave(e)} className="space-y-4">
          <div className="grid gap-4 sm:grid-cols-2">
            <Field
              label="Trần mỗi người mỗi ngày"
              hint="Số tin tối đa tới một người trong một ngày (giờ Việt Nam), cộng mọi nguồn."
              error={limitError}
            >
              <Input
                type="number"
                inputMode="numeric"
                min={SEND_GUARD_LIMIT_MIN}
                max={SEND_GUARD_LIMIT_MAX}
                value={personLimit}
                disabled={settings === null}
                onChange={(e) => {
                  setPersonLimit(e.target.value);
                  if (limitError) setLimitError("");
                }}
              />
            </Field>
            <Field
              label="Trần mỗi nhóm mỗi ngày"
              hint="Số tin tối đa vào một nhóm trong một ngày. Người nhận chưa rõ loại tính theo trần người."
            >
              <Input
                type="number"
                inputMode="numeric"
                min={SEND_GUARD_LIMIT_MIN}
                max={SEND_GUARD_LIMIT_MAX}
                value={groupLimit}
                disabled={settings === null}
                onChange={(e) => {
                  setGroupLimit(e.target.value);
                  if (limitError) setLimitError("");
                }}
              />
            </Field>
          </div>
          <div className="flex items-start gap-3 rounded-tile border border-line bg-surface p-3">
            <Toggle
              checked={requiresApproval}
              disabled={settings === null}
              onChange={setRequiresApproval}
              label="Agent phải được duyệt mới gửi"
            />
            <div className="min-w-0">
              <p className="text-body font-medium text-ink">Agent phải được duyệt mới gửi</p>
              <p className="text-label text-ink-soft">
                Bật: công cụ gửi của agent chỉ tạo nháp, chờ bạn bấm Gửi. Tắt: agent gửi thẳng (vẫn chịu trần và ghi
                sổ). Khóa Kết nối nhanh không tạo nháp, chỉ chịu trần.
              </p>
            </div>
          </div>
          {settings !== null && !requiresApproval && settings.agent_requires_approval && (
            <Notice tone="warning">
              Sau khi lưu, agent sẽ gửi tin Zalo thật mà không chờ bạn duyệt.
            </Notice>
          )}
          <div className="flex flex-wrap items-center gap-3">
            <Button type="submit" busy={saving} disabled={settings === null || !dirty}>
              Lưu
            </Button>
            {settings === null && <span className="text-label text-ink-soft">Đang tải cài đặt…</span>}
          </div>
        </form>
      </Card>

      {/* Bảng tổng theo người nhận */}
      <Card
        title="Tổng theo người nhận"
        aside={
          <div className="flex flex-wrap items-center gap-2">
            {atCap > 0 && <Badge tone="danger">{atCap} người nhận chạm trần</Badge>}
            <label className="flex items-center gap-2 text-small text-ink-soft">
              Ngày
              <Input
                type="date"
                value={day}
                max={vietnamToday()}
                aria-label="Chọn ngày"
                className="w-auto"
                onChange={(e) => setDay(e.target.value || vietnamToday())}
              />
            </label>
            {!isToday && (
              <Button variant="ghost" onClick={() => setDay(vietnamToday())}>
                Hôm nay
              </Button>
            )}
          </div>
        }
      >
        {ledgerError && (
          <div className="mb-3">
            <Notice tone="danger">{ledgerError}</Notice>
          </div>
        )}
        <TableShell headers={["Người nhận", "Loại", "Tài khoản", "Đã gửi / trần"]} minWidth={640}>
          {totals.length === 0 && (
            <EmptyRow
              colSpan={4}
              text={loadingLedger ? "Đang tải…" : "Ngày này chưa gửi tin nào."}
            />
          )}
          {totals.map((total) => {
            const capped = total.limit > 0 && total.sent >= total.limit;
            return (
              <tr
                key={`${total.account_id}:${total.recipient_kind}:${total.recipient_id}`}
                className={cx(
                  "border-b border-line/60 last:border-0",
                  capped ? "bg-danger-soft" : "hover:bg-row-hover",
                )}
              >
                <td className="px-4 py-3">
                  <div className="truncate font-medium text-ink">{recipientLabel(total)}</div>
                  {total.recipient_name && (
                    <div className="truncate font-mono text-label text-ink-soft">{total.recipient_id}</div>
                  )}
                </td>
                <td className="px-4 py-3">
                  <Badge tone="neutral">{SEND_GUARD_KIND_LABELS[total.recipient_kind]}</Badge>
                </td>
                <td className="px-4 py-3 font-mono text-label text-ink-soft">{total.account_id || "—"}</td>
                <td className="px-4 py-3 whitespace-nowrap">
                  <span className={cx("font-semibold", capped ? "text-danger" : "text-ink")}>
                    {total.sent} / {total.limit}
                  </span>
                  {capped && <span className="ml-2 text-label text-danger">Chạm trần</span>}
                </td>
              </tr>
            );
          })}
        </TableShell>
      </Card>

      {/* Từng lần gửi */}
      <Card
        title="Từng lần gửi"
        aside={entries.length > 0 ? <Badge tone="neutral">{entries.length} lần</Badge> : undefined}
      >
        <p className="mb-3 text-small text-ink-soft">
          Sổ không lưu nội dung tin, chỉ số ký tự. Giữ 30 ngày gần nhất; hiện tối đa 200 lần mới nhất của ngày.
        </p>
        <TableShell
          headers={["Giờ", "Nguồn", "Tài khoản", "Thao tác", "Người nhận", "Kết quả", "Lý do", "Ký tự"]}
          minWidth={1040}
        >
          {entries.length === 0 && (
            <EmptyRow colSpan={8} text={loadingLedger ? "Đang tải…" : "Không có lần gửi nào."} />
          )}
          {entries.map((entry) => (
            <tr key={entry.id} className="border-b border-line/60 last:border-0 hover:bg-row-hover">
              <td className="px-4 py-3 font-mono text-label whitespace-nowrap text-ink-soft">
                {formatClock(entry.at)}
              </td>
              <td className="px-4 py-3">
                <span className="text-ink">{sourceText(entry)}</span>
              </td>
              <td className="px-4 py-3 font-mono text-label text-ink-soft">{entry.account_id || "—"}</td>
              <td className="px-4 py-3 font-mono text-label text-ink">{entry.action || "—"}</td>
              <td className="px-4 py-3">
                <div className="truncate text-ink">{recipientLabel(entry)}</div>
                <div className="text-label text-ink-soft">
                  {SEND_GUARD_KIND_LABELS[entry.recipient_kind]}
                  {entry.recipient_name && (
                    <span className="font-mono"> · {entry.recipient_id}</span>
                  )}
                </div>
              </td>
              <td className="px-4 py-3">
                <Badge tone={STATUS_TONE[entry.status]}>{SEND_GUARD_STATUS_LABELS[entry.status]}</Badge>
              </td>
              <td className="px-4 py-3 text-small text-ink-soft">{entry.reason ?? "—"}</td>
              <td className="px-4 py-3 text-right text-ink-soft">{entry.text_chars}</td>
            </tr>
          ))}
        </TableShell>
        {(ledger?.dropped ?? 0) > 0 && (
          <p className="mt-3 text-small text-warning">
            Sổ ngày này đã đầy: {ledger?.dropped} lần gửi không ghi được vào sổ (vẫn tính vào trần).
          </p>
        )}
      </Card>
    </div>
  );
}
