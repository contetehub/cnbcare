// "Kế toán MISA": the AMIS connection, sending a CRM order to MISA as a voucher, the vouchers sent so far, and the
// CRM ↔ MISA reconciliation. The CRM talks to MISA itself; this screen only calls `/api/v1/hub/misa/**`.
// Every amount shown is the server's own figure. A voucher whose outcome is unknown may already be in MISA's books,
// so no control on this screen sends its order again: it has to be reconciled first.
import { Fragment, useCallback, useMemo, useRef, useState, type FormEvent } from "react";

import { EmptyState, FilterChip, Notice, RetryNotice, Spinner } from "@/components/ops/ops-ui";
import { useToast } from "@/components/ops/toast";
import { ApiError, errorMessage } from "@/lib/api/client";
import { formatVnd } from "@/lib/catalog/catalog-view";
import { Link } from "@/lib/link";
import { formatDate, formatDateTime } from "@/lib/ops/format";
import {
  hubMisaGetConfig,
  hubMisaListVouchers,
  hubMisaReconcile,
  hubMisaSaveConfig,
  hubMisaSyncVoucher,
} from "@/lib/pemahub/client";
import type {
  HubList,
  HubMisaConfig,
  HubMisaConfigInput,
  HubMisaConnectionStatus,
  HubMisaMode,
  HubMisaReconcileReport,
  HubMisaReconcileRow,
  HubMisaReconcileStatus,
  HubMisaSyncInput,
  HubMisaVoucher,
  HubMisaVoucherLine,
  HubMisaVoucherStatus,
} from "@/lib/pemahub/types";
import { useLoad, type LoadState } from "@/lib/use-load";
import { Badge, type BadgeTone } from "@/ui/badge";
import { Button } from "@/ui/button";
import { Card } from "@/ui/card";
import { Field, FIELD_CONTROL_CLASS } from "@/ui/field";
import { EmptyRow, O_GHIM_PHAI, TableShell } from "@/ui/table-shell";
import { Tile } from "@/ui/tile";

const MODES: readonly HubMisaMode[] = ["sandbox", "production"];

const MODE_LABEL: Record<HubMisaMode, string> = {
  sandbox: "Dữ liệu thử (sandbox)",
  production: "Dữ liệu thật (production)",
};

const CONNECTION: Record<
  HubMisaConnectionStatus,
  { label: string; tone: BadgeTone; help: string }
> = {
  not_configured: {
    label: "Chưa thiết lập",
    tone: "neutral",
    help: "Nhập mã kết nối do quản trị MISA AMIS cấp để bắt đầu gửi chứng từ.",
  },
  unverified: {
    label: "Đã lưu mã · chưa kiểm tra",
    tone: "warning",
    help: "Mã đã lưu nhưng chưa có lần kết nối thành công nào với MISA.",
  },
  connected: {
    label: "Đã kết nối",
    tone: "success",
    help: "MISA đã chấp nhận mã kết nối.",
  },
  expired: {
    label: "Hết phiên",
    tone: "warning",
    help: "Phiên làm việc với MISA đã hết hạn. Nếu gửi chứng từ bị lỗi, hãy nhập lại mã kết nối.",
  },
  error: {
    label: "Lỗi kết nối",
    tone: "danger",
    help: "Chưa kết nối được với MISA. Kiểm tra mã công ty, ClientID và mã kết nối rồi lưu lại.",
  },
};

const VOUCHER_STATUS: Record<HubMisaVoucherStatus, { label: string; tone: BadgeTone }> = {
  pending: { label: "Đang chờ gửi", tone: "info" },
  synced: { label: "Đã vào MISA", tone: "success" },
  failed: { label: "Gửi lỗi", tone: "danger" },
  unknown_outcome: { label: "MISA chưa trả lời", tone: "warning" },
};

const RECONCILE_STATUS: Record<HubMisaReconcileStatus, { label: string; tone: BadgeTone }> = {
  matched: { label: "Khớp", tone: "success" },
  missing: { label: "Chưa có chứng từ", tone: "neutral" },
  mismatch: { label: "Lệch tiền", tone: "danger" },
  failed: { label: "Gửi lỗi", tone: "danger" },
  unknown_outcome: { label: "MISA chưa trả lời", tone: "warning" },
};

type ReportFilter = "all" | "issues" | HubMisaReconcileStatus;

const REPORT_FILTERS: readonly { id: ReportFilter; label: string }[] = [
  { id: "all", label: "Tất cả" },
  { id: "issues", label: "Cần xử lý" },
  { id: "matched", label: RECONCILE_STATUS.matched.label },
  { id: "missing", label: RECONCILE_STATUS.missing.label },
  { id: "mismatch", label: RECONCILE_STATUS.mismatch.label },
  { id: "failed", label: RECONCILE_STATUS.failed.label },
  { id: "unknown_outcome", label: RECONCILE_STATUS.unknown_outcome.label },
];

