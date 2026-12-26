// Browser client of the hub ("Kênh & Liên thông"). Everything goes to `/api/v1/hub/**` of this same origin: the CRM's
// Rust API behind the ordinary `/api` proxy, with the clinic session cookie and the CRM's own permissions.
import { ApiError, redirectToLogin } from "@/lib/api/client";
import type { ErrorCode } from "@/lib/api";

import type {
  HubGhtkConfig,
  HubGhtkConfigInput,
  HubGhtkCreateShipmentInput,
  HubGhtkEstimateInput,
  HubGhtkEstimateResult,
  HubGhtkShipment,
  HubGhtkWebhookEvent,
  HubList,
  HubMisaConfig,
  HubMisaConfigInput,
  HubMisaReconcileReport,
  HubMisaSyncInput,
  HubMisaVoucher,
  HubRxDiagnosis,
  HubRxPayload,
  HubRxRecord,
  HubRxValidationResult,
  PemaHubBookInput,
  PemaHubBookResult,
  PemaHubChatHints,
  PemaHubCrmLinkView,
  PemaHubMessage,
  PemaHubPushInput,
  PemaHubPushResult,
  PemaHubState,
} from "./types";

const HUB_API = "/api/v1/hub";

type Method = "GET" | "POST" | "PUT";

type ErrorBody = {
  error?: string | { code?: ErrorCode; message?: string; request_id?: string | null };
};

/** An answer that is not 2xx: `{error: {code, message, request_id}}` of the CRM, or a plain `{error: "..."}`. */
async function failure(response: Response): Promise<ApiError> {
  const body = (await response.json().catch(() => null)) as ErrorBody | null;
  const error = body?.error;
  if (typeof error === "string" && error) return new ApiError(response.status, error);
  if (error && typeof error === "object") {
    const message = error.message || `Lỗi ${response.status}`;
    return new ApiError(response.status, message, error.code, error.request_id);
  }
  return new ApiError(response.status, `Lỗi ${response.status}`);
}

async function send(
  path: string,
  body?: unknown,
  method: Method = body === undefined ? "GET" : "POST",
): Promise<Response> {
  let response: Response;
  try {
    response = await fetch(`${HUB_API}/${path}`, {
      method,
      headers: body === undefined ? undefined : { "content-type": "application/json" },
      body: body === undefined ? undefined : JSON.stringify(body),
      credentials: "same-origin",
      cache: "no-store",
    });
  } catch {
    throw new ApiError(0, "Không kết nối được server");
  }
  if (response.ok) return response;
  // Only the clinic session answers 401 here; a login refused by GHTK, MISA or the portal has another status.
  if (response.status === 401) redirectToLogin();
  throw await failure(response);
}

async function json<T>(path: string, body?: unknown, method?: Method): Promise<T> {
  const response = await send(path, body, method);
  return (await response.json()) as T;
}

async function pdf(response: Response, source: string): Promise<Blob> {
  const blob = await response.blob();
  if (!blob.type.startsWith("application/pdf")) {
    throw new ApiError(502, `${source} không trả về tệp PDF.`);
  }
  return blob;
}

export function pemaHubState(): Promise<PemaHubState> {
  return json<PemaHubState>("state");
}

/** Kept for older callers: the CRM has no vault password, so there is nothing to unlock. */
export function pemaHubUnlock(_password: string, _create = false): Promise<{ unlocked: boolean }> {
  return Promise.resolve({ unlocked: true });
}

export function pemaHubRpc<T = unknown>(
  op: string,
  payload: Record<string, unknown> = {},
): Promise<T> {
  return json<T>("rpc", { ...payload, op });
}

/** The GHTK shipping label. `payload` is the `ghtk` command that answers with a PDF. */
export async function pemaHubLabelPdf(payload: Record<string, unknown>): Promise<Blob> {
  return pdf(await send("rpc", { ...payload, op: "ghtk" }), "PemaHub");
}

