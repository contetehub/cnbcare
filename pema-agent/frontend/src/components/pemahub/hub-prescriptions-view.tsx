// "Đơn thuốc Quốc gia" (QĐ 808): write a prescription, have the server check it, send it to the National
// Prescription Portal, and read back what was sent. The server holds the rules and the portal account; this screen
// never decides that a prescription is valid. A code goes out once: when the answer of the portal is not known the
// form is closed for good, because sending again could record the same prescription twice.
import {
  useCallback,
  useEffect,
  useId,
  useRef,
  useState,
  type KeyboardEvent,
  type ReactNode,
} from "react";

import { PatientPicker } from "@/components/finance/entry-form";
import { Notice, RetryNotice, Spinner } from "@/components/ops/ops-ui";
import { useToast } from "@/components/ops/toast";
import type { Schemas } from "@/lib/api";
import { ApiError, errorMessage } from "@/lib/api/client";
import { formatDate, formatDateTime } from "@/lib/ops/format";
import {
  hubRxDiagnoses,
  hubRxList,
  hubRxSample,
  hubRxSubmit,
  hubRxValidate,
} from "@/lib/pemahub/client";
import type {
  HubList,
  HubRxDiagnosis,
  HubRxDiagnosisLine,
  HubRxDrugLine,
  HubRxFieldError,
  HubRxPayload,
  HubRxRecord,
  HubRxStatus,
} from "@/lib/pemahub/types";
import { useLoad, type LoadState } from "@/lib/use-load";
import { Badge, type BadgeTone } from "@/ui/badge";
import { Button } from "@/ui/button";
import { Card } from "@/ui/card";
import { cx } from "@/ui/classnames";
import { Dialog } from "@/ui/dialog";
import { EmptyState } from "@/ui/empty-state";
import { Field, FIELD_CONTROL_CLASS } from "@/ui/field";
import { O_GHIM_PHAI, TableShell } from "@/ui/table-shell";
import { TabPanel, Tabs } from "@/ui/tabs";

/* ------------------------------------------------------------------ Form and payload */

type PatientRow = Schemas["PatientOut"];
type ListName = NonNullable<HubRxFieldError["list"]>;

/** `key` stays with the line while others are removed, so an error never moves to another line. */
type DiagnosisRow = HubRxDiagnosisLine & {
  key: number;
  /** The conclusion last filled in from the ICD-10 list: it may be replaced, the doctor's own words may not. */
  suggested: string;
};
type DrugRow = Omit<HubRxDrugLine, "so_luong"> & { key: number; so_luong: string };

/** What is typed. Numbers stay text until sent; `ngay_gio_ke_don` is a `datetime-local` value, Vietnam time. */
type RxForm = Omit<
  HubRxPayload,
  "patient_id" | "loai_don_thuoc" | "ngay_tai_kham" | "chan_doan" | "thong_tin_don_thuoc"
> & {
  patient: { id: string; label: string } | null;
  ngay_tai_kham: string;
  chan_doan: DiagnosisRow[];
  thong_tin_don_thuoc: DrugRow[];
};

const SEARCH_DELAY_MS = 300;
const VIETNAM_OFFSET_MS = 7 * 3_600_000;
const MAX_DRUG_CODE = 20;

const TABS = [
  { id: "compose", label: "Kê và gửi đơn", shortLabel: "Kê đơn" },
  { id: "ledger", label: "Sổ đơn đã gửi", shortLabel: "Sổ đơn" },
];

const GENDER_LABEL: Record<HubRxPayload["gioi_tinh"], string> = { 1: "Chưa rõ", 2: "Nam", 3: "Nữ" };
const GENDER_CODES = [1, 2, 3] as const;
const CRM_GENDER: Record<Schemas["Gender"], HubRxPayload["gioi_tinh"]> = {
  unknown: 1,
  other: 1,
  male: 2,
  female: 3,
};

/** `hinh_thuc_dieu_tri` as listed in the portal's user guide. */
const TREATMENTS = [
  { code: 1, label: "Nội trú" },
  { code: 2, label: "Ngoại trú" },
];
const OUTPATIENT = 2;

const STATUS: Record<HubRxStatus, { label: string; tone: BadgeTone }> = {
  sending: { label: "Đang gửi", tone: "info" },
  submitted: { label: "Đã gửi", tone: "success" },
  rejected: { label: "Cổng từ chối", tone: "danger" },
  unknown_outcome: { label: "Chưa rõ kết quả", tone: "warning" },
};

const FIELD_LABEL: Record<keyof HubRxPayload, string> = {
  patient_id: "Hồ sơ CRM",
  loai_don_thuoc: "Loại đơn thuốc",
  ma_don_thuoc: "Mã đơn thuốc",
  ho_ten_benh_nhan: "Họ tên người bệnh",
  ngay_sinh_benh_nhan: "Ngày sinh",
  gioi_tinh: "Giới tính",
  dia_chi: "Địa chỉ",
  chan_doan: "Chẩn đoán",
  hinh_thuc_dieu_tri: "Hình thức điều trị",
  thong_tin_don_thuoc: "Thuốc",
  luu_y: "Lưu ý của bác sĩ",
  loi_dan: "Lời dặn",
  ngay_gio_ke_don: "Ngày giờ kê đơn",
  ngay_tai_kham: "Tái khám sau (ngày)",
};
const DIAGNOSIS_LABEL: Record<keyof HubRxDiagnosisLine, string> = {
  ma_chan_doan: "Mã ICD-10",
  ten_chan_doan: "Tên chẩn đoán",
  ket_luan: "Kết luận",
};
const DRUG_LABEL: Record<keyof HubRxDrugLine, string> = {
  ma_thuoc: "Mã thuốc",
  biet_duoc: "Biệt dược (hoạt chất chính)",
  ten_thuoc: "Tên thuốc (tên thương mại)",
  don_vi_tinh: "Đơn vị tính",
  so_luong: "Số lượng",
  cach_dung: "Cách dùng",
};

let lastKey = 0;
function newKey(): number {
  lastKey += 1;
  return lastKey;
}

function blankDiagnosis(): DiagnosisRow {
  return { key: newKey(), ma_chan_doan: "", ten_chan_doan: "", ket_luan: "", suggested: "" };
}

function blankDrug(): DrugRow {
  return {
    key: newKey(),
    ma_thuoc: "",
    biet_duoc: "",
    ten_thuoc: "",
    don_vi_tinh: "",
    so_luong: "",
    cach_dung: "",
  };
}

/** Now on the clinic's clock, whatever the zone of the browser (Vietnam has no summer time). */
function clinicNow(): string {
  return new Date(Date.now() + VIETNAM_OFFSET_MS).toISOString().slice(0, 19);
}

function blankForm(): RxForm {
  return {
    patient: null,
    ma_don_thuoc: "",
    ho_ten_benh_nhan: "",
    ngay_sinh_benh_nhan: "",
    gioi_tinh: 1,
    dia_chi: "",
    chan_doan: [blankDiagnosis()],
    hinh_thuc_dieu_tri: OUTPATIENT,
    thong_tin_don_thuoc: [blankDrug()],
    luu_y: "",
    loi_dan: "",
    ngay_gio_ke_don: clinicNow(),
    ngay_tai_kham: "",
  };
}

/** `1/2/1990`, `1-2-1990`, `01021990` and `1990-02-01` become `01/02/1990`; anything else is left to the check. */
function normalizeBirthDate(text: string): string {
  const value = text.trim();
  const iso = /^(\d{4})-(\d{2})-(\d{2})$/.exec(value);
  if (iso) return `${iso[3]}/${iso[2]}/${iso[1]}`;
  const parts =
    /^(\d{1,2})[/.\- ](\d{1,2})[/.\- ](\d{4})$/.exec(value) ?? /^(\d{2})(\d{2})(\d{4})$/.exec(value);
  if (!parts) return value;
  return `${(parts[1] ?? "").padStart(2, "0")}/${(parts[2] ?? "").padStart(2, "0")}/${parts[3]}`;
}