const PAGE_SIZE = 50;

const CELL = "px-4 py-3 text-body text-ink";
const MONEY = `${CELL} whitespace-nowrap tabular-nums`;
const ROW = "border-b border-line align-top last:border-0";

const formatCount = (count: number): string => count.toLocaleString("vi-VN");

/** "09:00 20/09/2026": the year matters in an accounting list. */
const timeOf = (iso: string | null): string =>
  iso ? `${formatDateTime(iso).slice(-5)} ${formatDate(iso)}` : "-";

const orderKey = (orderId: string): string => orderId.trim().toLowerCase();

/** Where a sync was started, so that its result is shown there. */
type SyncPlace = "form" | "report";
type SyncResult = { place: SyncPlace; tone: "success" | "info" | "warn" | "error"; text: string };
type SendOrder = (place: SyncPlace, orderId: string, customerCode?: string) => Promise<boolean>;

/** What the server says about the voucher after a sync. */
function describeVoucher(voucher: HubMisaVoucher): Omit<SyncResult, "place"> {
  switch (voucher.status) {
    case "synced":
      return {
        tone: "success",
        text: `Chứng từ ${voucher.ref_no} đã vào MISA${voucher.misa_ref_no ? `, số trong MISA: ${voucher.misa_ref_no}` : ""}.`,
      };
    case "pending":
      return { tone: "info", text: `Chứng từ ${voucher.ref_no} đang chờ gửi sang MISA.` };
    case "failed":
      return {
        tone: "error",
        text: `Chứng từ ${voucher.ref_no} gửi lỗi: ${voucher.error ?? "không có mô tả lỗi."}`,
      };
    case "unknown_outcome":
      return {
        tone: "warn",
        text: `MISA chưa trả lời chứng từ ${voucher.ref_no}. Đối soát trước, không gửi lại.`,
      };
  }
}

/** The request left the browser, but nothing proves whether MISA got the voucher. */
function isUnclear(e: unknown): boolean {
  return !(e instanceof ApiError) || e.status === 0 || e.status >= 500;
}

export function HubMisaView() {
  const config = useLoad(hubMisaGetConfig);
  const vouchers = useLoad(hubMisaListVouchers);
  const report = useLoad(hubMisaReconcile);
  const [syncing, setSyncing] = useState<string | null>(null);
  const [result, setResult] = useState<SyncResult | null>(null);
  const [filter, setFilter] = useState<ReportFilter>("all");
  // A ref, not the state: a second click can come before React renders the disabled button.
  const sending = useRef(false);
  const reportRef = useRef<HTMLDivElement>(null);

  /** Orders that must not be sent, by either list on screen. */
  const unknownOrders = useMemo(() => {
    const rows = [...(vouchers.data?.items ?? []), ...(report.data?.rows ?? [])];
    return new Set(
      rows.filter((x) => x.status === "unknown_outcome").map((x) => orderKey(x.order_id)),
    );
  }, [vouchers.data, report.data]);

  const notConfigured = config.data?.configured === false;

  function reloadLists() {
    vouchers.reload();
    report.reload();
  }

  const send: SendOrder = async (place, orderId, customerCode) => {
    if (sending.current || notConfigured) return false;
    sending.current = true;
    setSyncing(orderKey(orderId));
    setResult(null);
    let sent = false;
    try {
      // The lists on screen may be old: ask again right before sending, so an unanswered voucher is never repeated.
      const { items } = await hubMisaListVouchers();
      const known = items.find((v) => orderKey(v.order_id) === orderKey(orderId));
      if (known?.status === "unknown_outcome" || unknownOrders.has(orderKey(orderId))) {
        setResult({
          place,
          tone: "warn",
          text: "Chưa gửi: MISA chưa trả lời lần gửi trước của đơn này. Đối soát trước, không gửi lại.",
        });
        return false;
      }
      const input: HubMisaSyncInput = { order_id: orderId };
      // Without a code the server uses the patient's, so a retry repeats the other code the voucher was made with.
      const kept =
        place === "report" && known?.customer_code !== known?.patient_code
          ? known?.customer_code
          : null;
      const code = customerCode || kept;
      if (code) input.customer_code = code;
      sent = true;
      const voucher = await hubMisaSyncVoucher(input);
      setResult({ place, ...describeVoucher(voucher) });
      return voucher.status === "synced" || voucher.status === "pending";
    } catch (e: unknown) {
      const message = errorMessage(e);
      if (!sent) {
        setResult({
          place,
          tone: "error",
          text: `Chưa gửi, vì không kiểm tra được chứng từ cũ của đơn: ${message}`,
        });
      } else if (isUnclear(e)) {
        setResult({
          place,
          tone: "warn",
          text: `Chưa rõ MISA đã nhận chứng từ hay chưa (${message}). Xem lại đối soát trước khi gửi lần nữa.`,
        });
      } else {
        setResult({ place, tone: "error", text: `Không gửi được chứng từ: ${message}` });
      }
      return false;
    } finally {
      sending.current = false;
      setSyncing(null);
      reloadLists();
      config.refresh(); // sending also moves the connection status and its last error
    }
  };

  function showUnknown() {
    setFilter("unknown_outcome");
    reportRef.current?.scrollIntoView({ behavior: "smooth", block: "start" });
  }

  return (
    <div className="space-y-4">
      {unknownOrders.size > 0 && (
        <Notice
          tone="warn"
          action={
            <Button variant="secondary" onClick={showUnknown}>
              Xem trong đối soát
            </Button>
          }
        >
          <strong className="block text-body font-bold">
            MISA chưa trả lời {formatCount(unknownOrders.size)} đơn. Không gửi lại các đơn này.
          </strong>
          Chứng từ có thể đã nằm trong MISA, gửi lần nữa có thể bị ghi hai lần. Tìm số chứng từ
          trong MISA AMIS, rồi bấm Đối soát lại để cập nhật.
        </Notice>
      )}

      <ConfigCard config={config} syncing={syncing !== null} onSaved={reloadLists} />
      <SyncCard
        mode={config.data?.mode}
        notConfigured={notConfigured}
        syncing={syncing}
        unknownOrders={unknownOrders}
        result={result?.place === "form" ? result : null}
        send={send}
      />
      <VoucherCard vouchers={vouchers} />
      <div ref={reportRef} className="scroll-mt-20">
        <ReportCard
          report={report}
          filter={filter}
          onFilter={setFilter}
          notConfigured={notConfigured}
          syncing={syncing}
          unknownOrders={unknownOrders}
          result={result?.place === "report" ? result : null}
          send={send}
        />
      </div>
    </div>
  );
}

