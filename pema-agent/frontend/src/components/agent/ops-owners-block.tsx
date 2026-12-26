// Khối "Chủ ra lệnh qua Zalo" trên trang connector: danh sách (kênh gốc, mã người dùng Zalo, ghi chú) của những người
// nhắn riêng tới tài khoản Zalo thì được Điều hành phục vụ và duyệt nháp bằng câu lệnh. Đọc `GET`, lưu `PUT` (thay toàn
// bộ) route `/v1/plugins/connectors/ops-owners`. Trình duyệt kiểm trước đúng các giới hạn máy chủ kiểm; máy chủ trả 422
// thì hiện nguyên câu của nó. Danh sách trống = tắt.
import { useCallback, useEffect, useRef, useState } from "react";

import { EmptyRow, O_GHIM_PHAI, TableShell } from "@/components/admin/shared/ui-bits";
import { Badge, Button, Card, Input, Notice, Select } from "@/components/agent/plugin-kit";
import { ApiError } from "@/lib/agent/api";
import {
  charCount,
  getOpsOwners,
  OPS_OWNER_LABEL_MAX,
  OPS_OWNER_USER_ID_MAX,
  OPS_OWNERS_MAX_ROWS,
  opsOwnersProblem,
  putOpsOwners,
  type OpsOwner,
  type OpsOwnerChannel,
} from "@/lib/agent/ops-owners";

type Row = OpsOwner & { key: number };
type Outcome = { tone: "success" | "danger"; text: string };

function errorMessage(err: unknown): string {
  if (err instanceof ApiError) return err.message;
  return err instanceof Error ? err.message : "Đã xảy ra lỗi không xác định.";
}

function cleaned(rows: Row[]): OpsOwner[] {
  return rows.map((row) => ({
    channel: row.channel,
    user_id: row.user_id.trim(),
    label: row.label.trim(),
  }));
}

function sameOwners(a: OpsOwner[], b: OpsOwner[]): boolean {
  return JSON.stringify(a) === JSON.stringify(b);
}

/** Lựa chọn kênh: các kênh máy chủ báo, cộng kênh đã lưu mà nay không còn (để không mất dữ liệu khi mở trang). */
function channelOptions(channels: OpsOwnerChannel[], rows: Row[]) {
  const options = channels.map((ch) => ({
    value: ch.name,
    label: ch.listening ? `${ch.name} (${ch.connector})` : `${ch.name} (${ch.connector}, chưa nghe)`,
  }));
  const known = new Set(channels.map((ch) => ch.name));
  for (const row of rows) {
    if (row.channel && !known.has(row.channel)) {
      known.add(row.channel);
      options.push({ value: row.channel, label: `${row.channel} (không còn kết nối)` });
    }
  }
  return options;
}