/** `datetime-local` value to `yyyy-mm-dd HH:MM:SS`; browsers leave the seconds out when they are 00. */
function toPortalTime(value: string): string {
  if (value === "") return "";
  const text = value.replace("T", " ");
  return text.length === 16 ? `${text}:00` : text.slice(0, 19);
}

function toPayload(form: RxForm): HubRxPayload {
  const followUp = form.ngay_tai_kham.trim();
  return {
    patient_id: form.patient?.id ?? null,
    loai_don_thuoc: "c",
    ma_don_thuoc: form.ma_don_thuoc.trim(),
    ho_ten_benh_nhan: form.ho_ten_benh_nhan.trim(),
    ngay_sinh_benh_nhan: normalizeBirthDate(form.ngay_sinh_benh_nhan),
    gioi_tinh: form.gioi_tinh,
    dia_chi: form.dia_chi.trim(),
    // Empty lines are sent too: the check answers by line number.
    chan_doan: form.chan_doan.map((line) => ({
      ma_chan_doan: line.ma_chan_doan.trim(),
      ten_chan_doan: line.ten_chan_doan.trim(),
      ket_luan: line.ket_luan.trim(),
    })),
    hinh_thuc_dieu_tri: form.hinh_thuc_dieu_tri,
    thong_tin_don_thuoc: form.thong_tin_don_thuoc.map((line) => ({
      ma_thuoc: line.ma_thuoc.trim(),
      biet_duoc: line.biet_duoc.trim(),
      ten_thuoc: line.ten_thuoc.trim(),
      don_vi_tinh: line.don_vi_tinh.trim(),
      // An empty box is 0, which the check refuses on this line.
      so_luong: Number(line.so_luong) || 0,
      cach_dung: line.cach_dung.trim(),
    })),
    luu_y: form.luu_y.trim(),
    loi_dan: form.loi_dan.trim(),
    ngay_gio_ke_don: toPortalTime(form.ngay_gio_ke_don),
    ...(followUp === "" ? {} : { ngay_tai_kham: Number(followUp) }),
  };
}

function fromPayload(payload: HubRxPayload): RxForm {
  return {
    patient: payload.patient_id ? { id: payload.patient_id, label: "Hồ sơ của đơn mẫu" } : null,
    ma_don_thuoc: payload.ma_don_thuoc,
    ho_ten_benh_nhan: payload.ho_ten_benh_nhan,
    ngay_sinh_benh_nhan: payload.ngay_sinh_benh_nhan,
    gioi_tinh: payload.gioi_tinh,
    dia_chi: payload.dia_chi,
    chan_doan: payload.chan_doan.map((line) => ({ ...line, key: newKey(), suggested: "" })),
    hinh_thuc_dieu_tri: payload.hinh_thuc_dieu_tri,
    thong_tin_don_thuoc: payload.thong_tin_don_thuoc.map((line) => ({
      ...line,
      key: newKey(),
      so_luong: String(line.so_luong),
    })),
    luu_y: payload.luu_y,
    loi_dan: payload.loi_dan,
    ngay_gio_ke_don: payload.ngay_gio_ke_don.trim().replace(" ", "T"),
    ngay_tai_kham: payload.ngay_tai_kham === undefined ? "" : String(payload.ngay_tai_kham),
  };
}

function treatmentLabel(code: number): string {
  return TREATMENTS.find((t) => t.code === code)?.label ?? `Mã ${code}`;
}

/** "25/12/2026 09:00", clinic time; also reads the portal's `yyyy-mm-dd HH:MM:SS`. */
function fullTime(value: string | null): string {
  if (!value) return "-";
  const iso = /^\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}$/.test(value)
    ? `${value.replace(" ", "T")}+07:00`
    : value;
  const day = formatDate(iso);
  return day === "-" ? day : `${day} ${formatDateTime(iso).slice(-5)}`;
}

function sameCode(a: string, b: string): boolean {
  return a.trim().toLowerCase() === b.trim().toLowerCase();
}

/* ------------------------------------------------------------------ Result of the check */

/** An error tied to the line itself (`key`), not to its number at the time of the check. */
type FormError = {
  path: string;
  list: ListName | null;
  key: number | null;
  field: string;
  message: string;
};

type Check = {
  /** Exactly what the server checked, and the only thing that may be sent. */
  payload: HubRxPayload;
  valid: boolean;
  /** The form changed since: the answer no longer counts. */
  stale: boolean;
  errors: FormError[];
};

/** Name of one box, shared by the errors and the controls (`data-rx`). */
function pathOf(field: string, list: ListName | null = null, key: number | null = null): string {
  return list !== null && key !== null ? `${list}:${key}:${field}` : (list ?? field);
}

/** `form` is the one that was checked: its lines give the numbers of the answer their keys. */
function toFormErrors(errors: readonly HubRxFieldError[], form: RxForm): FormError[] {
  return errors.map(({ field, message, list, row }) => {
    const key = list !== null && row !== null ? (form[list][row]?.key ?? null) : null;
    return { path: pathOf(field, list, key), list, key, field, message };
  });
}

function labelIn(labels: Record<string, string>, field: string): string {
  return Object.hasOwn(labels, field) ? (labels[field] ?? "") : "";
}

/** "Thuốc dòng 2 · Số lượng", with the line's number as it stands now. */
function errorPlace(error: FormError, form: RxForm): string {
  if (error.list === null) return labelIn(FIELD_LABEL, error.field) || "Đơn thuốc";
  const row = form[error.list].findIndex((line) => line.key === error.key);
  const labels = error.list === "chan_doan" ? DIAGNOSIS_LABEL : DRUG_LABEL;
  const line = row < 0 ? FIELD_LABEL[error.list] : `${FIELD_LABEL[error.list]} dòng ${row + 1}`;
  return [line, labelIn(labels, error.field)].filter(Boolean).join(" · ");
}

/* ------------------------------------------------------------------ State of the form */

/**
 * `lost`: our own server did not answer the send, so nobody here knows whether it went out.
 * `absent`: it was lost and the register does not have it.
 */
type Outcome = { code: string; status: HubRxStatus | "lost" | "absent"; message: string | null };

type Work = "sample" | "validate" | "submit" | "recheck";
type Question = "sample" | "reset" | "submit" | "patient";

/** After these the form is closed: the prescription went out, or may have. */
const CLOSING: readonly Outcome["status"][] = ["submitted", "sending", "unknown_outcome", "lost"];

/** A refusal (4xx) was answered before anything left; no answer, a timeout or a server failure proves nothing. */
function mayHaveBeenSent(e: unknown): boolean {
  if (!(e instanceof ApiError)) return true;
  return e.status === 0 || e.status === 408 || e.status >= 500;
}