function Fact({ label, value }: { label: string; value: string | null }) {
  return (
    <div className="min-w-0">
      <dt className="text-small text-ink-soft">{label}</dt>
      <dd className="text-body font-semibold break-words text-ink">{value || "-"}</dd>
    </div>
  );
}

/** Always mounted, so a screen reader announces the result when it comes in. */
function ResultNotice({ result }: { result: SyncResult | null }) {
  return (
    <div aria-live="polite" className="empty:hidden">
      {result && <Notice tone={result.tone}>{result.text}</Notice>}
    </div>
  );
}

/* ------------------------------------------------------------------ Connection */

function ConfigCard({
  config,
  syncing,
  onSaved,
}: {
  config: LoadState<HubMisaConfig>;
  syncing: boolean;
  onSaved: () => void;
}) {
  const { data, error, loading, reload, refresh, setData } = config;
  const { push } = useToast();
  // null: open only while there is nothing saved yet.
  const [opened, setOpened] = useState<boolean | null>(null);
  const [saving, setSaving] = useState(false);
  const [version, setVersion] = useState(0);

  if (!data) {
    return (
      <Card title="Kết nối MISA AMIS Kế toán">
        {error && !loading ? (
          <RetryNotice message={error} onRetry={reload} />
        ) : (
          <Spinner label="Đang tải kết nối MISA" />
        )}
      </Card>
    );
  }

  const status = CONNECTION[data.status];
  const open = opened ?? !data.configured;

  function saved(next: HubMisaConfig) {
    setData(next);
    refresh(); // replaces a load that started before the save
    setOpened(null);
    setVersion(version + 1); // a new form: nothing typed, the secrets first of all, stays behind
    push("success", "Đã lưu kết nối MISA.");
    onSaved();
  }

  return (
    <Card
      title="Kết nối MISA AMIS Kế toán"
      subtitle="CRM gửi chứng từ bán hàng thẳng sang MISA bằng kết nối này."
      aside={
        <div className="flex flex-wrap gap-2">
          {data.configured && (
            <Button
              variant="secondary"
              aria-expanded={open}
              disabled={saving}
              onClick={() => setOpened(!open)}
            >
              {open ? "Đóng" : "Sửa kết nối"}
            </Button>
          )}
          <Button variant="secondary" disabled={loading || saving} onClick={reload}>
            {loading ? "Đang tải…" : "Tải lại"}
          </Button>
        </div>
      }
    >
      <div className="space-y-4">
        {error && !loading && <RetryNotice message={error} onRetry={reload} />}
        <div>
          <div className="flex flex-wrap items-center gap-2">
            <Badge tone={status.tone}>{status.label}</Badge>
            <Badge dot={false}>{MODE_LABEL[data.mode]}</Badge>
          </div>
          <p className="mt-2 text-body text-ink-soft">{status.help}</p>
        </div>
        {data.last_error && (
          <Notice tone={data.status === "error" ? "error" : "warn"}>
            Lỗi gần nhất khi làm việc với MISA: {data.last_error}
          </Notice>
        )}
        <dl className="grid grid-cols-1 gap-3 sm:grid-cols-2 xl:grid-cols-4">
          <Fact label="Mã công ty" value={data.org_company_code} />
          <Fact
            label="ClientID"
            value={data.client_id_set ? (data.client_id_masked ?? "Đã lưu") : "Chưa lưu"}
          />
          <Fact label="Mã kết nối" value={data.access_code_set ? "Đã lưu" : "Chưa lưu"} />
          <Fact
            label="Phiên MISA dùng được đến"
            value={data.token_expires_at ? timeOf(data.token_expires_at) : "Chưa có phiên"}
          />
          <Fact label="ID chi nhánh" value={data.branch_id} />
          <Fact label="ID kho" value={data.stock_id} />
          <Fact label="Cập nhật lúc" value={timeOf(data.updated_at)} />
        </dl>
        {open && (
          <ConfigForm
            key={version}
            config={data}
            locked={saving || syncing}
            saving={saving}
            onSaving={setSaving}
            onSaved={saved}
          />
        )}
      </div>
    </Card>
  );
}