export function pemaHubPhotoUrl(params: {
  k: string;
  id: string;
  mid: string;
  index: number;
  ref: string;
}): string {
  const query = new URLSearchParams({ ...params, index: String(params.index) });
  return `${HUB_API}/photo?${query.toString()}`;
}

export function pemaHubGetLink(query: {
  accountKey?: string;
  threadId?: string;
  patientId?: string;
  /** Every link and push whose patient the caller may open. */
  all?: boolean;
}): Promise<PemaHubCrmLinkView> {
  const search = new URLSearchParams();
  if (query.accountKey) search.set("accountKey", query.accountKey);
  if (query.threadId) search.set("threadId", query.threadId);
  if (query.patientId) search.set("patientId", query.patientId);
  if (query.all) search.set("all", "1");
  return json<PemaHubCrmLinkView>(`crm-link?${search.toString()}`);
}

export function pemaHubSaveLink(payload: {
  action: "link" | "unlink";
  accountKey: string;
  channelName?: string;
  threadId: string;
  peerName?: string;
  patientId: string;
}): Promise<PemaHubCrmLinkView> {
  return json<PemaHubCrmLinkView>("crm-link", payload);
}

export function pemaHubBookCrm(input: PemaHubBookInput): Promise<PemaHubBookResult> {
  return json<PemaHubBookResult>("crm-book", input);
}

export function pemaHubPushPhoto(input: PemaHubPushInput): Promise<PemaHubPushResult> {
  return json<PemaHubPushResult>("crm-push-photo", input);
}

/* ------------------------------------------------------------------ GHTK */

function shipmentPath(trackingCode: string): string {
  const code = trackingCode.trim();
  // An empty code would read the whole list instead of one shipment.
  if (!code) throw new ApiError(400, "Nhập mã vận đơn.");
  return `ghtk/shipments/${encodeURIComponent(code)}`;
}

export function hubGhtkGetConfig(): Promise<HubGhtkConfig> {
  return json<HubGhtkConfig>("ghtk/config");
}

export function hubGhtkSaveConfig(input: HubGhtkConfigInput): Promise<HubGhtkConfig> {
  return json<HubGhtkConfig>("ghtk/config", input, "PUT");
}

export function hubGhtkEstimateFee(input: HubGhtkEstimateInput): Promise<HubGhtkEstimateResult> {
  return json<HubGhtkEstimateResult>("ghtk/estimate-fee", input);
}

export function hubGhtkListShipments(): Promise<HubList<HubGhtkShipment>> {
  return json<HubList<HubGhtkShipment>>("ghtk/shipments");
}

export function hubGhtkCreateShipment(input: HubGhtkCreateShipmentInput): Promise<HubGhtkShipment> {
  return json<HubGhtkShipment>("ghtk/shipments", input);
}

/** Read the shipment's status from GHTK now. */
export async function hubGhtkTrackShipment(trackingCode: string): Promise<HubGhtkShipment> {
  return json<HubGhtkShipment>(shipmentPath(trackingCode));
}

export async function hubGhtkCancelShipment(trackingCode: string): Promise<HubGhtkShipment> {
  return json<HubGhtkShipment>(`${shipmentPath(trackingCode)}/cancel`, undefined, "POST");
}

export async function hubGhtkLabelPdf(trackingCode: string): Promise<Blob> {
  return pdf(await send(`${shipmentPath(trackingCode)}/label`), "GHTK");
}

export function hubGhtkListWebhooks(): Promise<HubList<HubGhtkWebhookEvent>> {
  return json<HubList<HubGhtkWebhookEvent>>("ghtk/webhooks");
}

/* ------------------------------------------------------------------ MISA */

export function hubMisaGetConfig(): Promise<HubMisaConfig> {
  return json<HubMisaConfig>("misa/config");
}

export function hubMisaSaveConfig(input: HubMisaConfigInput): Promise<HubMisaConfig> {
  return json<HubMisaConfig>("misa/config", input, "PUT");
}

export function hubMisaListVouchers(): Promise<HubList<HubMisaVoucher>> {
  return json<HubList<HubMisaVoucher>>("misa/vouchers");
}