/** Kept above the tabs, so reading the register does not lose what is typed. */
function useCompose(ledger: LoadState<HubList<HubRxRecord>>) {
  const { push } = useToast();
  const [form, setForm] = useState(blankForm);
  const [filled, setFilled] = useState(false);
  const [isSample, setIsSample] = useState(false);
  const [check, setCheck] = useState<Check | null>(null);
  const [outcome, setOutcome] = useState<Outcome | null>(null);
  const [failure, setFailure] = useState<{ work: Work; message: string } | null>(null);
  const [busy, setBusy] = useState<Work | null>(null);
  const [question, setQuestion] = useState<Question | null>(null);
  // Set at once, unlike `busy`: the second click of a double click comes before the next render.
  const running = useRef(false);

  const closed = outcome !== null && CLOSING.includes(outcome.status);
  const code = form.ma_don_thuoc.trim();
  const earlier =
    outcome === null && code !== ""
      ? ledger.data?.items.find((r) => r.status !== "rejected" && sameCode(r.code, code))
      : undefined;
  const canSubmit =
    check !== null && check.valid && !check.stale && busy === null && !closed && !earlier;

  const closeQuestion = useCallback(() => {
    if (!running.current) setQuestion(null);
  }, []);

  async function run(work: Work, action: () => Promise<void>): Promise<void> {
    if (running.current) return;
    running.current = true;
    setBusy(work);
    setFailure(null);
    try {
      await action();
    } catch (e: unknown) {
      setFailure({ work, message: errorMessage(e) });
    } finally {
      running.current = false;
      setBusy(null);
    }
  }

  /** Every change by hand goes through here: the last check stops counting and the touched boxes lose their error. */
  function edit(change: (current: RxForm) => RxForm, touched: (error: FormError) => boolean): void {
    setForm(change);
    setFilled(true);
    setCheck(
      (current) =>
        current && {
          ...current,
          stale: true,
          errors: current.errors.filter((error) => !touched(error)),
        },
    );
  }

  function setField<K extends keyof RxForm>(field: K, value: RxForm[K]): void {
    edit(
      (current) => ({ ...current, [field]: value }),
      (error) => error.path === field,
    );
  }

  function editDiagnosis(key: number, patch: Partial<Omit<DiagnosisRow, "key">>): void {
    edit(
      (current) => ({
        ...current,
        chan_doan: current.chan_doan.map((line) => (line.key === key ? { ...line, ...patch } : line)),
      }),
      (error) => error.list === "chan_doan" && error.key === key && error.field in patch,
    );
  }

  function editDrug(key: number, patch: Partial<Omit<DrugRow, "key">>): void {
    edit(
      (current) => ({
        ...current,
        thong_tin_don_thuoc: current.thong_tin_don_thuoc.map((line) =>
          line.key === key ? { ...line, ...patch } : line,
        ),
      }),
      (error) => error.list === "thong_tin_don_thuoc" && error.key === key && error.field in patch,
    );
  }

  function pickDiagnosis(line: DiagnosisRow, picked: HubRxDiagnosis): void {
    const own = line.ket_luan.trim();
    const replace = own === "" || own === line.suggested.trim();
    editDiagnosis(line.key, {
      ma_chan_doan: picked.code,
      ten_chan_doan: picked.name,
      ...(replace ? { ket_luan: picked.conclusion, suggested: picked.conclusion } : {}),
    });
  }

  function addLine(list: ListName): void {
    edit(
      (current) =>
        list === "chan_doan"
          ? { ...current, chan_doan: [...current.chan_doan, blankDiagnosis()] }
          : { ...current, thong_tin_don_thuoc: [...current.thong_tin_don_thuoc, blankDrug()] },
      (error) => error.path === list,
    );
  }

  function removeLine(list: ListName, key: number): void {
    edit(
      (current) =>
        list === "chan_doan"
          ? { ...current, chan_doan: current.chan_doan.filter((line) => line.key !== key) }
          : {
              ...current,
              thong_tin_don_thuoc: current.thong_tin_don_thuoc.filter((line) => line.key !== key),
            },
      (error) => error.path === list || (error.list === list && error.key === key),
    );
  }

  function linkPatient(patient: PatientRow): void {
    edit(
      (current) => ({
        ...current,
        patient: { id: patient.id, label: `${patient.full_name} · ${patient.code}` },
        ho_ten_benh_nhan: patient.full_name,
        // Also when the record has none: the values typed before may be another person's.
        ngay_sinh_benh_nhan: normalizeBirthDate(patient.birth_date ?? ""),
        gioi_tinh: CRM_GENDER[patient.gender],
        dia_chi: current.patient && current.patient.id !== patient.id ? "" : current.dia_chi,
      }),
      (error) =>
        ["patient_id", "ho_ten_benh_nhan", "ngay_sinh_benh_nhan", "gioi_tinh"].includes(error.path),
    );
    setQuestion(null);
  }

  function unlinkPatient(): void {
    edit(
      (current) => ({ ...current, patient: null }),
      (error) => error.path === "patient_id",
    );
  }

  /** Only how the date is written: `toPayload` writes it the same way, so the check still counts. */
  function tidyBirthDate(): void {
    setForm((current) => ({
      ...current,
      ngay_sinh_benh_nhan: normalizeBirthDate(current.ngay_sinh_benh_nhan),
    }));
  }

  function replaceForm(next: RxForm, sample: boolean): void {
    setForm(next);
    setFilled(sample);
    setIsSample(sample);
    setCheck(null);
    setOutcome(null);
    setFailure(null);
  }

  function reset(): void {
    if (running.current) return;
    setQuestion(null);
    replaceForm(blankForm(), false);
  }

  function loadSample(): Promise<void> {
    setQuestion(null);
    return run("sample", async () => replaceForm(fromPayload(await hubRxSample()), true));
  }

  function validate(): Promise<void> {
    const checked = form;
    const payload = toPayload(checked);
    return run("validate", async () => {
      setCheck(null);
      const result = await hubRxValidate(payload);
      setCheck({
        payload,
        valid: result.valid && result.errors.length === 0,
        stale: false,
        errors: toFormErrors(result.errors, checked),
      });
    });
  }

  function settle(record: HubRxRecord): void {
    setOutcome({ code: record.code, status: record.status, message: record.portal_message });
  }

  function submit(): Promise<void> {
    if (!canSubmit || check === null) return Promise.resolve();
    const { payload } = check;
    return run("submit", async () => {
      setOutcome(null);
      try {
        const record = await hubRxSubmit(payload);
        settle(record);
        if (record.status === "submitted") push("success", `Đã gửi đơn ${record.code}`);
      } catch (e: unknown) {
        if (!mayHaveBeenSent(e)) throw e;
        setOutcome({ code: payload.ma_don_thuoc, status: "lost", message: errorMessage(e) });
      } finally {
        // One check allows one send. The code stays in the form whatever the answer.
        setCheck(null);
        setQuestion(null);
        ledger.reload();
      }
    });
  }

  /** Look the code up in the register after a send that got no answer; it never sends. */
  function recheck(): Promise<void> {
    if (outcome === null) return Promise.resolve();
    const lost = outcome;
    return run("recheck", async () => {
      const list = await hubRxList();
      ledger.setData(list);
      const found = list.items.find((r) => sameCode(r.code, lost.code));
      if (found) settle(found);
      else setOutcome({ ...lost, status: "absent" });
    });
  }

  function errorAt(path: string): string | undefined {
    const messages = check?.errors.filter((e) => e.path === path).map((e) => e.message) ?? [];
    return messages.length === 0 ? undefined : messages.join(" ");
  }

  return {
    form,
    filled,
    isSample,
    check,
    outcome,
    failure,
    busy,
    question,
    closed,
    earlier,
    canSubmit,
    setQuestion,
    closeQuestion,
    setField,
    editDiagnosis,
    editDrug,
    pickDiagnosis,
    addLine,
    removeLine,
    linkPatient,
    unlinkPatient,
    tidyBirthDate,
    reset,
    loadSample,
    validate,
    submit,
    recheck,
    errorAt,
  };
}

type Compose = ReturnType<typeof useCompose>;

/* ------------------------------------------------------------------ Screen */

export function HubPrescriptionsView() {
  const [tab, setTab] = useState("compose");
  const ledger = useLoad(hubRxList);
  const rx = useCompose(ledger);
  const unknown = ledger.data?.items.filter((r) => r.status === "unknown_outcome").length ?? 0;
  const openLedger = () => setTab("ledger");
  return (
    <>
      {unknown > 0 && (
        <div className="mb-4">
          <Notice
            tone="warn"
            action={
              tab === "ledger" ? undefined : (
                <Button variant="secondary" onClick={openLedger}>
                  Xem sổ đơn
                </Button>
              )
            }
          >
            <strong>{unknown} đơn chưa rõ kết quả.</strong> Cổng chưa trả lời. Tra mã đơn trên Cổng Đơn
            thuốc Quốc gia, không gửi lại.
          </Notice>
        </div>
      )}
      <Tabs
        label="Đơn thuốc Quốc gia"
        idPrefix="hub-rx"
        items={TABS}
        value={tab}
        onChange={setTab}
        segmentedOnPhone
      />
      <TabPanel idPrefix="hub-rx" id="compose" value={tab}>
        <ComposePanel rx={rx} onOpenLedger={openLedger} />
      </TabPanel>
      <TabPanel idPrefix="hub-rx" id="ledger" value={tab}>
        <LedgerPanel ledger={ledger} />
      </TabPanel>
    </>
  );
}