function ConfigForm({
  config,
  locked,
  saving,
  onSaving,
  onSaved,
}: {
  config: HubMisaConfig;
  locked: boolean;
  saving: boolean;
  onSaving: (saving: boolean) => void;
  onSaved: (next: HubMisaConfig) => void;
}) {
  const [mode, setMode] = useState<HubMisaMode>(config.mode);
  const [org, setOrg] = useState(config.org_company_code);
  const [client, setClient] = useState("");
  const [code, setCode] = useState("");
  const [branch, setBranch] = useState(config.branch_id ?? "");
  const [stock, setStock] = useState(config.stock_id ?? "");
  const [error, setError] = useState("");
  const submitting = useRef(false);

  const ready =
    org.trim() !== "" &&
    (config.client_id_set || client.trim() !== "") &&
    (config.access_code_set || code.trim() !== "");

  async function submit(e: FormEvent) {
    e.preventDefault();
    if (submitting.current || locked || !ready) return;
    submitting.current = true;
    onSaving(true);
    setError("");
    const input: HubMisaConfigInput = {
      mode,
      org_company_code: org.trim(),
      branch_id: branch.trim() || null,
      stock_id: stock.trim() || null,
    };
    // An empty box means "keep the saved one": the field is left out, not sent empty.
    if (client.trim()) input.client_id = client.trim();
    if (code.trim()) input.access_code = code.trim();
    try {
      onSaved(await hubMisaSaveConfig(input));
    } catch (e: unknown) {
      setError(errorMessage(e));
    } finally {
      submitting.current = false;
      onSaving(false);
    }
  }

  return (
    <form
      onSubmit={(e) => void submit(e)}
      noValidate
      autoComplete="off"
      className="border-t border-line pt-4"
    >
      <div className="grid grid-cols-1 gap-x-4 sm:grid-cols-2">
        <Field label="Môi trường" required>
          {(control) => (
            <select
              {...control}
              value={mode}
              disabled={locked}
              onChange={(e) => {
                const next = MODES.find((m) => m === e.target.value);
                if (next) setMode(next);
              }}
              className={FIELD_CONTROL_CLASS}
            >
              {MODES.map((m) => (
                <option key={m} value={m}>
                  {MODE_LABEL[m]}
                </option>
              ))}
            </select>
          )}
        </Field>
        <Field label="Mã công ty" hint="Mã org_company_code trong MISA AMIS." required>
          {(control) => (
            <input
              {...control}
              value={org}
              maxLength={120}
              disabled={locked}
              onChange={(e) => setOrg(e.target.value)}
              className={FIELD_CONTROL_CLASS}
            />
          )}
        </Field>
        <Field
          label="ClientID"
          required={!config.client_id_set}
          hint={
            config.client_id_set
              ? `Đã lưu${config.client_id_masked ? `: ${config.client_id_masked}` : ""}. Bỏ trống để giữ mã này.`
              : "Lấy tại trang MISA Developer."
          }
        >
          {(control) => (
            <input
              {...control}
              value={client}
              maxLength={120}
              autoComplete="off"
              placeholder={config.client_id_set ? "Giữ mã đã lưu" : undefined}
              disabled={locked}
              onChange={(e) => setClient(e.target.value)}
              className={FIELD_CONTROL_CLASS}
            />
          )}
        </Field>
        <Field
          label="Mã kết nối (access_code)"
          required={!config.access_code_set}
          hint={
            config.access_code_set
              ? "Đã lưu. Bỏ trống để giữ mã này."
              : "Không hiện lại sau khi lưu."
          }
        >
          {(control) => (
            <input
              {...control}
              type="password"
              value={code}
              maxLength={2048}
              autoComplete="new-password"
              placeholder={config.access_code_set ? "Giữ mã đã lưu" : undefined}
              disabled={locked}
              onChange={(e) => setCode(e.target.value)}
              className={FIELD_CONTROL_CLASS}
            />
          )}
        </Field>
        <Field label="ID chi nhánh" hint="Bỏ trống nếu không có.">
          {(control) => (
            <input
              {...control}
              value={branch}
              maxLength={64}
              disabled={locked}
              onChange={(e) => setBranch(e.target.value)}
              className={FIELD_CONTROL_CLASS}
            />
          )}
        </Field>
        <Field label="ID kho" hint="Bỏ trống nếu không có.">
          {(control) => (
            <input
              {...control}
              value={stock}
              maxLength={64}
              disabled={locked}
              onChange={(e) => setStock(e.target.value)}
              className={FIELD_CONTROL_CLASS}
            />
          )}
        </Field>
      </div>
      <div className="space-y-3">
        {mode === "production" && (
          <Notice tone="warn">
            Đây là dữ liệu thật: chứng từ gửi đi sẽ vào sổ kế toán của công ty. Kiểm tra đúng mã
            công ty trước khi lưu.
          </Notice>
        )}
        {error && <Notice tone="error">Chưa lưu được: {error}</Notice>}
        <Button type="submit" disabled={locked || !ready}>
          {saving ? "Đang lưu…" : "Lưu kết nối"}
        </Button>
      </div>
    </form>
  );
}

