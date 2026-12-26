// Shapes shared by the "Kênh & Liên thông" screens and the browser client (`./client`) of `/api/v1/hub/**`.
//   PemaHub*  channels, inbox, CRM links (camelCase, unchanged since the PemaHub proxy).
//   Hub*      GHTK, MISA and the National Prescription Portal, served by the CRM's own Rust crates. They follow
//             the CRM contracts: snake_case, money in whole VND (`*_vnd`), instants as ISO 8601 strings with an
//             offset, a missing value is `null` in an answer and may be left out of a request.

export type PemaHubProvider = "facebook" | "pancake" | "tiktok" | "zalo";

export type PemaHubChannelLabel = { name: string; originalName: string; alias?: string | null };

export type PemaHubAccount = {
  p: PemaHubProvider;
  id: string;
  name: string;
  originalName?: string;
  alias?: string | null;
  expired: boolean;
};

export type PemaHubConfig = {
  p: PemaHubProvider;
  id: string;
  origin: string;
  authUrl: string;
  verified: boolean;
};

export type PemaHubState = {
  reachable: boolean;
  setup: boolean;
  unlocked: boolean;
  shippingVersion: number;
  accountsCount: number;
  accounts: PemaHubAccount[];
  configs: PemaHubConfig[];
  linksCount: number;
  publicUrl: string;
  error?: string;
};

export type PemaHubThread = {
  id: string;
  name: string;
  peer?: string;
  at: number;
  snippet?: string;
  unread?: boolean;
  comment?: boolean;
  livestream?: boolean;
  post?: string;
  tags?: { name: string }[];
};

export type PemaHubMessage = {
  id: string;
  clientId?: string;
  direction: "in" | "out";
  at: number;
  text?: string;
  images?: string[];
  canReply?: boolean;
  canPrivate?: boolean;
  privateSent?: boolean;
  removed?: boolean;
  commentId?: string;
};

export type PemaHubConversation = {
  channel?: PemaHubChannelLabel;
  draft?: string;
  messages: PemaHubMessage[];
  pending?: { at: number; text: string };
};

/** `accountKey` is `<provider>:<id>`, for example `facebook:fb-sandbox-pema`. */
export type PemaHubCrmLink = {
  accountKey: string;
  channelName?: string;
  threadId: string;
  peerName?: string;
  patientId: string;
  patientCode?: string;
  patientName?: string;
  phone?: string;
  linkedAt: string;
};

export type PemaHubPushRecord = {
  id: string;
  accountKey: string;
  threadId: string;
  patientId: string;
  mediaId: string;
  caption?: string;
  purpose?: string;
  status: string;
  pushedAt: string;
  pemaMessageId?: string | null;
  pemaPhotoId?: string | null;
};

export type PemaHubCrmAppointmentSummary = {
  id: string;
  starts_at: string;
  duration_min: number;
  status: string;
  doctor_id?: string | null;
  room_id?: string | null;
  note?: string | null;
};

export type PemaHubCrmPatientSummary = {
  id: string;
  code: string;
  full_name: string;
  phone?: string | null;
  gender?: string;
  doctor_name?: string | null;
  source?: string | null;
};

export type PemaHubCrmLinkView = {
  links: PemaHubCrmLink[];
  patient?: PemaHubCrmPatientSummary | null;
  appointments: PemaHubCrmAppointmentSummary[];
  pushes: PemaHubPushRecord[];
};

export type PemaHubBookInput = {
  accountKey: string;
  channelName?: string;
  threadId: string;
  peerName?: string;
  fullName: string;
  phone: string;
  gender?: "female" | "male" | "other" | "unknown";
  source?: string;
  startsAt: string;
  durationMin?: number;
  doctorId?: string | null;
  roomId?: string | null;
  note?: string | null;
  syncImages?: boolean;
  confirm: true;
};

export type PemaHubBookResult = {
  patient: PemaHubCrmPatientSummary;
  appointment: PemaHubCrmAppointmentSummary;
  syncedMediaCount: number;
  link: PemaHubCrmLink;
};

export type PemaHubPushInput = {
  accountKey: string;
  threadId: string;
  patientId: string;
  mediaId: string;
  caption?: string;
  purpose?: "after" | "before" | "clinical";
  confirm: true;
};

export type PemaHubPushResult = { ok: true; push: PemaHubPushRecord };