/* ------------------------------------------------------------------ Compose */

function ComposePanel({ rx, onOpenLedger }: { rx: Compose; onOpenLedger: () => void }) {
  const { form, busy, closed, check, setField, errorAt } = rx;
  const boxes = useRef<HTMLDivElement>(null);

  function goTo(path: string): void {
    const box = [...(boxes.current?.querySelectorAll<HTMLElement>("[data-rx]") ?? [])].find(
      (el) => el.dataset.rx === path,
    );
    box?.focus();
  }

  return (
    <div className="space-y-4">
      <Card
        title="Kê đơn thuốc"
        subtitle="Điền đơn, bấm kiểm tra, rồi gửi lên Cổng Đơn thuốc Quốc gia."
        aside={
          <div className="flex flex-wrap gap-2">
            <Button
              variant="secondary"
              disabled={busy !== null || closed}
              onClick={() => (rx.filled ? rx.setQuestion("sample") : void rx.loadSample())}
            >
              {busy === "sample" ? "Đang nạp…" : "Nạp đơn mẫu"}
            </Button>
            <Button
              variant="secondary"
              disabled={busy !== null || closed || !rx.filled}
              onClick={() => rx.setQuestion("reset")}
            >
              Xóa hết, kê lại
            </Button>
          </div>
        }
      >
        <p className="text-small text-ink-soft">
          “Nạp đơn mẫu” điền một đơn giả để thử màn hình, không phải người bệnh thật.
        </p>
        {rx.isSample && (
          <div className="mt-3">
            <Notice tone="warn">
              <strong>Đang dùng đơn mẫu.</strong> Dữ liệu là giả, chỉ để thử. Bấm “Xóa hết, kê lại” trước
              khi kê đơn thật.
            </Notice>
          </div>
        )}
        {rx.failure?.work === "sample" && (
          <div className="mt-3">
            <RetryNotice message={rx.failure.message} onRetry={() => void rx.loadSample()} />
          </div>
        )}
      </Card>

      {rx.outcome && <OutcomePanel rx={rx} outcome={rx.outcome} onOpenLedger={onOpenLedger} />}

      <div ref={boxes}>
        <fieldset disabled={busy !== null || closed} className="min-w-0 space-y-4">
          <legend className="sr-only">Nội dung đơn thuốc</legend>
          <Card title="Thông tin đơn">
            <div className="grid grid-cols-1 gap-x-3 sm:grid-cols-2">
              <TextBox
                path="ma_don_thuoc"
                label={FIELD_LABEL.ma_don_thuoc}
                hint="14 ký tự: 5 ký tự mã cơ sở, 7 chữ hoặc số, rồi “-c”. Mỗi mã chỉ gửi một lần."
                error={errorAt("ma_don_thuoc")}
                value={form.ma_don_thuoc}
                onChange={(value) => setField("ma_don_thuoc", value)}
                required
              />
              <Field label={FIELD_LABEL.loai_don_thuoc} error={errorAt("loai_don_thuoc")}>
                {(control) => (
                  <input
                    {...control}
                    data-rx="loai_don_thuoc"
                    readOnly
                    value="c · Đơn thuốc cơ bản"
                    className={FIELD_CONTROL_CLASS}
                  />
                )}
              </Field>
              <Field
                label={FIELD_LABEL.ngay_gio_ke_don}
                hint="Giờ Việt Nam"
                error={errorAt("ngay_gio_ke_don")}
                required
              >
                {(control) => (
                  <div className="flex gap-2">
                    <input
                      {...control}
                      data-rx="ngay_gio_ke_don"
                      type="datetime-local"
                      step={1}
                      value={form.ngay_gio_ke_don}
                      onChange={(e) => setField("ngay_gio_ke_don", e.target.value)}
                      className={cx(FIELD_CONTROL_CLASS, "min-w-0")}
                    />
                    <Button
                      variant="secondary"
                      onClick={() => setField("ngay_gio_ke_don", clinicNow())}
                    >
                      Bây giờ
                    </Button>
                  </div>
                )}
              </Field>
              <Field
                label={FIELD_LABEL.hinh_thuc_dieu_tri}
                error={errorAt("hinh_thuc_dieu_tri")}
                required
              >
                {(control) => (
                  <select
                    {...control}
                    data-rx="hinh_thuc_dieu_tri"
                    value={form.hinh_thuc_dieu_tri}
                    onChange={(e) => setField("hinh_thuc_dieu_tri", Number(e.target.value))}
                    className={FIELD_CONTROL_CLASS}
                  >
                    {!TREATMENTS.some((t) => t.code === form.hinh_thuc_dieu_tri) && (
                      <option value={form.hinh_thuc_dieu_tri}>
                        {treatmentLabel(form.hinh_thuc_dieu_tri)}
                      </option>
                    )}
                    {TREATMENTS.map((t) => (
                      <option key={t.code} value={t.code}>
                        {t.label}
                      </option>
                    ))}
                  </select>
                )}
              </Field>
            </div>
          </Card>

          <PatientCard rx={rx} />
          <DiagnosisCard rx={rx} />
          <DrugCard rx={rx} />

          <Card title="Dặn dò và tái khám">
            <div className="grid grid-cols-1 gap-x-3 sm:grid-cols-2">
              <TextBox
                path="loi_dan"
                label={FIELD_LABEL.loi_dan}
                error={errorAt("loi_dan")}
                value={form.loi_dan}
                onChange={(value) => setField("loi_dan", value)}
                multiline
              />
              <TextBox
                path="luu_y"
                label={FIELD_LABEL.luu_y}
                error={errorAt("luu_y")}
                value={form.luu_y}
                onChange={(value) => setField("luu_y", value)}
                multiline
              />
              <TextBox
                path="ngay_tai_kham"
                label={FIELD_LABEL.ngay_tai_kham}
                hint="Số ngày tính từ ngày kê đơn. Để trống nếu không hẹn."
                error={errorAt("ngay_tai_kham")}
                value={form.ngay_tai_kham}
                onChange={(value) => setField("ngay_tai_kham", value.replace(/\D/g, ""))}
                inputMode="numeric"
              />
            </div>
          </Card>
        </fieldset>
      </div>

      {!closed && (
        <Card title="Kiểm tra và gửi">
          <div className="space-y-3">
            {check && <CheckSummary check={check} form={form} onGoTo={goTo} />}
            {rx.failure?.work === "validate" && (
              <RetryNotice message={rx.failure.message} onRetry={() => void rx.validate()} />
            )}
            {rx.failure?.work === "submit" && (
              <Notice tone="error">
                Chưa gửi được: {rx.failure.message} Mã đơn vẫn giữ nguyên. Kiểm tra lại đơn trước khi gửi.
              </Notice>
            )}
            {rx.earlier && (
              <Notice
                tone="warn"
                action={
                  <Button variant="secondary" onClick={onOpenLedger}>
                    Xem sổ đơn
                  </Button>
                }
              >
                Mã đơn {rx.earlier.code} đã có trong sổ ({STATUS[rx.earlier.status].label.toLowerCase()}),
                không gửi lại được.
              </Notice>
            )}
            <div className="flex flex-col gap-2 sm:flex-row sm:flex-wrap sm:items-center">
              <Button
                variant={rx.canSubmit ? "secondary" : "primary"}
                disabled={busy !== null}
                onClick={() => void rx.validate()}
              >
                {busy === "validate" ? "Đang kiểm tra…" : "Kiểm tra hợp đồng QĐ 808"}
              </Button>
              <Button
                variant={rx.canSubmit ? "primary" : "secondary"}
                disabled={!rx.canSubmit}
                onClick={() => rx.setQuestion("submit")}
              >
                {busy === "submit" ? "Đang gửi…" : "Gửi cổng Đơn thuốc QG"}
              </Button>
              {!rx.canSubmit && busy === null && !rx.earlier && (
                <p className="text-small text-ink-soft">Kiểm tra đạt thì mới gửi được.</p>
              )}
            </div>
          </div>
        </Card>
      )}

      <Questions rx={rx} />
    </div>
  );
}