/* ------------------------------------------------------------------ Send one order */

function SyncCard({
  mode,
  notConfigured,
  syncing,
  unknownOrders,
  result,
  send,
}: {
  mode: HubMisaMode | undefined;
  notConfigured: boolean;
  syncing: string | null;
  unknownOrders: ReadonlySet<string>;
  result: SyncResult | null;
  send: SendOrder;
}) {
  const [orderId, setOrderId] = useState("");
  const [customerCode, setCustomerCode] = useState("");
  const blocked = unknownOrders.has(orderKey(orderId));
  const locked = syncing !== null || notConfigured;

  async function submit(e: FormEvent) {
    e.preventDefault();
    if (locked || blocked || orderId.trim() === "") return;
    if (await send("form", orderId.trim(), customerCode.trim())) {
      setOrderId("");
      setCustomerCode("");
    }
  }

  return (
    <Card
      title="Gửi một đơn sang MISA"
      subtitle="Mỗi đơn chỉ có một chứng từ. Gửi lại đơn đã vào MISA không tạo thêm chứng từ mới."
      aside={mode && <Badge dot={false}>{MODE_LABEL[mode]}</Badge>}
    >
      <form onSubmit={(e) => void submit(e)} noValidate autoComplete="off">
        <div className="grid grid-cols-1 gap-x-4 sm:grid-cols-2">
          <Field
            label="Mã đơn trong CRM"
            required
            hint="Chép mã đơn ở bảng đối soát bên dưới."
            error={
              blocked
                ? "MISA chưa trả lời lần gửi trước của đơn này. Đối soát trước, không gửi lại."
                : undefined
            }
          >
            {(control) => (
              <input
                {...control}
                value={orderId}
                maxLength={120}
                disabled={locked}
                onChange={(e) => setOrderId(e.target.value)}
                className={FIELD_CONTROL_CLASS}
              />
            )}
          </Field>
          <Field label="Mã khách trong MISA" hint="Bỏ trống để dùng mã khách của CRM.">
            {(control) => (
              <input
                {...control}
                value={customerCode}
                maxLength={120}
                disabled={locked}
                onChange={(e) => setCustomerCode(e.target.value)}
                className={FIELD_CONTROL_CLASS}
              />
            )}
          </Field>
        </div>
        <div className="space-y-3">
          {notConfigured && <Notice>Lưu kết nối MISA ở trên trước khi gửi chứng từ.</Notice>}
          <ResultNotice result={result} />
          {!blocked && (
            <Button type="submit" disabled={locked || orderId.trim() === ""}>
              {syncing !== null ? "Đang gửi…" : "Gửi sang MISA"}
            </Button>
          )}
        </div>
      </form>
    </Card>
  );
}

/* ------------------------------------------------------------------ Vouchers */

