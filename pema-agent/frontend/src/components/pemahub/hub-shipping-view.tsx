// "Vận chuyển (GHTK)": shipments, a quick fee quote for the front desk, a new shipment, the log of what GHTK sent
// back, and the connection. The CRM server owns the rules and the data; this screen only calls `/api/v1/hub/ghtk/**`.
// One rule shapes the whole file: a parcel is never sent twice. One form keeps one `partner_id` until the person
// starts another shipment, and a shipment whose outcome is unknown can be looked up but has no way to be sent again.
import { useCallback, useEffect, useRef, useState, type FormEvent, type ReactNode } from "react";

import {
  ChipRow,
  EmptyState,
  FilterChip,
  ListSkeleton,
  Notice,
  RetryNotice,
} from "@/components/ops/ops-ui";
import { useToast } from "@/components/ops/toast";
import { foldForSearch } from "@/lib/admin/shared/fold-for-search";
import { ApiError, errorMessage } from "@/lib/api/client";
import { clinicDateKey, formatDateTime } from "@/lib/ops/format";
import { formatVnd } from "@/lib/orders/order-view";
import {
  hubGhtkCancelShipment,
  hubGhtkCreateShipment,
  hubGhtkEstimateFee,
  hubGhtkGetConfig,
  hubGhtkLabelPdf,
  hubGhtkListShipments,
  hubGhtkListWebhooks,
  hubGhtkSaveConfig,
  hubGhtkTrackShipment,
} from "@/lib/pemahub/client";
import type {
  HubGhtkConfig,
  HubGhtkConfigInput,
  HubGhtkCreateShipmentInput,
  HubGhtkEnvironment,
  HubGhtkEstimateInput,
  HubGhtkEstimateResult,
  HubGhtkPickup,
  HubGhtkShipment,
  HubGhtkShipmentEvent,
  HubGhtkTransport,
  HubGhtkWebhookOutcome,
} from "@/lib/pemahub/types";
import { useLoad } from "@/lib/use-load";
import { Badge, type BadgeTone } from "@/ui/badge";
import { Button } from "@/ui/button";
import { Card } from "@/ui/card";
import { Dialog, Sheet } from "@/ui/dialog";
import { Field, FIELD_CONTROL_CLASS } from "@/ui/field";
import { EmptyRow, O_GHIM_PHAI, TableShell } from "@/ui/table-shell";
import { TabPanel, Tabs } from "@/ui/tabs";

/* ------------------------------------------------------------------ Words */

const ENV_LABEL: Record<HubGhtkEnvironment, string> = {
  production: "Môi trường thật",
  staging: "Môi trường thử",
};
const TRANSPORT_LABEL: Record<HubGhtkTransport, string> = {
  road: "Đường bộ",
  fly: "Đường bay",
};
const TRANSPORT_OPTIONS: [HubGhtkTransport, string][] = [
  ["road", TRANSPORT_LABEL.road],
  ["fly", TRANSPORT_LABEL.fly],
];
const EVENT_SOURCE_LABEL: Record<HubGhtkShipmentEvent["source"], string> = {
  create: "Tạo đơn",
  cancel: "Hủy đơn",
  refresh: "Tra cứu",
  webhook: "GHTK báo về",
};
const OUTCOME: Record<HubGhtkWebhookOutcome, { label: string; tone: BadgeTone }> = {
  accepted: { label: "Đã nhận, chờ xử lý", tone: "info" },
  processed: { label: "Đã cập nhật vận đơn", tone: "success" },
  stale: { label: "Tin cũ, không áp dụng", tone: "neutral" },
  unmatched: { label: "Không khớp vận đơn nào", tone: "warning" },
  ignored: { label: "Bỏ qua, không cần xử lý", tone: "neutral" },
  failed: { label: "Xử lý bị lỗi", tone: "danger" },
};
const LOOK_ONLY = "Chỉ tra cứu, không gửi lại.";

const POLL_MS = 30_000;
const PDF_LIFE_MS = 300_000;
const PAGE_SIZE = 25;
const MAX_GRAMS = 50_000;
const MAX_LINES = 50;
const MAX_NOTE = 120;

/* ------------------------------------------------------------------ Shipment helpers */

const DELIVERED = [5, 6];
const RETURNED = [-1, 11, 13, 20, 21];
const TROUBLE = [7, 8, 9, 10];

const codeIn = (s: HubGhtkShipment, codes: readonly number[]): boolean =>
  s.status_code !== null && codes.includes(s.status_code);
/** GHTK may or may not hold this parcel: nobody may send it a second time. */
const inDoubt = (s: HubGhtkShipment): boolean =>
  s.state === "unknown_outcome" || s.state === "sending" || s.state === "review";
const needsCare = (s: HubGhtkShipment): boolean =>
  s.state !== "confirmed" || s.error !== null || codeIn(s, TROUBLE);
const isMoving = (s: HubGhtkShipment): boolean =>
  s.state === "confirmed" && !codeIn(s, [...DELIVERED, ...RETURNED]);

const FILTERS: { id: string; label: string; test: (s: HubGhtkShipment) => boolean }[] = [
  { id: "all", label: "Tất cả", test: () => true },
  { id: "care", label: "Cần xử lý", test: needsCare },
  { id: "moving", label: "Đang vận chuyển", test: isMoving },
  { id: "delivered", label: "Đã giao", test: (s) => codeIn(s, DELIVERED) },
  { id: "returned", label: "Hoàn / hủy", test: (s) => codeIn(s, RETURNED) },
];

function statusTone(s: HubGhtkShipment): BadgeTone {
  if (s.state === "rejected") return "danger";
  if (s.state !== "confirmed" || codeIn(s, TROUBLE)) return "warning";
  if (codeIn(s, DELIVERED)) return "success";
  return codeIn(s, RETURNED) ? "neutral" : "info";
}

const shipmentName = (s: HubGhtkShipment): string => s.tracking_code ?? s.partner_id;
const feeText = (amount: number | null): string =>
  amount === null ? "Chưa có" : formatVnd(amount);
const gramsText = (grams: number): string => `${grams.toLocaleString("vi-VN")} g`;

function readAt(s: HubGhtkShipment): number {
  return Math.max(Date.parse(s.updated_at) || 0, s.synced_at ? Date.parse(s.synced_at) || 0 : 0);
}

/** An answer about one shipment and the list travel separately: show whichever was read last. */
const fresher = (inList: HubGhtkShipment, answered: HubGhtkShipment): HubGhtkShipment =>
  readAt(inList) > readAt(answered) ? inList : answered;

/* ------------------------------------------------------------------ Form helpers */

/** Trimmed, one space at a time, and accents in the composed form so 120 characters are really 120. */
const oneLine = (text: string): string => text.normalize("NFC").replace(/\s+/g, " ").trim();
const localPhone = (text: string): string => text.replace(/[\s.-]/g, "").replace(/^\+84/, "0");
const PHONE = /^0\d{9,10}$/;
const PHONE_PROBLEM = "Cần 10 hoặc 11 số, bắt đầu bằng số 0.";
const MISSING = "Chưa nhập.";

type Problems = Record<string, string>;

type Address = { province: string; district: string; ward: string; address: string };
const BLANK_ADDRESS: Address = { province: "", district: "", ward: "", address: "" };

type Quick = Address & { grams: string; value: string; transport: HubGhtkTransport };
const BLANK_QUICK: Quick = { ...BLANK_ADDRESS, grams: "", value: "", transport: "road" };

type Product = { name: string; quantity: string; grams: string; price: string };
const BLANK_PRODUCT: Product = { name: "", quantity: "1", grams: "", price: "" };

type Parcel = Address & {
  name: string;
  tel: string;
  hamlet: string;
  products: Product[];
  cod: string;
  value: string;
  payer: "shop" | "recipient";
  transport: HubGhtkTransport;
  pickOption: "cod" | "post";
  pickDate: string;
  pickShift: "" | "1" | "2";
  note: string;
};
const BLANK_PARCEL: Parcel = {
  ...BLANK_ADDRESS,
  name: "",
  tel: "",
  hamlet: "",
  products: [BLANK_PRODUCT],
  cod: "",
  value: "",
  payer: "shop",
  transport: "road",
  pickOption: "cod",
  pickDate: "",
  pickShift: "",
  note: "",
};

function newPartnerId(): string {
  // `crypto.randomUUID` is missing when the CRM is opened over plain http.
  const bytes = crypto.getRandomValues(new Uint8Array(8));
  return `CNB-${[...bytes]
    .map((b) => b.toString(16).padStart(2, "0"))
    .join("")
    .toUpperCase()}`;
}

/** Optional parts are left out when empty: GHTK treats an address without a district as a two-level one. */
function addressInput(a: Address) {
  const district = oneLine(a.district);
  return {
    province: oneLine(a.province),
    ward: oneLine(a.ward),
    ...(district ? { district } : {}),
  };
}