/** One text box of the form, with its error and the name the summary jumps to. */
function TextBox({
  path,
  label,
  hint,
  error,
  value,
  onChange,
  onBlur,
  required = false,
  multiline = false,
  className,
  placeholder,
  inputMode,
  maxLength,
}: {
  path: string;
  label: string;
  hint?: string;
  error: string | undefined;
  value: string;
  onChange: (value: string) => void;
  onBlur?: () => void;
  required?: boolean;
  multiline?: boolean;
  className?: string;
  placeholder?: string;
  inputMode?: "numeric" | "text";
  maxLength?: number;
}) {
  return (
    <Field label={label} hint={hint} error={error} required={required} className={className}>
      {(control) =>
        multiline ? (
          <textarea
            {...control}
            data-rx={path}
            rows={3}
            value={value}
            placeholder={placeholder}
            onChange={(e) => onChange(e.target.value)}
            className={FIELD_CONTROL_CLASS}
          />
        ) : (
          <input
            {...control}
            data-rx={path}
            type="text"
            autoComplete="off"
            value={value}
            placeholder={placeholder}
            inputMode={inputMode}
            maxLength={maxLength}
            onChange={(e) => onChange(e.target.value)}
            onBlur={onBlur}
            className={FIELD_CONTROL_CLASS}
          />
        )
      }
    </Field>
  );
}

function PatientCard({ rx }: { rx: Compose }) {
  const { form, setField, errorAt } = rx;
  const linkError = errorAt("patient_id");
  return (
    <Card title="Người bệnh">
      <div className="mb-3.5">
        <div className="flex flex-wrap items-center gap-x-3 gap-y-2 rounded-tile border border-line bg-tile/40 px-3 py-2">
          <p className="min-w-0 flex-1 text-body text-ink">
            <span className="text-ink-soft">Hồ sơ CRM: </span>
            {form.patient ? form.patient.label : "chưa gắn (không bắt buộc)"}
          </p>
          {form.patient && (
            <Button variant="quiet" className="px-2" onClick={rx.unlinkPatient}>
              Bỏ gắn
            </Button>
          )}
          <Button
            variant="secondary"
            data-rx="patient_id"
            aria-invalid={linkError === undefined ? undefined : true}
            onClick={() => rx.setQuestion("patient")}
          >
            {form.patient ? "Đổi hồ sơ" : "Chọn hồ sơ"}
          </Button>
        </div>
        {linkError !== undefined && (
          <p role="alert" className="mt-1 text-label text-danger">
            {linkError}
          </p>
        )}
      </div>
      <div className="grid grid-cols-1 gap-x-3 sm:grid-cols-2 xl:grid-cols-[minmax(0,2fr)_minmax(0,1fr)_minmax(0,1fr)]">
        <TextBox
          path="ho_ten_benh_nhan"
          label={FIELD_LABEL.ho_ten_benh_nhan}
          error={errorAt("ho_ten_benh_nhan")}
          value={form.ho_ten_benh_nhan}
          onChange={(value) => setField("ho_ten_benh_nhan", value)}
          className="sm:col-span-2 xl:col-span-1"
          required
        />
        <TextBox
          path="ngay_sinh_benh_nhan"
          label={FIELD_LABEL.ngay_sinh_benh_nhan}
          placeholder="dd/mm/yyyy"
          error={errorAt("ngay_sinh_benh_nhan")}
          value={form.ngay_sinh_benh_nhan}
          onChange={(value) => setField("ngay_sinh_benh_nhan", value)}
          onBlur={rx.tidyBirthDate}
          required
        />
        <Field label={FIELD_LABEL.gioi_tinh} error={errorAt("gioi_tinh")} required>
          {(control) => (
            <select
              {...control}
              data-rx="gioi_tinh"
              value={form.gioi_tinh}
              onChange={(e) => {
                const next = GENDER_CODES.find((c) => String(c) === e.target.value);
                if (next !== undefined) setField("gioi_tinh", next);
              }}
              className={FIELD_CONTROL_CLASS}
            >
              {GENDER_CODES.map((c) => (
                <option key={c} value={c}>
                  {GENDER_LABEL[c]}
                </option>
              ))}
            </select>
          )}
        </Field>
      </div>
      <TextBox
        path="dia_chi"
        label={FIELD_LABEL.dia_chi}
        error={errorAt("dia_chi")}
        value={form.dia_chi}
        onChange={(value) => setField("dia_chi", value)}
        required
      />
    </Card>
  );
}

/** Frame of one line of a list: its number, its "remove" button and its boxes. */
function LineBox({
  name,
  number,
  onRemove,
  children,
}: {
  name: string;
  number: number;
  onRemove: () => void;
  children: ReactNode;
}) {
  return (
    <div
      role="group"
      aria-label={`${name} dòng ${number}`}
      className="rounded-tile border border-line px-3 pt-2"
    >
      <div className="mb-2 flex items-center justify-between gap-3">
        <h3 className="text-small font-semibold text-heading">
          {name} dòng {number}
        </h3>
        <Button
          variant="danger"
          aria-label={`Xóa ${name.toLowerCase()} dòng ${number}`}
          onClick={onRemove}
        >
          Xóa dòng
        </Button>
      </div>
      {children}
    </div>
  );
}

/** What is wrong with the list as a whole (usually: it is empty). */
function ListProblem({ rx, list }: { rx: Compose; list: ListName }) {
  const error = rx.errorAt(list);
  return (
    <>
      {rx.form[list].length === 0 && (
        <p className="py-4 text-center text-body text-ink-soft">
          {list === "chan_doan" ? "Chưa có chẩn đoán nào." : "Chưa có thuốc nào."}
        </p>
      )}
      {error !== undefined && (
        <p role="alert" className="text-label text-danger">
          {error}
        </p>
      )}
    </>
  );
}

function DiagnosisCard({ rx }: { rx: Compose }) {
  return (
    <Card title="Chẩn đoán" subtitle="Tìm theo mã hoặc tên bệnh ICD-10, chọn để tự điền.">
      <div className="space-y-3">
        {rx.form.chan_doan.map((line, i) => {
          const at = (field: keyof HubRxDiagnosisLine) => pathOf(field, "chan_doan", line.key);
          return (
            <LineBox
              key={line.key}
              name="Chẩn đoán"
              number={i + 1}
              onRemove={() => rx.removeLine("chan_doan", line.key)}
            >
              <DiagnosisSearch onPick={(picked) => rx.pickDiagnosis(line, picked)} />
              <div className="grid grid-cols-1 gap-x-3 sm:grid-cols-[minmax(0,1fr)_minmax(0,3fr)]">
                <TextBox
                  path={at("ma_chan_doan")}
                  label={DIAGNOSIS_LABEL.ma_chan_doan}
                  error={rx.errorAt(at("ma_chan_doan"))}
                  value={line.ma_chan_doan}
                  onChange={(value) => rx.editDiagnosis(line.key, { ma_chan_doan: value })}
                  required
                />
                <TextBox
                  path={at("ten_chan_doan")}
                  label={DIAGNOSIS_LABEL.ten_chan_doan}
                  error={rx.errorAt(at("ten_chan_doan"))}
                  value={line.ten_chan_doan}
                  onChange={(value) => rx.editDiagnosis(line.key, { ten_chan_doan: value })}
                  required
                />
              </div>
              <TextBox
                path={at("ket_luan")}
                label={DIAGNOSIS_LABEL.ket_luan}
                hint="Gợi ý lấy từ danh mục, bác sĩ xem và sửa lại nếu cần."
                error={rx.errorAt(at("ket_luan"))}
                value={line.ket_luan}
                onChange={(value) => rx.editDiagnosis(line.key, { ket_luan: value })}
              />
            </LineBox>
          );
        })}
        <ListProblem rx={rx} list="chan_doan" />
        <Button variant="secondary" data-rx="chan_doan" onClick={() => rx.addLine("chan_doan")}>
          + Thêm chẩn đoán
        </Button>
      </div>
    </Card>
  );
}