const VOUCHER_HEADERS = [
  "Số chứng từ",
  "Khách hàng",
  "Tổng tiền",
  "Đã thu",
  "Số lần gửi",
  "Trạng thái",
  "",
];

function VoucherCard({ vouchers }: { vouchers: LoadState<HubList<HubMisaVoucher>> }) {
  const { data, error, loading, reload } = vouchers;
  const [limit, setLimit] = useState(PAGE_SIZE);
  const [openId, setOpenId] = useState<string | null>(null);
  const rest = (data?.items.length ?? 0) - limit;

  return (
    <Card
      title="Chứng từ đã gửi"
      subtitle="Mới nhất ở trên. Bấm Xem hàng để xem từng dòng của chứng từ."
      aside={
        <Button variant="secondary" disabled={loading} onClick={reload}>
          {loading ? "Đang tải…" : "Tải lại"}
        </Button>
      }
    >
      <div className="space-y-4">
        {error && !loading && <RetryNotice message={error} onRetry={reload} />}
        {!data && (loading || !error) && <Spinner label="Đang tải chứng từ" />}
        {data && data.items.length === 0 && (
          <EmptyState
            title="Chưa có chứng từ nào"
            hint="Chứng từ hiện ở đây sau khi gửi một đơn sang MISA."
          />
        )}
        {data && data.items.length > 0 && (
          <>
            <TableShell headers={VOUCHER_HEADERS} minWidth={980} ghimCotCuoi>
              {data.items.slice(0, limit).map((voucher) => (
                <VoucherRows
                  key={voucher.id}
                  voucher={voucher}
                  open={openId === voucher.id}
                  onToggle={() => setOpenId(openId === voucher.id ? null : voucher.id)}
                />
              ))}
            </TableShell>
            {rest > 0 && (
              <Button variant="secondary" onClick={() => setLimit(limit + PAGE_SIZE)}>
                Xem thêm ({formatCount(rest)})
              </Button>
            )}
            {data.total > data.items.length && (
              <p className="text-small text-ink-soft">
                Đang có {formatCount(data.items.length)} chứng từ mới nhất trong tổng số{" "}
                {formatCount(data.total)}.
              </p>
            )}
          </>
        )}
      </div>
    </Card>
  );
}

/** The voucher and, when open, its lines. There is no send button here, whatever the status. */
function VoucherRows({
  voucher,
  open,
  onToggle,
}: {
  voucher: HubMisaVoucher;
  open: boolean;
  onToggle: () => void;
}) {
  const status = VOUCHER_STATUS[voucher.status];
  const unknown = voucher.status === "unknown_outcome";
  const unmatched = voucher.lines.filter((x) => x.inventory_item_id === null).length;
  return (
    <Fragment>
      <tr className={unknown ? `${ROW} bg-warning-soft` : ROW}>
        <td className={CELL}>
          <p className="font-semibold whitespace-nowrap">{voucher.ref_no}</p>
          <p className="text-small text-ink-soft">
            Số trong MISA: {voucher.misa_ref_no ?? "chưa có"}
          </p>
          <p className="text-small text-ink-soft">Lập lúc {timeOf(voucher.created_at)}</p>
        </td>
        <td className={CELL}>
          <p>{voucher.patient_name ?? "-"}</p>
          <p className="text-small text-ink-soft">{voucher.patient_code ?? "Không có mã khách"}</p>
        </td>
        <td className={`${MONEY} font-semibold`}>{formatVnd(voucher.total_vnd)}</td>
        <td className={MONEY}>{formatVnd(voucher.received_vnd)}</td>
        <td className={`${CELL} tabular-nums`}>{formatCount(voucher.attempts)}</td>
        <td className="max-w-80 px-4 py-3">
          <Badge tone={status.tone}>{status.label}</Badge>
          {unknown && (
            <p className="mt-1 text-small font-semibold text-warning">
              Đối soát trước, không gửi lại.
            </p>
          )}
          {voucher.error && (
            <p
              className={`mt-1 text-small break-words ${unknown ? "text-warning" : "text-danger"}`}
            >
              {voucher.error}
            </p>
          )}
          {unmatched > 0 && (
            <p className="mt-1 text-small text-warning">
              {formatCount(unmatched)} dòng chưa khớp mã hàng trong MISA
            </p>
          )}
        </td>
        <td className={`px-4 py-3 ${O_GHIM_PHAI}`}>
          <Button
            variant="secondary"
            aria-expanded={open}
            aria-label={`${open ? "Đóng" : "Xem hàng"} chứng từ ${voucher.ref_no}`}
            onClick={onToggle}
          >
            {open ? "Đóng" : "Xem hàng"}
          </Button>
        </td>
      </tr>
      {open && (
        <tr className={ROW}>
          <td colSpan={VOUCHER_HEADERS.length} className="bg-tile px-4 py-4">
            <VoucherDetail voucher={voucher} />
          </td>
        </tr>
      )}
    </Fragment>
  );
}