function addressProblems(a: Address): Problems {
  const out: Problems = {};
  if (!oneLine(a.province)) out.province = MISSING;
  if (!oneLine(a.ward)) out.ward = MISSING;
  return out;
}

function quickInput(q: Quick): HubGhtkEstimateInput {
  const address = oneLine(q.address);
  return {
    ...addressInput(q),
    ...(address ? { address } : {}),
    weight_grams: Number(q.grams),
    ...(q.value ? { value_vnd: Number(q.value) } : {}),
    transport: q.transport,
  };
}

function quickProblems(q: Quick): Problems {
  const out = addressProblems(q);
  const grams = Number(q.grams);
  if (grams < 1) out.grams = MISSING;
  else if (grams > MAX_GRAMS) out.grams = "Tối đa 50.000 g (50 kg).";
  return out;
}

const totalGrams = (p: Parcel): number =>
  p.products.reduce((sum, line) => sum + Number(line.grams) * Number(line.quantity), 0);

/** The fee question for the parcel being typed: same address, whole weight, declared value. */
function parcelFeeInput(p: Parcel): HubGhtkEstimateInput {
  return quickInput({ ...p, grams: String(totalGrams(p)) });
}

function parcelInput(partnerId: string, p: Parcel): HubGhtkCreateShipmentInput {
  const hamlet = oneLine(p.hamlet);
  const note = oneLine(p.note);
  const pickup = p.pickOption === "cod";
  return {
    partner_id: partnerId,
    recipient_name: oneLine(p.name),
    recipient_tel: localPhone(p.tel),
    ...addressInput(p),
    address: oneLine(p.address),
    ...(hamlet ? { hamlet } : {}),
    products: p.products.map((line) => ({
      name: oneLine(line.name),
      quantity: Number(line.quantity),
      weight_grams: Number(line.grams),
      ...(line.price ? { price_vnd: Number(line.price) } : {}),
    })),
    cod_vnd: Number(p.cod),
    value_vnd: Number(p.value),
    shop_pays_fee: p.payer === "shop",
    transport: p.transport,
    pick_option: p.pickOption,
    ...(pickup && p.pickDate ? { pick_date: p.pickDate } : {}),
    ...(pickup && p.pickShift ? { pick_shift: p.pickShift === "1" ? 1 : 2 } : {}),
    ...(note ? { note } : {}),
  };
}

/** Errors by field name (`p0.grams` for a product line); empty when the shipment can be sent. */
function parcelProblems(p: Parcel): Problems {
  const out = addressProblems(p);
  if (!oneLine(p.name)) out.name = MISSING;
  if (!PHONE.test(localPhone(p.tel))) out.tel = PHONE_PROBLEM;
  if (!oneLine(p.address)) out.address = MISSING;
  if (!p.cod) out.cod = "Nhập số tiền, hoặc 0 nếu khách đã trả đủ.";
  if (!p.value) out.value = MISSING;
  if (oneLine(p.note).length > MAX_NOTE) out.note = `Tối đa ${MAX_NOTE} ký tự.`;
  if (p.pickOption === "cod" && p.pickDate && p.pickDate < clinicDateKey()) {
    out.pickDate = "Ngày lấy hàng đã qua.";
  }
  p.products.forEach((line, i) => {
    if (!oneLine(line.name)) out[`p${i}.name`] = MISSING;
    if (Number(line.quantity) < 1) out[`p${i}.quantity`] = "Ít nhất 1.";
    if (Number(line.grams) < 1) out[`p${i}.grams`] = MISSING;
  });
  if (totalGrams(p) > MAX_GRAMS) out.total = "Tổng khối lượng vượt 50 kg.";
  return out;
}

const hasProblems = (problems: Problems): boolean => Object.keys(problems).length > 0;

/** The message without its full stop, to be continued by another sentence. */
const errorStart = (e: unknown): string => errorMessage(e).replace(/[.\s]+$/, "");

/** A plain refusal of the request itself. Anything else may have reached GHTK before the answer was lost. */
const surelyNotSent = (e: unknown): boolean =>
  e instanceof ApiError && [400, 401, 403, 404, 422].includes(e.status);

/* ------------------------------------------------------------------ Hooks */

/** One action at a time. The ref answers at once, so a double click cannot slip in before React re-renders. */
function useLock() {
  const held = useRef(false);
  const [busy, setBusy] = useState("");
  const run = useCallback(async (name: string, work: () => Promise<void>): Promise<void> => {
    if (held.current) return;
    held.current = true;
    setBusy(name);
    try {
      await work();
    } finally {
      held.current = false;
      setBusy("");
    }
  }, []);
  return { busy, run };
}

type FeeAnswer = { key: string; result?: HubGhtkEstimateResult; error?: string };

/** The last quote, tied to the exact question: change one field and the old price is gone. */
function useFeeQuote() {
  const [answer, setAnswer] = useState<FeeAnswer | null>(null);
  const { busy, run } = useLock();
  const ask = (input: HubGhtkEstimateInput) =>
    void run("quote", async () => {
      const key = JSON.stringify(input);
      setAnswer(null);
      try {
        setAnswer({ key, result: await hubGhtkEstimateFee(input) });
      } catch (e: unknown) {
        setAnswer({ key, error: errorMessage(e) });
      }
    });
  const answerTo = (input: HubGhtkEstimateInput): FeeAnswer | null =>
    answer?.key === JSON.stringify(input) ? answer : null;
  const clear = useCallback(() => setAnswer(null), []);
  return { busy: busy !== "", ask, answerTo, clear };
}
type FeeQuote = ReturnType<typeof useFeeQuote>;

type Settled = {
  shipment: HubGhtkShipment;
  /** The form was changed after a try whose answer was lost, so the parcel may carry the older content. */
  edited: boolean;
};

/** The new-shipment form. It lives above the tabs, so its content and its code survive a tab change. */
function useParcelForm(onChanged: () => void) {
  const { push } = useToast();
  const { busy, run } = useLock();
  const [partnerId, setPartnerId] = useState(newPartnerId);
  const [parcel, setParcel] = useState<Parcel>(BLANK_PARCEL);
  const [showProblems, setShowProblems] = useState(false);
  const [error, setError] = useState("");
  const [settled, setSettled] = useState<Settled | null>(null);
  /** What was sent in the tries whose answer never came. */
  const [lostTries, setLostTries] = useState<string[]>([]);

  /** The only place that makes a new code: the person said this is another shipment. */
  function startNew(content: Parcel) {
    if (busy) return;
    setPartnerId(newPartnerId());
    setParcel(content);
    setShowProblems(false);
    setError("");
    setSettled(null);
    setLostTries([]);
  }

  function send() {
    if (settled) return;
    void run("send", async () => {
      const input = parcelInput(partnerId, parcel);
      const content = JSON.stringify(input);
      setError("");
      let shipment: HubGhtkShipment | undefined;
      try {
        shipment = await hubGhtkCreateShipment(input);
      } catch (e: unknown) {
        if (surelyNotSent(e)) {
          setError(errorMessage(e));
          push("error", "Chưa tạo được vận đơn.");
          return;
        }
        // The answer was lost, not necessarily the parcel: look for our code before saying anything.
        const list = await hubGhtkListShipments().catch(() => null);
        shipment = list?.items.find((s) => s.partner_id === partnerId);
        if (!shipment) {
          setLostTries((tries) => [...tries, content]);
          setError(
            `${errorStart(e)}. ${list ? "Chưa thấy vận đơn này trong CRM." : "Chưa kiểm tra được danh sách vận đơn."} Mã gửi ${partnerId} được giữ nguyên, bấm gửi lại không tạo trùng.`,
          );
          push("error", "Chưa nhận được kết quả tạo vận đơn.");
          return;
        }
      }
      setSettled({ shipment, edited: lostTries.some((tried) => tried !== content) });
      setShowProblems(false);
      onChanged();
      if (shipment.state === "confirmed") {
        push("success", `Đã tạo vận đơn ${shipmentName(shipment)}.`);
      } else if (shipment.state === "rejected") {
        push("error", "GHTK từ chối vận đơn.");
      } else {
        push("error", `Chưa rõ kết quả tạo vận đơn. ${LOOK_ONLY}`);
      }
    });
  }

  return {
    busy: busy !== "",
    partnerId,
    parcel,
    edit: (patch: Partial<Parcel>) => setParcel((current) => ({ ...current, ...patch })),
    showProblems,
    setShowProblems,
    error,
    settled,
    lost: lostTries.length > 0,
    startNew,
    send,
  };
}
type ParcelForm = ReturnType<typeof useParcelForm>;

/* ------------------------------------------------------------------ Screen */