export function hubMisaSyncVoucher(input: HubMisaSyncInput): Promise<HubMisaVoucher> {
  return json<HubMisaVoucher>("misa/vouchers/sync", input);
}

export function hubMisaReconcile(): Promise<HubMisaReconcileReport> {
  return json<HubMisaReconcileReport>("misa/reconcile");
}

/* ------------------------------------------------------------------ National Prescription Portal */

export function hubRxList(): Promise<HubList<HubRxRecord>> {
  return json<HubList<HubRxRecord>>("prescriptions");
}

/** ICD-10 diagnoses matching `q` (code or name); the whole list without it. */
export function hubRxDiagnoses(q?: string): Promise<HubList<HubRxDiagnosis>> {
  const term = q?.trim();
  const search = term ? `?${new URLSearchParams({ q: term }).toString()}` : "";
  return json<HubList<HubRxDiagnosis>>(`prescriptions/diagnoses${search}`);
}

/** A made-up prescription that passes validation, to try the form with. */
export function hubRxSample(): Promise<HubRxPayload> {
  return json<HubRxPayload>("prescriptions/sample");
}

export function hubRxValidate(payload: HubRxPayload): Promise<HubRxValidationResult> {
  return json<HubRxValidationResult>("prescriptions/validate", payload);
}

export function hubRxSubmit(payload: HubRxPayload): Promise<HubRxRecord> {
  return json<HubRxRecord>("prescriptions/submit", payload);
}

/** A Vietnamese mobile number, also written with spaces, dots or dashes: `0912 345 678`, `+84 912.345.678`. */
const PHONE = /(?<!\d)(?:\+?84|0)[ .-]?[35789](?:[ .-]?\d){8}(?!\d)/;
/** "em tên là Lan", "mình là Thu Hà", "tên: Nguyễn Văn A": one to five capitalized words. */
const NAME =
  /(?:^|[^\p{L}])(?:[Hh]ọ tên|[Tt]ên|(?:[Ee]m|[Mm]ình|[Cc]hị|[Aa]nh|[Tt]ôi|[Cc]on|[Cc]háu) là)(?: (?:em|mình|chị|anh|tôi|khách))?(?: là)? ?:? ?(\p{Lu}\p{L}*(?: \p{Lu}\p{L}*){0,4})/u;
const NEED =
  /(khám|tư vấn|điều trị|trị |chữa|đặt lịch|hẹn|lịch|giá|chi phí|bao nhiêu|mụn|nám|sẹo|da |tàn nhang|laser|peel|tiêm|filler|botox|triệt lông|rụng tóc|dị ứng|ngứa|viêm|soi da|trẻ hóa|muốn|cần)/iu;
const MAX_NEED = 200;

function localPhone(raw: string): string {
  const digits = raw.replace(/\D/g, "");
  return digits.startsWith("84") ? `0${digits.slice(2)}` : digits;
}

/** What the customer already told us in the chat, to prefill the booking form. Staff's own messages are ignored. */
export function extractChatHints(
  messages: readonly PemaHubMessage[],
  fallbackName = "",
): PemaHubChatHints {
  // Newest first: a corrected phone number or a new wish wins over the old one.
  const texts = messages
    .filter((m) => m.direction === "in" && !m.removed && m.text?.trim())
    .sort((a, b) => b.at - a.at)
    .map((m) => (m.text ?? "").normalize("NFC").replace(/\s+/g, " ").trim())
    .filter((text) => text !== "[Tệp đính kèm]");

  let phone = "";
  let name = "";
  let need = "";
  for (const text of texts) {
    if (!phone) {
      const found = PHONE.exec(text);
      if (found) phone = localPhone(found[0]);
    }
    if (!name) name = NAME.exec(text)?.[1] ?? "";
    if (!need) {
      const rest = text.replace(PHONE, " ").replace(/\s+/g, " ").trim();
      if (NEED.test(rest)) need = rest.slice(0, MAX_NEED);
    }
  }
  return { phone, name: name || fallbackName.trim(), need };
}