/** ICD-10 search box. An answer is shown only for the words now in the box, so a late one never appears. */
function DiagnosisSearch({ onPick }: { onPick: (picked: HubRxDiagnosis) => void }) {
  const listId = useId();
  const [term, setTerm] = useState("");
  const [open, setOpen] = useState(false);
  const [active, setActive] = useState(0);
  const [attempt, setAttempt] = useState(0);
  const [answer, setAnswer] = useState<{
    q: string;
    items: HubRxDiagnosis[];
    error: string;
  } | null>(null);
  const q = term.trim();

  useEffect(() => {
    if (q === "") return;
    let live = true;
    const timer = setTimeout(() => {
      hubRxDiagnoses(q).then(
        (list) => {
          if (!live) return;
          setAnswer({ q, items: list.items, error: "" });
          setActive(0);
        },
        (e: unknown) => {
          if (live) setAnswer({ q, items: [], error: errorMessage(e) });
        },
      );
    }, SEARCH_DELAY_MS);
    return () => {
      live = false;
      clearTimeout(timer);
    };
  }, [q, attempt]);

  const current = answer?.q === q ? answer : null;
  const items = current?.items ?? [];
  const shown = open && q !== "";
  const optionId = (index: number) => `${listId}-${index}`;

  function pick(item: HubRxDiagnosis): void {
    onPick(item);
    setTerm("");
    setOpen(false);
  }

  function onKeyDown(e: KeyboardEvent<HTMLInputElement>): void {
    // Enter that only ends a Vietnamese word being typed is not a choice.
    if (e.nativeEvent.isComposing || !shown) return;
    if (e.key === "Escape") {
      setOpen(false);
      return;
    }
    if (items.length === 0) return;
    if (e.key === "Enter") {
      e.preventDefault();
      const item = items[active];
      if (item) pick(item);
      return;
    }
    if (e.key !== "ArrowDown" && e.key !== "ArrowUp") return;
    e.preventDefault();
    const step = e.key === "ArrowDown" ? 1 : -1;
    const next = (active + step + items.length) % items.length;
    setActive(next);
    document.getElementById(optionId(next))?.scrollIntoView({ block: "nearest" });
  }

  return (
    <div className="relative">
      <Field label="Tìm bệnh ICD-10">
        {(control) => (
          <input
            {...control}
            type="search"
            role="combobox"
            autoComplete="off"
            aria-autocomplete="list"
            aria-expanded={shown && items.length > 0}
            aria-controls={shown && items.length > 0 ? listId : undefined}
            aria-activedescendant={shown && items.length > 0 ? optionId(active) : undefined}
            value={term}
            placeholder="Ví dụ: L70 hoặc trứng cá"
            onChange={(e) => {
              setTerm(e.target.value);
              setOpen(true);
            }}
            onFocus={() => setOpen(true)}
            onBlur={() => setOpen(false)}
            onKeyDown={onKeyDown}
            className={FIELD_CONTROL_CLASS}
          />
        )}
      </Field>
      {shown && (
        <div
          // Keep the focus in the box: losing it closes this panel before the click lands.
          onMouseDown={(e) => e.preventDefault()}
          className="absolute inset-x-0 top-full z-20 -mt-2.5 max-h-64 overflow-y-auto rounded-tile border border-line bg-surface shadow-pop"
        >
          {current === null && (
            <p role="status" className="px-3 py-3 text-body text-ink-soft">
              Đang tìm…
            </p>
          )}
          {current !== null && current.error !== "" && (
            <div className="p-2">
              <RetryNotice
                message={current.error}
                onRetry={() => {
                  setAnswer(null);
                  setAttempt((n) => n + 1);
                }}
              />
            </div>
          )}
          {current !== null && current.error === "" && items.length === 0 && (
            <p role="status" className="px-3 py-3 text-body text-ink-soft">
              Không thấy bệnh nào khớp. Thử từ khác hoặc tự điền mã và tên.
            </p>
          )}
          {items.length > 0 && (
            <ul id={listId} role="listbox" aria-label="Kết quả ICD-10">
              {items.map((item, i) => (
                <li
                  key={item.code}
                  id={optionId(i)}
                  role="option"
                  aria-selected={i === active}
                  onClick={() => pick(item)}
                  onMouseEnter={() => setActive(i)}
                  className={cx(
                    "flex min-h-11 cursor-pointer items-center gap-2 px-3 py-2 text-body text-ink",
                    i === active && "bg-tile",
                  )}
                >
                  <span className="shrink-0 font-semibold">{item.code}</span>
                  <span className="min-w-0">{item.name}</span>
                </li>
              ))}
            </ul>
          )}
        </div>
      )}
    </div>
  );
}

function DrugCard({ rx }: { rx: Compose }) {
  return (
    <Card title="Thuốc" subtitle="Mỗi thuốc một dòng, đúng như trên đơn.">
      <div className="space-y-3">
        {rx.form.thong_tin_don_thuoc.map((line, i) => {
          const at = (field: keyof HubRxDrugLine) =>
            pathOf(field, "thong_tin_don_thuoc", line.key);
          const quantityError = rx.errorAt(at("so_luong"));
          return (
            <LineBox
              key={line.key}
              name="Thuốc"
              number={i + 1}
              onRemove={() => rx.removeLine("thong_tin_don_thuoc", line.key)}
            >
              <div className="grid grid-cols-1 gap-x-3 sm:grid-cols-2 xl:grid-cols-3">
                <TextBox
                  path={at("ma_thuoc")}
                  label={DRUG_LABEL.ma_thuoc}
                  hint={`Tối đa ${MAX_DRUG_CODE} ký tự`}
                  error={rx.errorAt(at("ma_thuoc"))}
                  value={line.ma_thuoc}
                  maxLength={MAX_DRUG_CODE}
                  onChange={(value) => rx.editDrug(line.key, { ma_thuoc: value })}
                  required
                />
                <TextBox
                  path={at("ten_thuoc")}
                  label={DRUG_LABEL.ten_thuoc}
                  error={rx.errorAt(at("ten_thuoc"))}
                  value={line.ten_thuoc}
                  onChange={(value) => rx.editDrug(line.key, { ten_thuoc: value })}
                  required
                />
                <TextBox
                  path={at("biet_duoc")}
                  label={DRUG_LABEL.biet_duoc}
                  error={rx.errorAt(at("biet_duoc"))}
                  value={line.biet_duoc}
                  onChange={(value) => rx.editDrug(line.key, { biet_duoc: value })}
                  required
                />
                <Field label={DRUG_LABEL.so_luong} error={quantityError} required>
                  {(control) => (
                    <input
                      {...control}
                      data-rx={at("so_luong")}
                      type="number"
                      min={0}
                      step="any"
                      value={line.so_luong}
                      onChange={(e) => rx.editDrug(line.key, { so_luong: e.target.value })}
                      // Scrolling the page over a focused number box would change the quantity.
                      onWheel={(e) => e.currentTarget.blur()}
                      className={FIELD_CONTROL_CLASS}
                    />
                  )}
                </Field>
                <TextBox
                  path={at("don_vi_tinh")}
                  label={DRUG_LABEL.don_vi_tinh}
                  placeholder="Viên, tuýp, lọ…"
                  error={rx.errorAt(at("don_vi_tinh"))}
                  value={line.don_vi_tinh}
                  onChange={(value) => rx.editDrug(line.key, { don_vi_tinh: value })}
                  required
                />
                <TextBox
                  path={at("cach_dung")}
                  label={DRUG_LABEL.cach_dung}
                  placeholder="Đường dùng, liều, thời gian"
                  error={rx.errorAt(at("cach_dung"))}
                  value={line.cach_dung}
                  onChange={(value) => rx.editDrug(line.key, { cach_dung: value })}
                  required
                />
              </div>
            </LineBox>
          );
        })}
        <ListProblem rx={rx} list="thong_tin_don_thuoc" />
        <Button
          variant="secondary"
          data-rx="thong_tin_don_thuoc"
          onClick={() => rx.addLine("thong_tin_don_thuoc")}
        >
          + Thêm thuốc
        </Button>
      </div>
    </Card>
  );
}