function VoucherDetail({ voucher }: { voucher: HubMisaVoucher }) {
  const headers = ["Mã hàng", "Tên hàng", "Đơn vị", "Số lượng", "Đơn giá", "Thành tiền"];
  return (
    <div className="space-y-3">
      <dl className="grid grid-cols-1 gap-3 sm:grid-cols-3">
        <Fact label="Mã đơn trong CRM" value={voucher.order_id} />
        <Fact label="Mã khách trong MISA" value={voucher.customer_code} />
        <Fact label="Vào MISA lúc" value={voucher.synced_at ? timeOf(voucher.synced_at) : "Chưa"} />
      </dl>
      <TableShell headers={headers} minWidth={760}>
        {voucher.lines.length === 0 && (
          <EmptyRow colSpan={headers.length} text="Chứng từ không có dòng hàng nào." />
        )}
        {voucher.lines.map((line, i) => (
          <VoucherLine key={i} line={line} />
        ))}
      </TableShell>
    </div>
  );
}

function VoucherLine({ line }: { line: HubMisaVoucherLine }) {
  return (
    <tr className={ROW}>
      <td className={`${CELL} whitespace-nowrap`}>{line.product_code}</td>
      <td className={CELL}>
        <p>{line.name}</p>
        {line.inventory_item_id === null && (
          <p className="mt-1">
            <Badge tone="warning">Chưa khớp mã hàng trong MISA</Badge>
          </p>
        )}
      </td>
      <td className={CELL}>{line.unit}</td>
      <td className={`${CELL} tabular-nums`}>{formatCount(line.quantity)}</td>
      <td className={MONEY}>{formatVnd(line.unit_price_vnd)}</td>
      <td className={`${MONEY} font-semibold`}>{formatVnd(line.amount_vnd)}</td>
    </tr>
  );
}

/* ------------------------------------------------------------------ Reconciliation */

const REPORT_HEADERS = [
  "Đơn trong CRM",
  "Khách hàng",
  "Tiền trong CRM",
  "Chứng từ",
  "Tiền chứng từ",
  "Chênh lệch",
  "Trạng thái",
  "",
];

function inFilter(row: HubMisaReconcileRow, filter: ReportFilter): boolean {
  if (filter === "all") return true;
  if (filter === "issues") return row.status !== "matched";
  return row.status === filter;
}