export function HubShippingView() {
  const config = useLoad(hubGhtkGetConfig);
  const shipments = useLoad(hubGhtkListShipments);
  const [tab, setTab] = useState("orders");
  const [selected, setSelected] = useState<HubGhtkShipment | null>(null);
  const [quick, setQuick] = useState<Quick>(BLANK_QUICK);
  const quickFee = useFeeQuote();
  const parcelFee = useFeeQuote();
  const form = useParcelForm(shipments.reload);
  const { refresh, reload, loading } = shipments;

  // GHTK reports to the CRM on its own; this only reads our list again and never calls GHTK.
  useEffect(() => {
    // A quiet read would replace the one on its way and hide its error.
    if (loading) return;
    const timer = window.setInterval(() => {
      if (document.visibilityState === "visible") refresh();
    }, POLL_MS);
    return () => window.clearInterval(timer);
  }, [refresh, loading]);

  const closeDetail = useCallback(() => setSelected(null), []);
  /** A fresh answer about one shipment. It never reopens a detail the person has closed. */
  const onAnswer = useCallback(
    (next: HubGhtkShipment) => {
      setSelected((current) => (current?.id === next.id ? next : current));
      reload();
    },
    [reload],
  );

  const list = shipments.data?.items.map((s) => (s.id === selected?.id ? fresher(s, selected) : s));
  const current = selected && (list?.find((s) => s.id === selected.id) ?? selected);
  const notReady = config.data?.configured === false;
  const setup = notReady && (
    <div className="mb-4">
      <Notice
        tone="warn"
        action={
          <Button variant="secondary" onClick={() => setTab("config")}>
            Mở cấu hình
          </Button>
        }
      >
        Chưa cấu hình GHTK nên chưa báo phí và tạo đơn được.
      </Notice>
    </div>
  );

  function openShipment(shipment: HubGhtkShipment) {
    setTab("orders");
    setSelected(shipment);
  }

  return (
    <div className="min-w-0">
      <ConnectionLine config={config.data} />
      <Tabs
        label="Vận chuyển GHTK"
        idPrefix="hub-ship"
        value={tab}
        onChange={setTab}
        items={[
          { id: "orders", label: "Vận đơn", count: shipments.data?.total },
          { id: "fee", label: "Báo phí nhanh" },
          { id: "create", label: "Tạo đơn" },
          { id: "webhooks", label: "Nhật ký GHTK" },
          { id: "config", label: "Cấu hình" },
        ]}
      />
      <TabPanel idPrefix="hub-ship" id="orders" value={tab}>
        <OrdersTab
          items={list}
          total={shipments.data?.total ?? 0}
          loading={shipments.loading}
          error={shipments.error}
          onReload={shipments.reload}
          onOpen={setSelected}
          onCreate={() => setTab("create")}
        />
      </TabPanel>
      <TabPanel idPrefix="hub-ship" id="fee" value={tab}>
        {setup}
        <FeeTab
          quick={quick}
          onEdit={(patch) => setQuick((q) => ({ ...q, ...patch }))}
          onClear={() => setQuick(BLANK_QUICK)}
          fee={quickFee}
          blocked={notReady}
          pickup={config.data}
        />
      </TabPanel>
      <TabPanel idPrefix="hub-ship" id="create" value={tab}>
        {setup}
        <CreateTab
          form={form}
          fee={parcelFee}
          config={config.data}
          blocked={notReady}
          shipments={list ?? []}
          onOpen={openShipment}
        />
      </TabPanel>
      <TabPanel idPrefix="hub-ship" id="webhooks" value={tab}>
        <WebhooksTab />
      </TabPanel>
      <TabPanel idPrefix="hub-ship" id="config" value={tab}>
        {config.error && (
          <div className="mb-4">
            <RetryNotice message={config.error} onRetry={config.reload} />
          </div>
        )}
        {!config.data && config.loading && <ListSkeleton rows={3} />}
        {config.data && (
          <ConfigTab
            config={config.data}
            onSaved={(next) => {
              config.setData(next);
              // Another sender address or account means another price.
              quickFee.clear();
              parcelFee.clear();
            }}
          />
        )}
      </TabPanel>
      {current && (
        <ShipmentDetail
          key={current.id}
          shipment={current}
          onClose={closeDetail}
          onAnswer={onAnswer}
          onReload={shipments.reload}
        />
      )}
    </div>
  );
}

function ConnectionLine({ config }: { config: HubGhtkConfig | undefined }) {
  if (!config) return null;
  return (
    <div className="mb-4 flex flex-wrap items-center gap-2">
      <Badge tone={config.environment === "production" ? "brand" : "info"}>
        {ENV_LABEL[config.environment]}
      </Badge>
      <Badge tone={config.configured && config.verified_at ? "success" : "warning"}>
        {!config.configured
          ? "Chưa cấu hình GHTK"
          : config.verified_at
            ? "GHTK đã nhận token"
            : "GHTK chưa xác nhận token"}
      </Badge>
    </div>
  );
}

/* ------------------------------------------------------------------ Tab: shipments */

function OrdersTab({
  items,
  total,
  loading,
  error,
  onReload,
  onOpen,
  onCreate,
}: {
  items: HubGhtkShipment[] | undefined;
  total: number;
  loading: boolean;
  error: string;
  onReload: () => void;
  onOpen: (shipment: HubGhtkShipment) => void;
  onCreate: () => void;
}) {
  const [filter, setFilter] = useState("all");
  const [query, setQuery] = useState("");
  const [page, setPage] = useState(0);
  const [lookupError, setLookupError] = useState("");
  const { busy, run } = useLock();

  const retry = error && (
    <div className="mb-4">
      <RetryNotice message={error} onRetry={onReload} />
    </div>
  );
  if (!items) return <>{error ? retry : <ListSkeleton rows={3} />}</>;
  if (items.length === 0 && total === 0) {
    return (
      <>
        {retry}
        <EmptyState
          title="Chưa có vận đơn nào"
          hint="Vận đơn tạo từ CRM sẽ hiện ở đây."
          action={<Button onClick={onCreate}>Tạo đơn</Button>}
        />
      </>
    );
  }

  const test = FILTERS.find((f) => f.id === filter)?.test ?? (() => true);
  const wanted = foldForSearch(query);
  const typedPhone = localPhone(query.trim());
  const rows = items
    .filter(test)
    .filter(
      (s) =>
        foldForSearch(
          [s.tracking_code ?? "", s.partner_id, s.recipient_name, s.recipient_tel].join(" "),
        ).includes(wanted) ||
        (typedPhone !== "" && localPhone(s.recipient_tel).includes(typedPhone)),
    );
  const pages = Math.max(1, Math.ceil(rows.length / PAGE_SIZE));
  const at = Math.min(page, pages - 1);
  const shown = rows.slice(at * PAGE_SIZE, (at + 1) * PAGE_SIZE);
  const doubtful = items.filter((s) => s.state === "unknown_outcome").length;

  function lookUp() {
    const code = query.trim();
    if (!code) return;
    void run("lookup", async () => {
      setLookupError("");
      try {
        onOpen(await hubGhtkTrackShipment(code));
      } catch (e: unknown) {
        setLookupError(errorMessage(e));
      }
    });
  }

  return (
    <>
      {retry}
      {doubtful > 0 && (
        <div className="mb-4">
          <Notice
            tone="warn"
            action={
              <Button
                variant="secondary"
                onClick={() => {
                  setFilter("care");
                  setQuery("");
                  setPage(0);
                }}
              >
                Xem các đơn này
              </Button>
            }
          >
            <strong>{doubtful} đơn chưa rõ GHTK đã nhận hay chưa.</strong> {LOOK_ONLY}
          </Notice>
        </div>
      )}
      <div className="mb-3 flex flex-wrap items-center gap-2">
        <input
          type="search"
          aria-label="Tra đơn"
          placeholder="Mã vận đơn, tên hoặc số điện thoại…"
          value={query}
          onChange={(e) => {
            setQuery(e.target.value);
            setPage(0);
            setLookupError("");
          }}
          className={`${FIELD_CONTROL_CLASS} sm:max-w-80`}
        />
        <Button variant="secondary" disabled={loading} onClick={onReload}>
          {loading ? "Đang tải…" : "Tải lại"}
        </Button>
      </div>
      <div className="mb-4">
        <ChipRow label="Lọc vận đơn">
          {FILTERS.map((f) => (
            <FilterChip
              key={f.id}
              selected={filter === f.id}
              count={items.filter(f.test).length}
              onClick={() => {
                setFilter(f.id);
                setPage(0);
              }}
            >
              {f.label}
            </FilterChip>
          ))}
        </ChipRow>
      </div>
      {wanted !== "" && rows.length === 0 && (
        <div className="mb-4">
          <Notice
            tone={lookupError ? "error" : "info"}
            action={
              <Button variant="secondary" disabled={busy !== ""} onClick={lookUp}>
                {busy ? "Đang tra…" : "Tra theo mã vận đơn"}
              </Button>
            }
          >
            {lookupError ||
              "Không thấy trong danh sách. Nếu có mã vận đơn GHTK, bấm để tra trực tiếp."}
          </Notice>
        </div>
      )}
      <TableShell
        headers={["Vận đơn", "Người nhận", "Trạng thái", "COD", "Phí ship", "Cập nhật", "Thao tác"]}
        minWidth={940}
        ghimCotCuoi
      >
        {shown.length === 0 && <EmptyRow colSpan={7} text="Không có vận đơn khớp." />}
        {shown.map((s) => (
          <tr key={s.id} className="border-b border-line last:border-0">
            <td className="px-4 py-3">
              <div className="font-semibold text-ink">
                {s.tracking_code ?? "Chưa có mã vận đơn"}
              </div>
              <div className="text-label text-ink-soft">{s.partner_id}</div>
            </td>
            <td className="px-4 py-3">
              {s.recipient_name}
              <div className="text-label text-ink-soft">{s.recipient_tel}</div>
            </td>
            <td className="px-4 py-3">
              <Badge tone={statusTone(s)}>{s.status_text}</Badge>
              {inDoubt(s) && (
                <div className="mt-1 text-label font-semibold text-warning">{LOOK_ONLY}</div>
              )}
              {s.error && <div className="mt-1 max-w-56 text-label text-danger">{s.error}</div>}
            </td>
            <td className="px-4 py-3 font-semibold whitespace-nowrap text-ink">
              {formatVnd(s.cod_vnd)}
            </td>
            <td className="px-4 py-3 whitespace-nowrap">{feeText(s.fee_vnd)}</td>
            <td className="px-4 py-3 whitespace-nowrap text-ink-soft">
              {formatDateTime(s.updated_at)}
            </td>
            <td className={`px-4 py-3 ${O_GHIM_PHAI}`}>
              <Button
                variant="secondary"
                aria-label={`Chi tiết vận đơn ${shipmentName(s)}`}
                onClick={() => onOpen(s)}
              >
                Chi tiết
              </Button>
            </td>
          </tr>
        ))}
      </TableShell>
      <Pages page={at} pages={pages} onPage={setPage} />
      {total > items.length && (
        <p className="mt-3 text-label text-ink-soft">
          Đang hiện {items.length} đơn mới nhất trong tổng số {total}. Đơn cũ hơn: tra theo mã vận
          đơn.
        </p>
      )}
    </>
  );
}