/* ------------------------------------------------------------------ Check, send, outcome */

/** Every error of the last check, also those that belong to no box of the form. */
function CheckSummary({
  check,
  form,
  onGoTo,
}: {
  check: Check;
  form: RxForm;
  onGoTo: (path: string) => void;
}) {
  const box = useRef<HTMLDivElement>(null);
  // A new refusal takes the focus; editing afterwards must not.
  const refused = !check.valid && !check.stale;
  useEffect(() => {
    if (refused) box.current?.focus();
  }, [refused, check.payload]);

  if (check.valid && !check.stale) {
    return <Notice tone="success">Đơn đạt kiểm tra QĐ 808. Có thể gửi lên cổng.</Notice>;
  }
  return (
    <div className="space-y-3">
      {check.stale && (
        <Notice tone="warn">
          Đơn đã sửa sau lần kiểm tra trước nên kết quả đó hết hiệu lực. Bấm kiểm tra lại trước khi gửi.
        </Notice>
      )}
      {(refused || check.errors.length > 0) && (
        <div
          ref={box}
          tabIndex={-1}
          role={refused ? "alert" : undefined}
          className="rounded-tile border border-danger-line bg-danger-soft px-3 py-2 text-small text-danger outline-none"
        >
          <p className="font-semibold">
            {check.errors.length === 0
              ? "Đơn chưa đạt kiểm tra QĐ 808, máy chủ không nói rõ lỗi."
              : check.stale
                ? `Còn ${check.errors.length} lỗi của lần kiểm tra trước chưa sửa`
                : `Đơn có ${check.errors.length} lỗi cần sửa`}
          </p>
          {check.errors.length > 0 && (
            <ul className="mt-1 list-disc space-y-1 pl-5">
              {check.errors.map((error, i) => (
                <li key={`${error.path}-${i}`}>
                  <button
                    type="button"
                    onClick={() => onGoTo(error.path)}
                    className="text-left hover:underline"
                  >
                    <strong>{errorPlace(error, form)}:</strong> {error.message}
                  </button>
                </li>
              ))}
            </ul>
          )}
        </div>
      )}
    </div>
  );
}

/** What became of the last send. There is no "send again" here on purpose. */
function OutcomePanel({
  rx,
  outcome,
  onOpenLedger,
}: {
  rx: Compose;
  outcome: Outcome;
  onOpenLedger: () => void;
}) {
  const { code, status, message } = outcome;
  const ledgerButton = (
    <Button variant="secondary" onClick={onOpenLedger}>
      Xem sổ đơn
    </Button>
  );
  if (status === "rejected") {
    return (
      <Notice tone="error" action={ledgerButton}>
        <strong>Cổng từ chối đơn {code}.</strong> {message ?? "Cổng không nêu lý do."} Mã đơn vẫn giữ
        nguyên. Sửa đơn rồi kiểm tra lại.
      </Notice>
    );
  }
  if (status === "absent") {
    return (
      <Notice tone="warn" action={ledgerButton}>
        <strong>Sổ CRM chưa có đơn {code}.</strong> Tra mã đơn này trên Cổng Đơn thuốc Quốc gia. Chỉ khi cổng
        cũng không có thì mới kiểm tra và gửi đơn.
      </Notice>
    );
  }
  const newButton = (
    <Button disabled={rx.busy !== null} onClick={rx.reset}>
      Kê đơn mới
    </Button>
  );
  if (status === "submitted") {
    return (
      <Notice
        tone="success"
        action={
          <div className="flex flex-wrap gap-2">
            {ledgerButton}
            {newButton}
          </div>
        }
      >
        <strong>Đã gửi đơn {code} lên Cổng Đơn thuốc Quốc gia.</strong> {message}
      </Notice>
    );
  }
  const title = {
    unknown_outcome: "Cổng chưa trả lời, chưa rõ đơn đã được nhận hay chưa",
    sending: "Đơn đang được gửi, chưa có kết quả",
    lost: "Mất kết nối khi đang gửi, chưa rõ đơn đã đi hay chưa",
  }[status];
  return (
    <div
      role="alert"
      className="rounded-card border-2 border-warning bg-warning-soft p-4 text-warning sm:p-5"
    >
      <h2 className="text-section font-bold">{title}</h2>
      <p className="mt-1 text-body">
        Mã đơn: <strong className="select-all">{code}</strong>
      </p>
      {message && <p className="mt-1 text-body">{message}</p>}
      <p className="mt-2 text-body font-semibold">
        Không gửi lại đơn này. Tra mã đơn trên Cổng Đơn thuốc Quốc gia để biết kết quả.
      </p>
      {rx.failure?.work === "recheck" && (
        <div className="mt-3">
          <Notice tone="error">Chưa xem được sổ: {rx.failure.message}</Notice>
        </div>
      )}
      <div className="mt-3 flex flex-wrap gap-2">
        {status !== "unknown_outcome" && (
          <Button variant="secondary" disabled={rx.busy !== null} onClick={() => void rx.recheck()}>
            {rx.busy === "recheck" ? "Đang xem…" : "Tìm đơn trong sổ CRM"}
          </Button>
        )}
        {ledgerButton}
        {newButton}
      </div>
    </div>
  );
}

function Questions({ rx }: { rx: Compose }) {
  const { question, closeQuestion, busy, check } = rx;
  if (question === "patient") return <PatientDialog onClose={closeQuestion} onPick={rx.linkPatient} />;
  if (question === "sample" || question === "reset") {
    const sample = question === "sample";
    return (
      <Dialog
        title={sample ? "Ghi đè bằng đơn mẫu?" : "Xóa hết nội dung đơn?"}
        onClose={closeQuestion}
        footer={
          <>
            <Button variant="secondary" onClick={closeQuestion}>
              Giữ đơn đang kê
            </Button>
            <Button
              variant="danger-solid"
              onClick={() => (sample ? void rx.loadSample() : rx.reset())}
            >
              {sample ? "Ghi đè" : "Xóa hết"}
            </Button>
          </>
        }
      >
        <p className="text-body text-ink">
          {sample
            ? "Đơn đang kê sẽ mất và được thay bằng một đơn giả để thử."
            : "Nội dung đang kê sẽ mất, không lấy lại được."}
        </p>
      </Dialog>
    );
  }
  if (question !== "submit" || check === null) return null;
  const sending = busy === "submit";
  return (
    <Dialog
      wide
      title={`Gửi đơn ${check.payload.ma_don_thuoc}?`}
      subtitle="Đơn đi thẳng lên Cổng Đơn thuốc Quốc gia. Mỗi mã đơn chỉ gửi một lần."
      onClose={closeQuestion}
      footer={
        <>
          <Button variant="secondary" disabled={sending} onClick={closeQuestion}>
            Xem lại
          </Button>
          <Button disabled={!rx.canSubmit} onClick={() => void rx.submit()}>
            {sending ? "Đang gửi…" : "Xác nhận gửi"}
          </Button>
        </>
      }
    >
      <div className="space-y-4">
        {rx.isSample && (
          <Notice tone="error">
            <strong>Đơn này nạp từ đơn mẫu.</strong> Đừng gửi dữ liệu giả lên cổng thật.
          </Notice>
        )}
        <RxDetails payload={check.payload} />
      </div>
    </Dialog>
  );
}

function PatientDialog({
  onClose,
  onPick,
}: {
  onClose: () => void;
  onPick: (patient: PatientRow) => void;
}) {
  const [picked, setPicked] = useState<PatientRow | null>(null);
  return (
    <Dialog
      title="Chọn hồ sơ người bệnh"
      subtitle="Họ tên, ngày sinh và giới tính trong đơn sẽ lấy theo hồ sơ."
      onClose={onClose}
      footer={
        <>
          <Button variant="secondary" onClick={onClose}>
            Hủy
          </Button>
          <Button disabled={picked === null} onClick={() => picked && onPick(picked)}>
            Dùng hồ sơ này
          </Button>
        </>
      }
    >
      <PatientPicker
        value={picked?.id ?? ""}
        onChange={(_id, patient) => setPicked(patient)}
      />
    </Dialog>
  );
}