function ReportCard({
  report,
  filter,
  onFilter,
  notConfigured,
  syncing,
  unknownOrders,
  result,
  send,
}: {
  report: LoadState<HubMisaReconcileReport>;
  filter: ReportFilter;
  onFilter: (next: ReportFilter) => void;
  notConfigured: boolean;
  syncing: string | null;
  unknownOrders: ReadonlySet<string>;
  result: SyncResult | null;
  send: SendOrder;
}) {
  const { data, error, loading, reload } = report;
  const [limit, setLimit] = useState(PAGE_SIZE);
  const choose = useCallback(
    (next: ReportFilter) => {
      onFilter(next);
      setLimit(PAGE_SIZE);
    },
    [onFilter],
  );
  const rows = useMemo(
    () => (data?.rows ?? []).filter((row) => inFilter(row, filter)),
    [data, filter],
  );
  const rest = rows.length - limit;
  // Also while reloading or after a failed reload: the status on screen may be the one before the last sync.
  const locked = syncing !== null || notConfigured || loading || error !== "";
  // Only the two counts the server gives; the other filters go without a number.
  const counts: Partial<Record<ReportFilter, number>> = data
    ? { issues: data.issue_count, matched: data.matched_count }
    : {};

  return (
    <Card
      title="Đối soát CRM và MISA"
      subtitle={
        data
          ? `Đơn từ ${formatDate(data.from_date)} đến ${formatDate(data.to_date)}. Số liệu lúc ${timeOf(data.generated_at)}.`
          : "So từng đơn trong CRM với chứng từ trong MISA."
      }
      aside={
        <Button variant="secondary" disabled={loading || syncing !== null} onClick={reload}>
          {loading ? "Đang đối soát…" : "Đối soát lại"}
        </Button>
      }
    >
      <div className="space-y-4">
        {error && !loading && <RetryNotice message={error} onRetry={reload} />}
        <ResultNotice result={result} />
        {!data && (loading || !error) && <Spinner label="Đang đối soát" />}
        {data && (
          <>
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 xl:grid-cols-6">
              <Tile
                className="xl:col-span-2"
                label="Tiền đơn trong CRM"
                value={formatVnd(data.order_total_vnd)}
                note={`${formatCount(data.order_count)} đơn`}
              />
              <Tile
                className="xl:col-span-2"
                label="Tiền chứng từ MISA đã nhận"
                value={formatVnd(data.voucher_total_vnd)}
                note={`${formatCount(data.voucher_count)} chứng từ`}
              />
              <Tile
                className="sm:col-span-2"
                label="Chênh lệch"
                value={formatVnd(data.difference_vnd)}
                note={data.difference_vnd === 0 ? "Hai bên bằng nhau" : "CRM và MISA đang lệch"}
                tone={data.difference_vnd === 0 ? "success" : "danger"}
              />
              <Tile
                className="xl:col-span-3"
                label="Đơn đã khớp"
                value={formatCount(data.matched_count)}
              />
              <Tile
                className="xl:col-span-3"
                label="Đơn cần xử lý"
                value={formatCount(data.issue_count)}
              />
            </div>
            {data.rows.length === 0 ? (
              <EmptyState
                title="Không có đơn nào để đối soát"
                hint="Khoảng ngày này chưa có đơn trong CRM."
              />
            ) : (
              <>
                <div role="group" aria-label="Lọc theo trạng thái" className="flex flex-wrap gap-2">
                  {REPORT_FILTERS.map(({ id, label }) => (
                    <FilterChip
                      key={id}
                      selected={filter === id}
                      count={counts[id]}
                      onClick={() => choose(id)}
                    >
                      {label}
                    </FilterChip>
                  ))}
                </div>
                <TableShell headers={REPORT_HEADERS} minWidth={1120} ghimCotCuoi>
                  {rows.length === 0 && (
                    <EmptyRow
                      colSpan={REPORT_HEADERS.length}
                      text="Không có đơn nào ở trạng thái này."
                    />
                  )}
                  {rows.slice(0, limit).map((row) => (
                    <ReportRow
                      key={row.order_id}
                      row={row}
                      locked={locked}
                      syncing={syncing === orderKey(row.order_id)}
                      unknown={
                        row.status === "unknown_outcome" ||
                        unknownOrders.has(orderKey(row.order_id))
                      }
                      onSend={() => void send("report", row.order_id)}
                    />
                  ))}
                </TableShell>
                {rest > 0 && (
                  <Button variant="secondary" onClick={() => setLimit(limit + PAGE_SIZE)}>
                    Xem thêm ({formatCount(rest)})
                  </Button>
                )}
              </>
            )}
          </>
        )}
      </div>
    </Card>
  );
}

function ReportRow({
  row,
  locked,
  syncing,
  unknown,
  onSend,
}: {
  row: HubMisaReconcileRow;
  locked: boolean;
  syncing: boolean;
  unknown: boolean;
  onSend: () => void;
}) {
  const status = RECONCILE_STATUS[row.status];
  const canSend = !unknown && (row.status === "missing" || row.status === "failed");
  return (
    <tr className={unknown ? `${ROW} bg-warning-soft` : ROW}>
      <td className={CELL}>
        <Link
          href={`/orders/${row.order_id}`}
          className="font-semibold break-all text-link hover:underline"
        >
          {row.order_id}
        </Link>
        <p className="text-small text-ink-soft">{formatDate(row.order_date)}</p>
      </td>
      <td className={CELL}>
        <p>{row.patient_name}</p>
        <p className="text-small text-ink-soft">{row.patient_code}</p>
      </td>
      <td className={`${MONEY} font-semibold`}>{formatVnd(row.order_total_vnd)}</td>
      <td className={`${CELL} whitespace-nowrap`}>{row.voucher_ref_no ?? "-"}</td>
      <td className={MONEY}>
        {row.voucher_total_vnd === null ? "-" : formatVnd(row.voucher_total_vnd)}
      </td>
      <td className={`${MONEY} ${row.difference_vnd === 0 ? "" : "font-semibold text-danger"}`}>
        {row.voucher_total_vnd === null ? "-" : formatVnd(row.difference_vnd)}
      </td>
      <td className="px-4 py-3">
        <Badge tone={status.tone}>{status.label}</Badge>
      </td>
      <td className={`px-4 py-3 ${O_GHIM_PHAI}`}>
        {canSend && (
          <Button
            disabled={locked}
            aria-label={`Đồng bộ ngay đơn ${row.order_id}`}
            onClick={onSend}
          >
            {syncing ? "Đang gửi…" : "Đồng bộ ngay"}
          </Button>
        )}
        {unknown && (
          <p className="text-small font-semibold text-warning">
            Đối soát trước,
            <br />
            không gửi lại
          </p>
        )}
        {!unknown && row.status === "mismatch" && (
          <p className="text-small text-ink-soft">Kiểm tra tiền hai bên</p>
        )}
      </td>
    </tr>
  );
}