function Pages({
  page,
  pages,
  onPage,
}: {
  page: number;
  pages: number;
  onPage: (page: number) => void;
}) {
  if (pages <= 1) return null;
  return (
    <div className="mt-3 flex flex-wrap items-center justify-between gap-2">
      <span className="text-label text-ink-soft">
        Trang {page + 1}/{pages}
      </span>
      <div className="flex gap-2">
        <Button variant="secondary" disabled={page === 0} onClick={() => onPage(page - 1)}>
          Trước
        </Button>
        <Button variant="secondary" disabled={page + 1 >= pages} onClick={() => onPage(page + 1)}>
          Sau
        </Button>
      </div>
    </div>
  );
}

/** What a shipment that did not simply succeed means for the person at the desk. */
function StateNotice({ shipment }: { shipment: HubGhtkShipment }) {
  if (shipment.state === "confirmed") return null;
  if (shipment.state === "rejected") {
    return <Notice tone="error">GHTK từ chối, không có vận đơn nào được tạo.</Notice>;
  }
  return (
    <div
      role="alert"
      className="rounded-tile border-2 border-warning-line bg-warning-soft px-4 py-3 text-warning"
    >
      <p className="text-section font-bold">{LOOK_ONLY}</p>
      <p className="mt-1 text-body">
        {shipment.state === "sending"
          ? "Yêu cầu đang được gửi sang GHTK, chưa có kết quả."
          : "Chưa chắc GHTK đã nhận yêu cầu hay chưa."}{" "}
        Kiểm tra trên trang GHTK theo mã gửi <strong>{shipment.partner_id}</strong>. Gửi lại có thể
        thành hai đơn.
      </p>
    </div>
  );
}

function ShipmentDetail({
  shipment,
  onClose,
  onAnswer,
  onReload,
}: {
  shipment: HubGhtkShipment;
  onClose: () => void;
  onAnswer: (next: HubGhtkShipment) => void;
  onReload: () => void;
}) {
  const { push } = useToast();
  const { busy, run } = useLock();
  const [cancelling, setCancelling] = useState(false);
  const [message, setMessage] = useState<{ tone: "warn" | "error"; text: string } | null>(null);
  const code = shipment.tracking_code;
  const working = busy !== "";
  const closeCancel = useCallback(() => setCancelling(false), []);

  function fail(e: unknown, hint = "") {
    const text = hint ? `${errorStart(e)}. ${hint}` : errorMessage(e);
    setMessage({ tone: "error", text });
    // The detail may have been closed meanwhile.
    push("error", text);
  }

  function track() {
    if (!code) return;
    void run("track", async () => {
      setMessage(null);
      try {
        const next = await hubGhtkTrackShipment(code);
        onAnswer(next);
        push("success", `Đã tra cứu: ${next.status_text}.`);
      } catch (e: unknown) {
        fail(e);
      }
    });
  }

  function cancel() {
    if (!code || !shipment.cancellable) return;
    void run("cancel", async () => {
      setMessage(null);
      try {
        const next = await hubGhtkCancelShipment(code);
        onAnswer(next);
        if (next.status_code === -1) {
          push("success", `Đã hủy vận đơn ${code}.`);
        } else {
          setMessage({
            tone: "warn",
            text: `GHTK chưa xác nhận hủy, trạng thái hiện tại: ${next.status_text}. Tra lộ trình để xem lại.`,
          });
          push("error", "GHTK chưa xác nhận hủy vận đơn.");
        }
      } catch (e: unknown) {
        fail(e, "Tra lộ trình để biết đơn đã hủy hay chưa.");
        onReload();
      } finally {
        setCancelling(false);
      }
    });
  }

  function label(mode: "open" | "download") {
    if (!code || working) return;
    // Opened right on the press: a tab opened after the answer would be blocked as a popup.
    const page = mode === "open" ? window.open("", "_blank") : null;
    if (page) page.opener = null;
    void run(mode, async () => {
      setMessage(null);
      try {
        const url = URL.createObjectURL(await hubGhtkLabelPdf(code));
        // Long enough to print from the new tab, then the PDF leaves the browser's memory.
        window.setTimeout(() => URL.revokeObjectURL(url), PDF_LIFE_MS);
        if (page) {
          if (!page.closed) page.location.href = url;
          return;
        }
        const link = document.createElement("a");
        link.href = url;
        link.download = `nhan-${code}.pdf`;
        document.body.append(link);
        link.click();
        link.remove();
        if (mode === "open") push("info", "Trình duyệt chặn thẻ mới nên nhãn đã được tải về.");
      } catch (e: unknown) {
        page?.close();
        fail(e);
      }
    });
  }

  if (cancelling) {
    return (
      <Dialog
        title="Hủy vận đơn?"
        subtitle={shipmentName(shipment)}
        onClose={closeCancel}
        footer={
          <>
            <Button variant="secondary" disabled={working} onClick={closeCancel}>
              Quay lại
            </Button>
            <Button
              variant="danger-solid"
              disabled={working || !code || !shipment.cancellable}
              onClick={cancel}
            >
              {busy === "cancel" ? "Đang hủy…" : "Hủy vận đơn"}
            </Button>
          </>
        }
      >
        <p className="text-body text-ink">
          Đơn gửi {shipment.recipient_name}, COD {formatVnd(shipment.cod_vnd)}. GHTK sẽ không giao
          đơn này nữa và không hoàn tác được.
        </p>
      </Dialog>
    );
  }

  return (
    <Sheet
      title={shipmentName(shipment)}
      subtitle={`Mã gửi ${shipment.partner_id}`}
      onClose={onClose}
      wide
      footer={
        <>
          <Button
            variant="danger"
            disabled={working || !code || !shipment.cancellable}
            onClick={() => setCancelling(true)}
          >
            Hủy vận đơn
          </Button>
          <Button variant="secondary" disabled={working || !code} onClick={() => label("download")}>
            {busy === "download" ? "Đang tải…" : "Tải nhãn"}
          </Button>
          <Button variant="secondary" disabled={working || !code} onClick={() => label("open")}>
            {busy === "open" ? "Đang mở…" : "Mở nhãn"}
          </Button>
          <Button disabled={working || !code} onClick={track}>
            {busy === "track" ? "Đang tra…" : "Tra lộ trình"}
          </Button>
        </>
      }
    >
      <div className="space-y-4">
        <StateNotice shipment={shipment} />
        {message && <Notice tone={message.tone}>{message.text}</Notice>}
        {shipment.error && <Notice tone="error">{shipment.error}</Notice>}
        {!code && (
          <Notice>Chưa có mã vận đơn GHTK nên chưa tra lộ trình, hủy hoặc in nhãn được.</Notice>
        )}
        {code && !shipment.cancellable && (
          <p className="text-label text-ink-soft">Đơn ở trạng thái này không hủy được.</p>
        )}
        <dl className="grid grid-cols-2 gap-3 sm:grid-cols-3">
          <Fact label="Trạng thái">
            <Badge tone={statusTone(shipment)}>{shipment.status_text}</Badge>
          </Fact>
          <Fact label="COD">{formatVnd(shipment.cod_vnd)}</Fact>
          <Fact label="Phí ship">{feeText(shipment.fee_vnd)}</Fact>
          <Fact label="Người nhận">{shipment.recipient_name}</Fact>
          <Fact label="Điện thoại">{shipment.recipient_tel}</Fact>
          <Fact label="Khối lượng">{gramsText(shipment.weight_grams)}</Fact>
          <Fact label="Giá trị khai báo">{formatVnd(shipment.value_vnd)}</Fact>
          <Fact label="Phí bảo hiểm">{feeText(shipment.insurance_fee_vnd)}</Fact>
          <Fact label="Vận chuyển">{TRANSPORT_LABEL[shipment.transport]}</Fact>
          <Fact label="Dự kiến lấy">{formatDateTime(shipment.estimated_pick_at)}</Fact>
          <Fact label="Dự kiến giao">{formatDateTime(shipment.estimated_deliver_at)}</Fact>
          <Fact label="Tra GHTK lần cuối">{formatDateTime(shipment.synced_at)}</Fact>
        </dl>
        <dl className="space-y-3">
          <Fact label="Địa chỉ giao">{shipment.recipient_address}</Fact>
          {shipment.note && <Fact label="Ghi chú">{shipment.note}</Fact>}
        </dl>
        <section>
          <h3 className="mb-2 text-body font-bold text-heading">Lịch sử</h3>
          {shipment.history.length === 0 ? (
            <p className="text-body text-ink-soft">Chưa có lịch sử.</p>
          ) : (
            <ol className="space-y-2 border-l border-line pl-4 text-small">
              {shipment.history.map((event, i) => (
                <li key={i}>
                  <div className="font-medium text-ink">{event.status_text}</div>
                  <div className="text-ink-soft">
                    {formatDateTime(event.at)} · {EVENT_SOURCE_LABEL[event.source]}
                  </div>
                  {event.reason && <div className="text-ink-soft">{event.reason}</div>}
                </li>
              ))}
            </ol>
          )}
        </section>
      </div>
    </Sheet>
  );
}