export type PemaHubChatHints = { phone: string; name: string; need: string };

/* ------------------------------------------------------------------ Native hub: shared */

/** Every hub list. `total` counts all rows, also when the server caps `items`. Newest first. */
export type HubList<T> = { items: T[]; total: number };

/* ------------------------------------------------------------------ GHTK */

export type HubGhtkEnvironment = "production" | "staging";
export type HubGhtkTransport = "road" | "fly";

/** The clinic's sender address, used whenever a request leaves its `pick_*` fields out. */
export type HubGhtkPickup = {
  pick_name: string;
  pick_tel: string;
  pick_address: string;
  pick_province: string;
  pick_district: string;
  pick_ward: string;
};

/** Secrets never come back: only whether one is stored and its masked tail. */
export type HubGhtkConfig = HubGhtkPickup & {
  configured: boolean;
  environment: HubGhtkEnvironment;
  /** Shop / partner code, sent to GHTK as `X-Client-Source`. */
  shop_code: string;
  token_set: boolean;
  token_masked: string | null;
  /** Callback address to paste into GHTK. It carries a secret: `null` for callers who may not configure GHTK. */
  webhook_url: string | null;
  /** Last time GHTK accepted the token. */
  verified_at: string | null;
  updated_at: string | null;
};

export type HubGhtkConfigInput = HubGhtkPickup & {
  environment: HubGhtkEnvironment;
  shop_code: string;
  /** Left out: keep the stored token. */
  token?: string;
};

export type HubGhtkEstimateInput = Partial<Omit<HubGhtkPickup, "pick_name" | "pick_tel">> & {
  province: string;
  /** Left out for a two-level address (province and ward only). */
  district?: string;
  ward: string;
  address?: string;
  /** Whole grams, 1 to 50000. */
  weight_grams: number;
  /** Declared value, the base of GHTK's insurance fee. */
  value_vnd?: number;
  /** Default `road`. */
  transport?: HubGhtkTransport;
};

export type HubGhtkFeeExtra = { name: string; amount_vnd: number };

/** GHTK's own numbers, passed on as they are: do not add `insurance_fee_vnd` or `extras` to `fee_vnd`. */
export type HubGhtkEstimateResult = {
  /** False: GHTK does not deliver to this address. */
  deliverable: boolean;
  fee_vnd: number;
  insurance_fee_vnd: number;
  extras: HubGhtkFeeExtra[];
  transport: HubGhtkTransport;
};

/**
 * Where our own request stands, apart from the parcel's `status_code`. `unknown_outcome`: GHTK did not answer, so
 * the parcel may exist; look it up, never send it again.
 */
export type HubGhtkShipmentState =
  "sending" | "unknown_outcome" | "review" | "rejected" | "confirmed";

export type HubGhtkShipmentEvent = {
  at: string;
  source: "create" | "cancel" | "refresh" | "webhook";
  status_code: number | null;
  status_text: string;
  reason: string | null;
};

export type HubGhtkShipment = {
  id: string;
  /** Our own order code, unique per shop. */
  partner_id: string;
  /** GHTK's label (`S1.A1.17373471`); `null` until GHTK confirmed the shipment. */
  tracking_code: string | null;
  state: HubGhtkShipmentState;
  /** GHTK's status number (-1 cancelled, 1 waiting, 2 accepted, 3 picked up, 4 delivering, 5 delivered, 6 settled...). */
  status_code: number | null;
  /** Vietnamese wording of `state` and `status_code`, ready to show. */
  status_text: string;
  /** CRM order and patient this parcel belongs to. */
  order_id: string | null;
  patient_id: string | null;
  recipient_name: string;
  recipient_tel: string;
  recipient_address: string;
  weight_grams: number;
  cod_vnd: number;
  value_vnd: number;
  /** Final fee when GHTK has said it, otherwise the fee answered at creation. */
  fee_vnd: number | null;
  insurance_fee_vnd: number | null;
  transport: HubGhtkTransport;
  note: string;
  cancellable: boolean;
  error: string | null;
  estimated_pick_at: string | null;
  estimated_deliver_at: string | null;
  created_at: string;
  updated_at: string;
  /** Last time the status was read from GHTK. */
  synced_at: string | null;
  /** Oldest first. */
  history: HubGhtkShipmentEvent[];
};