/* ------------------------------------------------------------------ Register */

const LEDGER_HEADERS = [
  "Mã đơn",
  "Người bệnh",
  "Chẩn đoán",
  "Trạng thái",
  "Cổng trả lời",
  "Người gửi",
  "Thời gian gửi",
  "",
];

function LedgerPanel({ ledger }: { ledger: LoadState<HubList<HubRxRecord>> }) {
  const { data, error, loading, reload } = ledger;
  const [opened, setOpened] = useState<HubRxRecord | null>(null);
  const close = useCallback(() => setOpened(null), []);
  return (
    <Card
      title="Sổ đơn thuốc đã gửi"
      subtitle={
        data && data.total > data.items.length
          ? `${data.items.length} đơn mới nhất trong ${data.total} đơn`
          : "Các đơn CRM đã gửi lên cổng, mới nhất ở trên."
      }
      aside={
        <Button variant="secondary" disabled={loading} onClick={reload}>
          {loading ? "Đang tải…" : "Tải lại"}
        </Button>
      }
    >
      <div className="space-y-4">
        {error && !loading && <RetryNotice message={error} onRetry={reload} />}
        {!data && loading && <Spinner label="Đang tải sổ đơn" />}
        {data && data.items.length === 0 && (
          <EmptyState title="Chưa gửi đơn nào" hint="Đơn hiện ở đây sau khi gửi lên cổng." />
        )}
        {data && data.items.length > 0 && (
          <TableShell headers={LEDGER_HEADERS} minWidth={1080} ghimCotCuoi>
            {data.items.map((record) => (
              <tr key={record.id} className="border-b border-line align-top last:border-0">
                <td className="px-4 py-3 font-semibold whitespace-nowrap text-ink">{record.code}</td>
                <td className="px-4 py-3 text-ink">{record.patient_name}</td>
                <td className="px-4 py-3 text-ink">
                  {record.diagnosis_code} · {record.diagnosis_name}
                  <p className="text-label text-ink-soft">{record.drug_count} thuốc</p>
                </td>
                <td className="px-4 py-3 whitespace-nowrap">
                  <Badge tone={STATUS[record.status].tone}>{STATUS[record.status].label}</Badge>
                </td>
                <td className="max-w-72 px-4 py-3 break-words text-ink">
                  <PortalAnswer record={record} />
                </td>
                <td className="px-4 py-3 text-ink">{record.submitted_by_name ?? "-"}</td>
                <td className="px-4 py-3 whitespace-nowrap text-ink">
                  {fullTime(record.submitted_at ?? record.created_at)}
                </td>
                <td className={cx("px-4 py-2 text-right", O_GHIM_PHAI)}>
                  <Button
                    variant="secondary"
                    aria-label={`Xem đơn ${record.code}`}
                    onClick={() => setOpened(record)}
                  >
                    Xem
                  </Button>
                </td>
              </tr>
            ))}
          </TableShell>
        )}
      </div>
      {opened && <RecordDialog record={opened} onClose={close} />}
    </Card>
  );
}

function PortalAnswer({ record }: { record: HubRxRecord }) {
  return (
    <>
      {record.portal_message ?? (record.status === "unknown_outcome" ? "Cổng chưa trả lời." : "-")}
      {record.status === "unknown_outcome" && (
        <p className="mt-1 text-label font-semibold text-warning">
          Tra mã đơn trên cổng, không gửi lại.
        </p>
      )}
    </>
  );
}

function RecordDialog({ record, onClose }: { record: HubRxRecord; onClose: () => void }) {
  return (
    <Dialog
      wide
      title={`Đơn ${record.code}`}
      subtitle={record.patient_name}
      onClose={onClose}
      footer={
        <Button variant="secondary" onClick={onClose}>
          Đóng
        </Button>
      }
    >
      <div className="space-y-4">
        <dl className="grid grid-cols-1 gap-3 sm:grid-cols-2">
          <Detail label="Trạng thái">
            <Badge tone={STATUS[record.status].tone}>{STATUS[record.status].label}</Badge>
          </Detail>
          <Detail label="Người gửi">{record.submitted_by_name ?? "-"}</Detail>
          <Detail label="Tạo lúc">{fullTime(record.created_at)}</Detail>
          <Detail label="Gửi lúc">{fullTime(record.submitted_at)}</Detail>
          <Detail label="Cổng trả lời" full>
            <PortalAnswer record={record} />
          </Detail>
        </dl>
        <RxDetails payload={record.payload} />
      </div>
    </Dialog>
  );
}

function Detail({
  label,
  full = false,
  children,
}: {
  label: string;
  full?: boolean;
  children: ReactNode;
}) {
  return (
    <div className={cx("min-w-0", full && "sm:col-span-2")}>
      <dt className="text-label text-ink-soft">{label}</dt>
      <dd className="mt-0.5 text-body break-words whitespace-pre-line text-ink">{children}</dd>
    </div>
  );
}

/** The whole prescription, read only: before sending it and in the register. */
function RxDetails({ payload }: { payload: HubRxPayload }) {
  return (
    <div className="space-y-4">
      <dl className="grid grid-cols-1 gap-3 sm:grid-cols-2">
        <Detail label={FIELD_LABEL.ho_ten_benh_nhan}>{payload.ho_ten_benh_nhan}</Detail>
        <Detail label="Ngày sinh · Giới tính">
          {payload.ngay_sinh_benh_nhan} · {GENDER_LABEL[payload.gioi_tinh]}
        </Detail>
        <Detail label={FIELD_LABEL.dia_chi} full>
          {payload.dia_chi || "-"}
        </Detail>
        <Detail label={FIELD_LABEL.ngay_gio_ke_don}>{fullTime(payload.ngay_gio_ke_don)}</Detail>
        <Detail label={FIELD_LABEL.hinh_thuc_dieu_tri}>
          {treatmentLabel(payload.hinh_thuc_dieu_tri)}
        </Detail>
      </dl>
      <section>
        <h3 className="mb-1.5 text-small font-semibold text-heading">Chẩn đoán</h3>
        <ul className="space-y-1.5">
          {payload.chan_doan.map((line, i) => (
            <li key={i} className="text-body text-ink">
              <strong>{line.ma_chan_doan}</strong> · {line.ten_chan_doan}
              {line.ket_luan && <p className="text-ink-soft">Kết luận: {line.ket_luan}</p>}
            </li>
          ))}
        </ul>
      </section>
      <section>
        <h3 className="mb-1.5 text-small font-semibold text-heading">
          Thuốc ({payload.thong_tin_don_thuoc.length})
        </h3>
        <ol className="divide-y divide-line rounded-tile border border-line">
          {payload.thong_tin_don_thuoc.map((line, i) => (
            <li key={i} className="px-3 py-2 text-body text-ink">
              <div className="flex flex-wrap justify-between gap-x-3">
                <strong>
                  {i + 1}. {line.ten_thuoc}
                </strong>
                <span className="font-semibold">
                  {line.so_luong} {line.don_vi_tinh}
                </span>
              </div>
              <p className="text-label text-ink-soft">
                {line.ma_thuoc} · {line.biet_duoc}
              </p>
              <p>{line.cach_dung}</p>
            </li>
          ))}
        </ol>
      </section>
      <dl className="grid grid-cols-1 gap-3 sm:grid-cols-2">
        <Detail label={FIELD_LABEL.loi_dan}>{payload.loi_dan || "-"}</Detail>
        <Detail label={FIELD_LABEL.luu_y}>{payload.luu_y || "-"}</Detail>
        <Detail label="Tái khám">
          {payload.ngay_tai_kham == null ? "Không hẹn" : `Sau ${payload.ngay_tai_kham} ngày`}
        </Detail>
      </dl>
    </div>
  );
}