function Fact({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="min-w-0">
      <dt className="text-label text-ink-soft">{label}</dt>
      <dd className="text-body break-words text-ink">{children}</dd>
    </div>
  );
}

/* ------------------------------------------------------------------ Tab: quick fee */

function FeeTab({
  quick,
  onEdit,
  onClear,
  fee,
  blocked,
  pickup,
}: {
  quick: Quick;
  onEdit: (patch: Partial<Quick>) => void;
  onClear: () => void;
  fee: FeeQuote;
  blocked: boolean;
  pickup: HubGhtkConfig | undefined;
}) {
  const [showProblems, setShowProblems] = useState(false);
  const found = quickProblems(quick);
  const problems = showProblems ? found : {};
  const input = quickInput(quick);

  function submit(e: FormEvent) {
    e.preventDefault();
    if (blocked) return;
    const bad = hasProblems(found);
    setShowProblems(bad);
    if (!bad) fee.ask(input);
  }

  return (
    <div className="grid grid-cols-1 items-start gap-4 xl:grid-cols-2">
      <Card title="Báo phí ship" subtitle="Chỉ hỏi giá GHTK, không tạo đơn.">
        <form onSubmit={submit} noValidate autoComplete="off">
          <AddressFields value={quick} problems={problems} onEdit={onEdit} />
          <TextField
            label="Địa chỉ chi tiết"
            value={quick.address}
            onChange={(address) => onEdit({ address })}
            maxLength={350}
            hint="Không bắt buộc."
          />
          <div className="grid gap-x-4 sm:grid-cols-2">
            <TextField
              label="Tổng khối lượng (gram)"
              value={quick.grams}
              error={problems.grams}
              onChange={(grams) => onEdit({ grams })}
              digits
              required
              hint={quick.grams ? gramsText(Number(quick.grams)) : "1 kg = 1000 gram."}
            />
            <TextField
              label="Giá trị hàng (₫)"
              value={quick.value}
              onChange={(value) => onEdit({ value })}
              digits
              hint={quick.value ? formatVnd(Number(quick.value)) : "Để GHTK tính phí bảo hiểm."}
            />
          </div>
          <Choice
            label="Vận chuyển"
            value={quick.transport}
            options={TRANSPORT_OPTIONS}
            onChange={(transport) => onEdit({ transport })}
          />
          <div className="flex flex-wrap gap-2">
            <Button type="submit" disabled={blocked || fee.busy}>
              {fee.busy ? "Đang hỏi giá…" : "Xem phí"}
            </Button>
            <Button
              variant="secondary"
              onClick={() => {
                setShowProblems(false);
                onClear();
              }}
            >
              Xóa trắng
            </Button>
          </div>
        </form>
      </Card>
      <Card title="Kết quả">
        <FeeResult
          answer={fee.answerTo(input)}
          busy={fee.busy}
          onRetry={() => fee.ask(input)}
          empty="Nhập nơi nhận và khối lượng rồi bấm Xem phí."
        />
        <PickupLine pickup={pickup} />
      </Card>
    </div>
  );
}

/** GHTK's numbers as they are. Insurance and extras are shown apart and never summed into the fee. */
function FeeResult({
  answer,
  busy,
  onRetry,
  empty,
}: {
  answer: FeeAnswer | null;
  busy: boolean;
  onRetry: () => void;
  empty: string;
}) {
  if (busy) return <p className="text-body text-ink-soft">Đang hỏi giá GHTK…</p>;
  if (answer?.error !== undefined) return <RetryNotice message={answer.error} onRetry={onRetry} />;
  const result = answer?.result;
  if (!result) return <p className="text-body text-ink-soft">{empty}</p>;
  if (!result.deliverable) {
    return <Notice tone="error">GHTK không giao tới địa chỉ này.</Notice>;
  }
  const apart = result.insurance_fee_vnd > 0 || result.extras.length > 0;
  return (
    <div role="status">
      <p className="text-label text-ink-soft">Phí ship · {TRANSPORT_LABEL[result.transport]}</p>
      <p className="text-metric font-bold text-heading">{formatVnd(result.fee_vnd)}</p>
      {apart && (
        <div className="mt-3 border-t border-line pt-3">
          <p className="mb-1.5 text-label text-ink-soft">
            GHTK ghi riêng để tham khảo, không cộng vào phí trên:
          </p>
          <dl className="space-y-1.5 text-body">
            {result.insurance_fee_vnd > 0 && (
              <SumRow label="Phí bảo hiểm">{formatVnd(result.insurance_fee_vnd)}</SumRow>
            )}
            {result.extras.map((extra, i) => (
              <SumRow key={i} label={extra.name}>
                {formatVnd(extra.amount_vnd)}
              </SumRow>
            ))}
          </dl>
        </div>
      )}
    </div>
  );
}

function PickupLine({ pickup }: { pickup: HubGhtkPickup | undefined }) {
  const text = [
    pickup?.pick_address,
    pickup?.pick_ward,
    pickup?.pick_district,
    pickup?.pick_province,
  ]
    .filter(Boolean)
    .join(", ");
  if (!text) return null;
  return <p className="mt-3 text-label text-ink-soft">Gửi từ: {text}</p>;
}

/* ------------------------------------------------------------------ Tab: new shipment */