export type HubGhtkProductInput = {
  name: string;
  quantity: number;
  /** Whole grams of ONE unit. */
  weight_grams: number;
  /** Price of ONE unit. */
  price_vnd?: number;
  product_code?: string;
};

export type HubGhtkCreateShipmentInput = Partial<HubGhtkPickup> & {
  /**
   * Our own order code. One code is one parcel: keep it when the same form is sent again, so a double click or a
   * lost answer can never create a second shipment.
   */
  partner_id: string;
  order_id?: string | null;
  patient_id?: string | null;
  recipient_name: string;
  recipient_tel: string;
  province: string;
  district?: string;
  ward: string;
  address: string;
  street?: string;
  /** GHTK needs a street or a hamlet; the server sends "Khác" when both are missing. */
  hamlet?: string;
  products: HubGhtkProductInput[];
  /** Cash to collect; 0 when already paid. */
  cod_vnd: number;
  /** Declared value for insurance. */
  value_vnd: number;
  /** True: the clinic pays the fee. False: GHTK collects it from the recipient on top of `cod_vnd`. */
  shop_pays_fee: boolean;
  transport?: HubGhtkTransport;
  /** `cod`: GHTK picks up. `post`: the clinic brings it to a post office. Default `cod`. */
  pick_option?: "cod" | "post";
  /** `YYYY-MM-DD`. */
  pick_date?: string;
  /** 1 morning, 2 afternoon. */
  pick_shift?: 1 | 2;
  /** At most 120 characters. */
  note?: string;
};

export type HubGhtkWebhookOutcome =
  "accepted" | "processed" | "stale" | "unmatched" | "ignored" | "failed";

export type HubGhtkWebhookEvent = {
  id: string;
  received_at: string;
  /** GHTK's `action_time`. */
  event_at: string | null;
  tracking_code: string;
  partner_id: string | null;
  status_code: number;
  status_text: string;
  reason_code: string | null;
  reason: string | null;
  fee_vnd: number | null;
  cod_vnd: number | null;
  weight_grams: number | null;
  /** What we did with it. `unmatched`: no shipment of ours has this label. */
  outcome: HubGhtkWebhookOutcome;
  /** How many more times GHTK sent the same event. */
  duplicates: number;
  error: string | null;
};

/* ------------------------------------------------------------------ MISA AMIS Kế toán */

export type HubMisaMode = "sandbox" | "production";
export type HubMisaConnectionStatus = "not_configured" | "unverified" | "connected" | "expired" | "error";

export type HubMisaConfig = {
  configured: boolean;
  mode: HubMisaMode;
  client_id_set: boolean;
  client_id_masked: string | null;
  access_code_set: boolean;
  org_company_code: string;
  branch_id: string | null;
  stock_id: string | null;
  status: HubMisaConnectionStatus;
  token_expires_at: string | null;
  last_error: string | null;
  updated_at: string | null;
};

export type HubMisaConfigInput = {
  mode: HubMisaMode;
  /** Left out: keep the stored one. */
  client_id?: string;
  /** Left out: keep the stored one. */
  access_code?: string;
  org_company_code: string;
  branch_id?: string | null;
  stock_id?: string | null;
};

/** `unknown_outcome`: MISA did not answer; reconcile first, never send again blindly. */
export type HubMisaVoucherStatus = "pending" | "synced" | "failed" | "unknown_outcome";

export type HubMisaVoucherLine = {
  product_code: string;
  name: string;
  unit: string;
  /** `null`: this product has no matching item in MISA yet. */
  inventory_item_id: string | null;
  quantity: number;
  unit_price_vnd: number;
  amount_vnd: number;
};

export type HubMisaVoucher = {
  /** Also MISA's `org_refid`. */
  id: string;
  /** Voucher number we send, MISA's `org_refno`. */
  ref_no: string;
  /** Voucher number in MISA's books, once it has one. */
  misa_ref_no: string | null;
  order_id: string;
  patient_id: string | null;
  patient_code: string | null;
  patient_name: string | null;
  /** MISA's `account_object_code`. */
  customer_code: string | null;
  status: HubMisaVoucherStatus;
  total_vnd: number;
  received_vnd: number;
  lines: HubMisaVoucherLine[];
  error: string | null;
  attempts: number;
  created_at: string;
  synced_at: string | null;
};