export function OpsOwnersBlock() {
  const nextKey = useRef(1);
  const [channels, setChannels] = useState<OpsOwnerChannel[]>([]);
  const [rows, setRows] = useState<Row[]>([]);
  const [saved, setSaved] = useState<OpsOwner[]>([]);
  const [loading, setLoading] = useState(true);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const [outcome, setOutcome] = useState<Outcome | null>(null);

  const toRows = useCallback(
    (owners: OpsOwner[]): Row[] => owners.map((owner) => ({ ...owner, key: nextKey.current++ })),
    [],
  );

  const load = useCallback(async () => {
    setLoading(true);
    setLoadError(null);
    try {
      const state = await getOpsOwners();
      setChannels(state.channels);
      setRows(toRows(state.owners));
      setSaved(state.owners);
    } catch (err) {
      setLoadError(`Không tải được danh sách chủ. ${errorMessage(err)}`);
    } finally {
      setLoading(false);
    }
  }, [toRows]);

  useEffect(() => {
    void load();
  }, [load]);

  const owners = cleaned(rows);
  const problem = opsOwnersProblem(owners);
  const dirty = !sameOwners(owners, saved);
  const options = channelOptions(channels, rows);

  function update(key: number, patch: Partial<OpsOwner>) {
    setOutcome(null);
    setRows((current) => current.map((row) => (row.key === key ? { ...row, ...patch } : row)));
  }

  function addRow() {
    setOutcome(null);
    setRows((current) => [
      ...current,
      { key: nextKey.current++, channel: channels[0]?.name ?? "", user_id: "", label: "" },
    ]);
  }

  function removeRow(key: number) {
    setOutcome(null);
    setRows((current) => current.filter((row) => row.key !== key));
  }

  async function save() {
    if (problem) return;
    setSaving(true);
    setOutcome(null);
    try {
      const answer = await putOpsOwners(owners);
      setRows(toRows(answer.owners));
      setSaved(answer.owners);
      setOutcome({
        tone: "success",
        text:
          answer.owners.length === 0
            ? "Đã lưu. Danh sách trống: tính năng đang tắt."
            : `Đã lưu ${answer.owners.length} người.`,
      });
    } catch (err) {
      setOutcome({ tone: "danger", text: `Chưa lưu. ${errorMessage(err)}` });
    } finally {
      setSaving(false);
    }
  }

  return (
    <Card
      title="Chủ ra lệnh qua Zalo"
      aside={
        <Badge tone={saved.length > 0 ? "success" : "neutral"}>
          {saved.length > 0 ? `Đang bật · ${saved.length} người` : "Đang tắt"}
        </Badge>
      }
    >
      {loadError && (
        <div className="mb-3 flex flex-wrap items-center gap-3">
          <Notice tone="danger">{loadError}</Notice>
          <Button variant="secondary" onClick={() => void load()}>
            Thử lại
          </Button>
        </div>
      )}
      <TableShell headers={["Kênh", "Mã người dùng Zalo", "Ghi chú", ""]} minWidth={720} ghimCotCuoi>
        {rows.length === 0 && (
          <EmptyRow
            colSpan={4}
            text={loading ? "Đang tải…" : "Chưa có ai. Danh sách trống thì tính năng tắt."}
          />
        )}
        {rows.map((row, index) => (
          <tr key={row.key} className="border-b border-line/60 last:border-0">
            <td className="px-4 py-3">
              <Select
                aria-label={`Kênh dòng ${index + 1}`}
                value={row.channel}
                options={
                  row.channel ? options : [{ value: "", label: "Chọn kênh…" }, ...options]
                }
                disabled={saving}
                onChange={(e) => update(row.key, { channel: e.target.value })}
              />
            </td>
            <td className="px-4 py-3">
              <Input
                aria-label={`Mã người dùng Zalo dòng ${index + 1}`}
                value={row.user_id}
                placeholder="Ví dụ 1234567890123456789"
                maxLength={OPS_OWNER_USER_ID_MAX * 2}
                className="font-mono"
                disabled={saving}
                onChange={(e) => update(row.key, { user_id: e.target.value })}
              />
            </td>
            <td className="px-4 py-3">
              <Input
                aria-label={`Ghi chú dòng ${index + 1}`}
                value={row.label}
                placeholder="Ví dụ: Anh Thăng"
                disabled={saving}
                onChange={(e) => update(row.key, { label: e.target.value })}
              />
              {charCount(row.label.trim()) > OPS_OWNER_LABEL_MAX && (
                <span role="alert" className="mt-1 block text-label text-danger">
                  Tối đa {OPS_OWNER_LABEL_MAX} ký tự.
                </span>
              )}
            </td>
            <td className={`px-4 py-3 text-right ${O_GHIM_PHAI}`}>
              <Button variant="ghost" disabled={saving} onClick={() => removeRow(row.key)}>
                Xóa
              </Button>
            </td>
          </tr>
        ))}
      </TableShell>
      <div className="mt-3 flex flex-wrap items-center gap-3">
        <Button
          variant="secondary"
          disabled={loading || saving || rows.length >= OPS_OWNERS_MAX_ROWS}
          onClick={addRow}
        >
          Thêm dòng
        </Button>
        <Button
          busy={saving}
          disabled={loading || Boolean(loadError) || !dirty || problem !== null}
          onClick={() => void save()}
        >
          Lưu
        </Button>
        {dirty && !saving && <span className="text-small text-ink-soft">Có thay đổi chưa lưu.</span>}
        {rows.length >= OPS_OWNERS_MAX_ROWS && (
          <span className="text-small text-ink-soft">Đã đủ {OPS_OWNERS_MAX_ROWS} dòng.</span>
        )}
      </div>
      {problem && rows.length > 0 && (
        <div className="mt-3">
          <Notice tone="warning">{problem}</Notice>
        </div>
      )}
      {outcome && (
        <div className="mt-3">
          <Notice tone={outcome.tone}>{outcome.text}</Notice>
        </div>
      )}
      <p className="mt-3 text-small text-ink-soft">
        Trống = tắt. Chỉ áp cho tin nhắn riêng, không áp trong nhóm. Người trong danh sách nhắn riêng tới tài khoản
        Zalo này sẽ được Điều hành phục vụ và duyệt nháp bằng tin <code>duyệt &lt;mã&gt;</code> /{" "}
        <code>hủy &lt;mã&gt;</code>.
      </p>
    </Card>
  );
}