function CreateTab({
  form,
  fee,
  config,
  blocked,
  shipments,
  onOpen,
}: {
  form: ParcelForm;
  fee: FeeQuote;
  config: HubGhtkConfig | undefined;
  blocked: boolean;
  shipments: HubGhtkShipment[];
  onOpen: (shipment: HubGhtkShipment) => void;
}) {
  const [asking, setAsking] = useState<"send" | "reset" | null>(null);
  const close = useCallback(() => setAsking(null), []);
  const { parcel, edit, busy } = form;

  if (form.settled) return <SettledCard form={form} settled={form.settled} onOpen={onOpen} />;

  const found = parcelProblems(parcel);
  const problems = form.showProblems ? found : {};
  const grams = totalGrams(parcel);
  const feeInput = parcelFeeInput(parcel);
  const feeReady = !hasProblems(quickProblems({ ...parcel, grams: String(grams) }));
  const tel = localPhone(parcel.tel);
  const doubtful = shipments.find(
    (s) => PHONE.test(tel) && inDoubt(s) && localPhone(s.recipient_tel) === tel,
  );
  const collect = Number(parcel.cod);
  const payText =
    parcel.payer === "shop"
      ? "Phòng khám trả phí ship"
      : "Người nhận trả phí ship, GHTK thu thêm ngoài COD";

  function review(e: FormEvent) {
    e.preventDefault();
    if (blocked || busy) return;
    const bad = hasProblems(found);
    form.setShowProblems(bad);
    if (!bad) setAsking("send");
  }

  function reset() {
    if (form.lost || JSON.stringify(parcel) !== JSON.stringify(BLANK_PARCEL)) setAsking("reset");
    else form.startNew(BLANK_PARCEL);
  }

  const setProduct = (index: number, patch: Partial<Product>) =>
    edit({
      products: parcel.products.map((line, i) => (i === index ? { ...line, ...patch } : line)),
    });

  const doubtNotice = doubtful && (
    <Notice
      tone="warn"
      action={
        <Button variant="secondary" onClick={() => onOpen(doubtful)}>
          Xem đơn đó
        </Button>
      }
    >
      Số điện thoại này đang có đơn {shipmentName(doubtful)} chưa rõ kết quả. Kiểm tra đơn đó trước,
      tránh gửi trùng.
    </Notice>
  );

  return (
    <form
      onSubmit={review}
      noValidate
      autoComplete="off"
      className="grid grid-cols-1 items-start gap-4 xl:grid-cols-[minmax(0,1.8fr)_minmax(320px,1fr)]"
    >
      <fieldset disabled={busy} className="min-w-0 space-y-4">
        <Card
          title="Người nhận"
          subtitle={`Mã gửi ${form.partnerId}`}
          aside={
            <Button variant="quiet" onClick={reset}>
              Nhập đơn khác
            </Button>
          }
        >
          <div className="grid gap-x-4 sm:grid-cols-2">
            <TextField
              label="Họ tên"
              value={parcel.name}
              error={problems.name}
              onChange={(name) => edit({ name })}
              maxLength={180}
              required
            />
            <TextField
              label="Số điện thoại"
              type="tel"
              value={parcel.tel}
              error={problems.tel}
              onChange={(next) => edit({ tel: next })}
              maxLength={20}
              required
            />
          </div>
          {doubtNotice && <div className="mb-3.5">{doubtNotice}</div>}
          <AddressFields value={parcel} problems={problems} onEdit={edit} />
          <TextField
            label="Địa chỉ chi tiết"
            value={parcel.address}
            error={problems.address}
            onChange={(address) => edit({ address })}
            maxLength={350}
            hint="Số nhà, tên đường."
            required
          />
          <TextField
            label="Thôn / ấp / tổ"
            value={parcel.hamlet}
            onChange={(hamlet) => edit({ hamlet })}
            maxLength={180}
            hint="Bỏ trống nếu không có."
          />
        </Card>

        <Card
          title="Hàng hóa"
          aside={
            <Button
              variant="secondary"
              disabled={parcel.products.length >= MAX_LINES}
              onClick={() => edit({ products: [...parcel.products, BLANK_PRODUCT] })}
            >
              Thêm món
            </Button>
          }
        >
          <div className="space-y-3">
            {parcel.products.map((line, i) => (
              <div key={i} className="rounded-tile border border-line p-3">
                <div className="mb-2 flex items-center justify-between gap-2">
                  <span className="text-label font-semibold text-ink-soft">Món {i + 1}</span>
                  {parcel.products.length > 1 && (
                    <Button
                      variant="quiet"
                      aria-label={`Bỏ món ${i + 1}`}
                      onClick={() => edit({ products: parcel.products.filter((_, j) => j !== i) })}
                    >
                      Bỏ
                    </Button>
                  )}
                </div>
                <TextField
                  label="Tên hàng"
                  value={line.name}
                  error={problems[`p${i}.name`]}
                  onChange={(name) => setProduct(i, { name })}
                  maxLength={150}
                  required
                />
                <div className="grid gap-x-3 sm:grid-cols-3">
                  <TextField
                    label="Số lượng"
                    value={line.quantity}
                    error={problems[`p${i}.quantity`]}
                    onChange={(quantity) => setProduct(i, { quantity })}
                    digits
                    required
                  />
                  <TextField
                    label="Gram của 1 món"
                    value={line.grams}
                    error={problems[`p${i}.grams`]}
                    onChange={(next) => setProduct(i, { grams: next })}
                    digits
                    required
                    hint="Cân một món, không nhân số lượng."
                  />
                  <TextField
                    label="Giá 1 món (₫)"
                    value={line.price}
                    onChange={(price) => setProduct(i, { price })}
                    digits
                    hint={line.price ? formatVnd(Number(line.price)) : "Không bắt buộc."}
                  />
                </div>
              </div>
            ))}
          </div>
          {problems.total && (
            <p role="alert" className="mt-2 text-label text-danger">
              {problems.total}
            </p>
          )}
        </Card>

        <Card title="Thu tiền và giao nhận">
          <div className="grid gap-x-4 sm:grid-cols-2">
            <TextField
              label="COD thu của khách (₫)"
              value={parcel.cod}
              error={problems.cod}
              onChange={(cod) => edit({ cod })}
              digits
              required
              hint={parcel.cod ? formatVnd(collect) : "Nhập 0 nếu khách đã trả đủ."}
            />
            <TextField
              label="Giá trị khai báo (₫)"
              value={parcel.value}
              error={problems.value}
              onChange={(value) => edit({ value })}
              digits
              required
              hint={
                parcel.value
                  ? formatVnd(Number(parcel.value))
                  : "Giá trị hàng, để tính bảo hiểm và bồi thường."
              }
            />
            <Choice
              label="Ai trả phí ship"
              value={parcel.payer}
              options={[
                ["shop", "Phòng khám trả"],
                ["recipient", "Người nhận trả"],
              ]}
              hint={
                parcel.payer === "shop"
                  ? "Khách chỉ trả tiền COD."
                  : "GHTK thu phí ship của khách, ngoài tiền COD."
              }
              onChange={(payer) => edit({ payer })}
            />
            <Choice
              label="Vận chuyển"
              value={parcel.transport}
              options={TRANSPORT_OPTIONS}
              onChange={(transport) => edit({ transport })}
            />
            <Choice
              label="Cách gửi hàng"
              value={parcel.pickOption}
              options={[
                ["cod", "GHTK đến lấy"],
                ["post", "Mang ra bưu cục"],
              ]}
              onChange={(pickOption) => edit({ pickOption })}
            />
            {parcel.pickOption === "cod" && (
              <>
                <Field label="Ngày lấy hàng" error={problems.pickDate} hint="Bỏ trống để GHTK xếp.">
                  {(control) => (
                    <input
                      {...control}
                      type="date"
                      min={clinicDateKey()}
                      value={parcel.pickDate}
                      onChange={(e) => edit({ pickDate: e.target.value })}
                      className={FIELD_CONTROL_CLASS}
                    />
                  )}
                </Field>
                <Choice
                  label="Buổi lấy hàng"
                  value={parcel.pickShift}
                  options={[
                    ["", "GHTK tự xếp"],
                    ["1", "Buổi sáng"],
                    ["2", "Buổi chiều"],
                  ]}
                  onChange={(pickShift) => edit({ pickShift })}
                />
              </>
            )}
          </div>
          <TextField
            label="Ghi chú cho người giao"
            value={parcel.note}
            error={problems.note}
            onChange={(note) => edit({ note })}
            maxLength={MAX_NOTE}
            hint={`${parcel.note.length}/${MAX_NOTE} ký tự. Người ngoài đọc được, không ghi bệnh hay chẩn đoán.`}
          />
        </Card>
      </fieldset>

      <Card title="Kiểm tra và gửi" className="xl:sticky xl:top-4">
        <dl className="space-y-1.5 text-body">
          <SumRow label="Khối lượng">{gramsText(grams)}</SumRow>
          <SumRow label="COD thu của khách">
            <strong>{formatVnd(collect)}</strong>
          </SumRow>
          <SumRow label="Phí ship">
            {parcel.payer === "shop" ? "Phòng khám trả" : "Người nhận trả"}
          </SumRow>
        </dl>
        <PickupLine pickup={config} />

        <div className="mt-4 border-t border-line pt-4">
          <FeeResult
            answer={fee.answerTo(feeInput)}
            busy={fee.busy}
            onRetry={() => fee.ask(feeInput)}
            empty="Có thể xem phí trước khi gửi, sau khi nhập nơi nhận và khối lượng."
          />
          <Button
            variant="secondary"
            className="mt-3 w-full"
            disabled={blocked || busy || fee.busy || !feeReady}
            onClick={() => fee.ask(feeInput)}
          >
            Xem phí đơn này
          </Button>
        </div>

        <div className="mt-4 space-y-3 border-t border-line pt-4">
          {form.error && <Notice tone="error">{form.error}</Notice>}
          {form.showProblems && hasProblems(found) && (
            <Notice tone="error">Kiểm tra lại các ô còn thiếu hoặc sai.</Notice>
          )}
          <Button type="submit" className="w-full" disabled={blocked || busy}>
            {busy ? "Đang gửi…" : form.lost ? "Gửi lại đơn này" : "Tạo vận đơn"}
          </Button>
        </div>
      </Card>

      {asking === "send" && (
        <Dialog
          title={form.lost ? "Gửi lại đơn này?" : "Tạo vận đơn?"}
          subtitle={`Mã gửi ${form.partnerId}${config ? ` · ${ENV_LABEL[config.environment]}` : ""}`}
          onClose={close}
          footer={
            <>
              <Button variant="secondary" onClick={close}>
                Quay lại
              </Button>
              <Button
                disabled={busy}
                onClick={() => {
                  close();
                  form.send();
                }}
              >
                Gửi sang GHTK
              </Button>
            </>
          }
        >
          <div className="space-y-3">
            {doubtful && (
              <Notice tone="warn">
                Số điện thoại này đang có đơn {shipmentName(doubtful)} chưa rõ kết quả. Chỉ gửi nếu
                đây là đơn khác.
              </Notice>
            )}
            <dl className="space-y-3">
              <Fact label="Người nhận">
                {oneLine(parcel.name)} · {tel}
              </Fact>
              <Fact label="Địa chỉ giao">
                {[parcel.address, parcel.hamlet, parcel.ward, parcel.district, parcel.province]
                  .map(oneLine)
                  .filter(Boolean)
                  .join(", ")}
              </Fact>
              <Fact label="COD thu của khách">
                <strong>{formatVnd(collect)}</strong>
              </Fact>
              <Fact label="Phí ship">
                <strong>{payText}</strong>
              </Fact>
              <Fact label="Khối lượng · Vận chuyển">
                {gramsText(grams)} · {TRANSPORT_LABEL[parcel.transport]}
              </Fact>
            </dl>
          </div>
        </Dialog>
      )}
      {asking === "reset" && (
        <Dialog
          title="Nhập đơn khác?"
          onClose={close}
          footer={
            <>
              <Button variant="secondary" onClick={close}>
                Quay lại
              </Button>
              <Button
                variant="danger-solid"
                onClick={() => {
                  close();
                  form.startNew(BLANK_PARCEL);
                }}
              >
                Bỏ và nhập đơn khác
              </Button>
            </>
          }
        >
          <div className="space-y-3 text-body text-ink">
            {form.lost && (
              <Notice tone="warn">
                Đơn {form.partnerId} có thể đã sang GHTK. Đừng nhập lại chính đơn này với mã mới, sẽ
                thành hai đơn.
              </Notice>
            )}
            <p>Nội dung đang nhập sẽ bị xóa và đơn mới có mã gửi khác.</p>
          </div>
        </Dialog>
      )}
    </form>
  );
}