/** One CRM order is one voucher: sending it again returns the same voucher, or retries one that `failed`. */
export type HubMisaSyncInput = {
  order_id: string;
  /** MISA's `account_object_code`; left out: the patient's code. */
  customer_code?: string;
};

export type HubMisaReconcileStatus = "matched" | "missing" | "mismatch" | "failed" | "unknown_outcome";

export type HubMisaReconcileRow = {
  order_id: string;
  order_date: string;
  patient_code: string;
  patient_name: string;
  order_total_vnd: number;
  /** `null` when `status` is `missing`: the order has no voucher. */
  voucher_id: string | null;
  voucher_ref_no: string | null;
  voucher_total_vnd: number | null;
  /** `order_total_vnd` minus `voucher_total_vnd` (0 when there is no voucher). */
  difference_vnd: number;
  status: HubMisaReconcileStatus;
};

export type HubMisaReconcileReport = {
  generated_at: string;
  /** Order dates covered, `YYYY-MM-DD`, both inclusive. */
  from_date: string;
  to_date: string;
  order_count: number;
  order_total_vnd: number;
  /** Vouchers MISA accepted. */
  voucher_count: number;
  voucher_total_vnd: number;
  difference_vnd: number;
  matched_count: number;
  /** Rows whose `status` is not `matched`. */
  issue_count: number;
  rows: HubMisaReconcileRow[];
};

/* ------------------------------------------------------------------ National Prescription Portal */

export type HubRxDiagnosis = {
  /** ICD-10. */
  code: string;
  name: string;
  /** Suggested `ket_luan`. */
  conclusion: string;
};

export type HubRxDiagnosisLine = {
  ma_chan_doan: string;
  ten_chan_doan: string;
  ket_luan: string;
};

export type HubRxDrugLine = {
  /** At most 20 characters. */
  ma_thuoc: string;
  biet_duoc: string;
  ten_thuoc: string;
  don_vi_tinh: string;
  so_luong: number;
  cach_dung: string;
};

/** The portal's own field names (QĐ 808), except `patient_id`. */
export type HubRxPayload = {
  /** CRM patient of this prescription. For the CRM only: the server takes it out before sending. */
  patient_id?: string | null;
  /** `c`: ordinary prescription, the only kind supported. */
  loai_don_thuoc: "c";
  ma_don_thuoc: string;
  ho_ten_benh_nhan: string;
  /** `dd/mm/yyyy`. */
  ngay_sinh_benh_nhan: string;
  /** 1 not known, 2 male, 3 female (not the CRM's own codes). */
  gioi_tinh: 1 | 2 | 3;
  dia_chi: string;
  chan_doan: HubRxDiagnosisLine[];
  hinh_thuc_dieu_tri: number;
  thong_tin_don_thuoc: HubRxDrugLine[];
  luu_y: string;
  loi_dan: string;
  /** `yyyy-mm-dd HH:MM:SS`, Vietnam time. */
  ngay_gio_ke_don: string;
  /** Days until the follow-up visit. */
  ngay_tai_kham?: number;
};

export type HubRxFieldError = {
  /** A field of `HubRxPayload`, or of the line named by `list` and `row`. */
  field: string;
  message: string;
  /** The list holding the wrong line; `null` for a field of the prescription itself. */
  list: "chan_doan" | "thong_tin_don_thuoc" | null;
  /** 0-based index in `list`. */
  row: number | null;
};

/** Answered with 200 also when the prescription is not valid; `errors` is empty exactly when `valid`. */
export type HubRxValidationResult = { valid: boolean; errors: HubRxFieldError[] };

/** `unknown_outcome`: the portal did not answer; check on the portal, never send again blindly. */
export type HubRxStatus = "sending" | "submitted" | "rejected" | "unknown_outcome";

export type HubRxRecord = {
  id: string;
  patient_id: string | null;
  /** `ma_don_thuoc`; one code is submitted once. */
  code: string;
  patient_name: string;
  diagnosis_code: string;
  diagnosis_name: string;
  drug_count: number;
  prescribed_at: string;
  status: HubRxStatus;
  /** The portal's own answer: its message, or why it refused. */
  portal_message: string | null;
  submitted_by_name: string | null;
  created_at: string;
  submitted_at: string | null;
  payload: HubRxPayload;
};