/** The answer to a sent form. The form itself is gone, so nothing here can send that parcel again. */
function SettledCard({
  form,
  settled,
  onOpen,
}: {
  form: ParcelForm;
  settled: Settled;
  onOpen: (shipment: HubGhtkShipment) => void;
}) {
  const { shipment, edited } = settled;
  const confirmed = shipment.state === "confirmed";
  const rejected = shipment.state === "rejected";
  return (
    <Card
      title={
        confirmed
          ? "Đã tạo vận đơn"
          : rejected
            ? "GHTK từ chối vận đơn"
            : "Chưa rõ kết quả tạo vận đơn"
      }
      subtitle={`Mã gửi ${shipment.partner_id}`}
    >
      <div className="space-y-4">
        <StateNotice shipment={shipment} />
        {shipment.error && <Notice tone="error">{shipment.error}</Notice>}
        {edited && !rejected && (
          <Notice tone="warn">
            Bạn đã sửa nội dung sau lần gửi bị mất kết nối. Đơn có thể mang nội dung cũ, hãy đối
            chiếu thông tin bên dưới.
          </Notice>
        )}
        <dl className="grid grid-cols-2 gap-3 sm:grid-cols-3">
          <Fact label="Mã vận đơn">
            <strong>{shipment.tracking_code ?? "Chưa có"}</strong>
          </Fact>
          <Fact label="Trạng thái">
            <Badge tone={statusTone(shipment)}>{shipment.status_text}</Badge>
          </Fact>
          <Fact label="COD">{formatVnd(shipment.cod_vnd)}</Fact>
          <Fact label="Phí ship">{feeText(shipment.fee_vnd)}</Fact>
          <Fact label="Người nhận">
            {shipment.recipient_name} · {shipment.recipient_tel}
          </Fact>
          <Fact label="Địa chỉ giao">{shipment.recipient_address}</Fact>
        </dl>
        <div className="flex flex-wrap gap-2">
          {rejected ? (
            <Button onClick={() => form.startNew(form.parcel)}>Sửa nội dung thành đơn mới</Button>
          ) : (
            <Button onClick={() => onOpen(shipment)}>Xem vận đơn</Button>
          )}
          <Button variant="secondary" onClick={() => form.startNew(BLANK_PARCEL)}>
            Nhập đơn khác
          </Button>
        </div>
      </div>
    </Card>
  );
}

function SumRow({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="flex justify-between gap-3">
      <dt className="text-ink-soft">{label}</dt>
      <dd className="text-right text-ink">{children}</dd>
    </div>
  );
}

/* ------------------------------------------------------------------ Tab: what GHTK sent back */

function WebhooksTab() {
  const { data, error, loading, reload } = useLoad(hubGhtkListWebhooks);
  const [page, setPage] = useState(0);
  const retry = error && (
    <div className="mb-4">
      <RetryNotice message={error} onRetry={reload} />
    </div>
  );
  if (!data) return <>{error ? retry : <ListSkeleton rows={3} />}</>;
  const pages = Math.max(1, Math.ceil(data.items.length / PAGE_SIZE));
  const at = Math.min(page, pages - 1);
  return (
    <>
      {retry}
      <div className="mb-3 flex flex-wrap items-center justify-between gap-2">
        <p className="text-body text-ink-soft">Các lần GHTK tự báo trạng thái về CRM.</p>
        <Button variant="secondary" disabled={loading} onClick={reload}>
          {loading ? "Đang tải…" : "Tải lại"}
        </Button>
      </div>
      {data.items.length === 0 ? (
        <EmptyState
          title="GHTK chưa báo gì về"
          hint="Khi đơn đổi trạng thái, GHTK sẽ báo về và hiện ở đây."
        />
      ) : (
        <TableShell
          headers={["Nhận lúc", "Vận đơn", "GHTK báo", "Kết quả xử lý", "Gửi lặp"]}
          minWidth={860}
        >
          {data.items.slice(at * PAGE_SIZE, (at + 1) * PAGE_SIZE).map((event) => {
            const outcome = OUTCOME[event.outcome];
            return (
              <tr key={event.id} className="border-b border-line align-top last:border-0">
                <td className="px-4 py-3 whitespace-nowrap">
                  {formatDateTime(event.received_at)}
                  {event.event_at && (
                    <div className="text-label text-ink-soft">
                      Xảy ra {formatDateTime(event.event_at)}
                    </div>
                  )}
                </td>
                <td className="px-4 py-3">
                  <div className="font-semibold text-ink">{event.tracking_code}</div>
                  {event.partner_id && (
                    <div className="text-label text-ink-soft">{event.partner_id}</div>
                  )}
                </td>
                <td className="px-4 py-3">
                  {event.status_text}
                  {event.reason && (
                    <div className="max-w-64 text-label text-ink-soft">{event.reason}</div>
                  )}
                </td>
                <td className="px-4 py-3">
                  <Badge tone={outcome.tone}>{outcome.label}</Badge>
                  {event.error && (
                    <div className="mt-1 max-w-64 text-label text-danger">{event.error}</div>
                  )}
                </td>
                <td className="px-4 py-3 whitespace-nowrap text-ink-soft">
                  {event.duplicates > 0 ? `Thêm ${event.duplicates} lần` : "Không"}
                </td>
              </tr>
            );
          })}
        </TableShell>
      )}
      <Pages page={at} pages={pages} onPage={setPage} />
      {data.total > data.items.length && (
        <p className="mt-3 text-label text-ink-soft">
          Đang hiện {data.items.length} lần mới nhất trong tổng số {data.total}.
        </p>
      )}
    </>
  );
}

/* ------------------------------------------------------------------ Tab: connection */

type ConfigForm = HubGhtkPickup & { environment: HubGhtkEnvironment; shop_code: string };

/** Only what may be edited, so nothing else of the stored connection is ever sent back. */
const configForm = (c: HubGhtkConfig): ConfigForm => ({
  environment: c.environment,
  shop_code: c.shop_code,
  pick_name: c.pick_name,
  pick_tel: c.pick_tel,
  pick_address: c.pick_address,
  pick_province: c.pick_province,
  pick_district: c.pick_district,
  pick_ward: c.pick_ward,
});

function ConfigTab({
  config,
  onSaved,
}: {
  config: HubGhtkConfig;
  onSaved: (next: HubGhtkConfig) => void;
}) {
  const { push } = useToast();
  const { busy, run } = useLock();
  const [form, setForm] = useState<ConfigForm>(() => configForm(config));
  // Held only while it is typed, never prefilled, and emptied once saved.
  const [token, setToken] = useState("");
  const [showProblems, setShowProblems] = useState(false);
  const [error, setError] = useState("");
  const working = busy !== "";
  const edit = (patch: Partial<ConfigForm>) => setForm((current) => ({ ...current, ...patch }));

  const found: Problems = {};
  for (const key of [
    "shop_code",
    "pick_name",
    "pick_address",
    "pick_province",
    "pick_ward",
  ] as const) {
    if (!oneLine(form[key])) found[key] = MISSING;
  }
  if (!PHONE.test(localPhone(form.pick_tel))) found.pick_tel = PHONE_PROBLEM;
  if (!config.token_set && !token.trim()) found.token = MISSING;
  const problems = showProblems ? found : {};
  const otherEnv = form.environment !== config.environment;

  function submit(e: FormEvent) {
    e.preventDefault();
    const bad = hasProblems(found);
    setShowProblems(bad);
    if (bad) return;
    void run("save", async () => {
      setError("");
      const typed = token.trim();
      const input: HubGhtkConfigInput = {
        environment: form.environment,
        shop_code: form.shop_code.trim(),
        pick_name: oneLine(form.pick_name),
        pick_tel: localPhone(form.pick_tel),
        pick_address: oneLine(form.pick_address),
        pick_province: oneLine(form.pick_province),
        pick_district: oneLine(form.pick_district),
        pick_ward: oneLine(form.pick_ward),
        // Left out when empty: the stored token stays.
        ...(typed ? { token: typed } : {}),
      };
      try {
        const next = await hubGhtkSaveConfig(input);
        setToken("");
        setForm(configForm(next));
        onSaved(next);
        push("success", "Đã lưu cấu hình GHTK.");
      } catch (e: unknown) {
        setError(errorMessage(e));
      }
    });
  }

  const text = (
    key: Exclude<keyof ConfigForm, "environment">,
    label: string,
    extra: { required?: boolean; hint?: string; maxLength?: number; type?: "tel" } = {},
  ) => (
    <TextField
      label={label}
      value={form[key]}
      error={problems[key]}
      onChange={(value) => edit({ [key]: value })}
      maxLength={180}
      {...extra}
    />
  );

  return (
    <div className="space-y-4">
      <form onSubmit={submit} noValidate autoComplete="off">
        <fieldset
          disabled={working}
          className="grid min-w-0 grid-cols-1 items-start gap-4 xl:grid-cols-2"
        >
          <Card
            title="Tài khoản GHTK"
            subtitle={
              config.verified_at
                ? `GHTK nhận token lúc ${formatDateTime(config.verified_at)}`
                : "GHTK chưa xác nhận token."
            }
            aside={
              <Badge tone={config.token_set ? "success" : "warning"}>
                {config.token_set ? "Đã lưu token" : "Chưa có token"}
              </Badge>
            }
          >
            <Choice
              label="Môi trường"
              value={form.environment}
              options={[
                ["staging", ENV_LABEL.staging],
                ["production", ENV_LABEL.production],
              ]}
              hint={
                form.environment === "production"
                  ? "Đơn tạo ra là đơn thật, GHTK đến lấy hàng và tính phí."
                  : "Để tập dùng, không giao hàng thật."
              }
              onChange={(environment) => edit({ environment })}
            />
            {otherEnv && !token.trim() && (
              <div className="mb-3.5">
                <Notice tone="warn">
                  Môi trường thử và thật thường dùng token khác nhau. Nhập token của{" "}
                  {ENV_LABEL[form.environment].toLowerCase()} nếu có.
                </Notice>
              </div>
            )}
            {text("shop_code", "Mã shop", { required: true, maxLength: 128 })}
            <Field
              label="Token GHTK"
              required={!config.token_set}
              error={problems.token}
              hint={
                config.token_set
                  ? `Đang dùng ${config.token_masked ?? "token đã lưu"}. Bỏ trống để giữ nguyên.`
                  : "Lấy trong trang quản trị GHTK."
              }
            >
              {(control) => (
                <input
                  {...control}
                  type="password"
                  autoComplete="new-password"
                  maxLength={2048}
                  value={token}
                  onChange={(e) => setToken(e.target.value)}
                  className={FIELD_CONTROL_CLASS}
                />
              )}
            </Field>
          </Card>

          <Card title="Địa chỉ lấy hàng" subtitle="Dùng cho mọi lần báo phí và tạo đơn.">
            <div className="grid gap-x-4 sm:grid-cols-2">
              {text("pick_name", "Tên người gửi", { required: true })}
              {text("pick_tel", "Điện thoại", { required: true, type: "tel", maxLength: 20 })}
              {text("pick_province", "Tỉnh / thành phố", { required: true })}
              {text("pick_ward", "Phường / xã", { required: true })}
            </div>
            {text("pick_district", "Quận / huyện", { hint: "Bỏ trống nếu dùng địa chỉ mới." })}
            {text("pick_address", "Địa chỉ chi tiết", { required: true, maxLength: 350 })}
          </Card>
        </fieldset>
        <div className="mt-4 space-y-3">
          {error && <Notice tone="error">Chưa lưu được: {error}</Notice>}
          <Button type="submit" disabled={working}>
            {working ? "Đang lưu…" : "Lưu cấu hình"}
          </Button>
        </div>
      </form>
      {config.webhook_url !== null && <WebhookAddress url={config.webhook_url} />}
    </div>
  );
}

function WebhookAddress({ url }: { url: string }) {
  const { push } = useToast();
  const [byHand, setByHand] = useState(false);

  async function copy() {
    try {
      await navigator.clipboard.writeText(url);
      push("success", "Đã sao chép địa chỉ.");
    } catch {
      // No clipboard over plain http: show it for copying by hand.
      setByHand(true);
    }
  }

  return (
    <Card
      title="Địa chỉ để GHTK báo trạng thái"
      subtitle="Dán vào trang quản trị GHTK để vận đơn tự cập nhật. Địa chỉ có khóa bí mật, không gửi cho người khác."
    >
      <Button variant="secondary" onClick={() => void copy()}>
        Sao chép địa chỉ
      </Button>
      {byHand && (
        <Field
          label="Sao chép bằng tay"
          hint="Trình duyệt không cho sao chép tự động."
          className="mt-3"
        >
          {(control) => (
            <input
              {...control}
              readOnly
              value={url}
              onFocus={(e) => e.target.select()}
              className={FIELD_CONTROL_CLASS}
            />
          )}
        </Field>
      )}
    </Card>
  );
}

/* ------------------------------------------------------------------ Small controls */

function AddressFields({
  value,
  problems,
  onEdit,
}: {
  value: Address;
  problems: Problems;
  onEdit: (patch: Partial<Address>) => void;
}) {
  return (
    <>
      <div className="grid gap-x-4 sm:grid-cols-2">
        <TextField
          label="Tỉnh / thành phố"
          value={value.province}
          error={problems.province}
          onChange={(province) => onEdit({ province })}
          maxLength={180}
          required
        />
        <TextField
          label="Phường / xã"
          value={value.ward}
          error={problems.ward}
          onChange={(ward) => onEdit({ ward })}
          maxLength={180}
          required
        />
      </div>
      <TextField
        label="Quận / huyện"
        value={value.district}
        onChange={(district) => onEdit({ district })}
        maxLength={180}
        hint="Bỏ trống nếu dùng địa chỉ mới (chỉ có tỉnh và phường xã)."
      />
    </>
  );
}

function TextField({
  label,
  value,
  onChange,
  type = "text",
  digits = false,
  required = false,
  maxLength,
  hint,
  error,
}: {
  label: string;
  value: string;
  onChange: (value: string) => void;
  type?: "text" | "tel";
  /** Whole numbers only: money, grams, quantity. */
  digits?: boolean;
  required?: boolean;
  maxLength?: number;
  hint?: string;
  error?: string;
}) {
  return (
    <Field label={label} hint={hint} error={error} required={required}>
      {(control) => (
        <input
          {...control}
          type={type}
          inputMode={digits ? "numeric" : undefined}
          autoComplete="off"
          maxLength={digits ? 12 : maxLength}
          value={value}
          onChange={(e) => onChange(digits ? e.target.value.replace(/\D/g, "") : e.target.value)}
          className={FIELD_CONTROL_CLASS}
        />
      )}
    </Field>
  );
}

function Choice<T extends string>({
  label,
  value,
  options,
  hint,
  onChange,
}: {
  label: string;
  value: T;
  options: readonly (readonly [T, string])[];
  hint?: string;
  onChange: (value: T) => void;
}) {
  return (
    <Field label={label} hint={hint}>
      {(control) => (
        <select
          {...control}
          value={value}
          onChange={(e) => {
            const picked = options.find(([id]) => id === e.target.value);
            if (picked) onChange(picked[0]);
          }}
          className={FIELD_CONTROL_CLASS}
        >
          {options.map(([id, text]) => (
            <option key={id} value={id}>
              {text}
            </option>
          ))}
        </select>
      )}
    </Field>
  );
}
