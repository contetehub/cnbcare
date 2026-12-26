// Ảnh trước / sau tab: the clinical photos of the patient in a grid by stage, the consent they rest on, and the
// upload. Photos are shown and stored, never analysed and never compared automatically (PLAN-AI01-U principle 6).
// The images come from `GET /media/{id}/content`, which the BE audits and which needs the patient's consent for
// care staff. A photo can also be pushed to a chat conversation linked to the patient: always one photo, one named
// destination and a tick by the person who pushes it. The server may only store the photo (`saved`): the screen says
// "đã gửi" for `sent` alone. A failure to read the links never blocks the rest of the tab.
// Source: `photos` of prototype/shared/clinic.js (stage, angle filter, metadata line).
import { useCallback, useRef, useState, type FormEvent } from "react";

import {
  channelLabel,
  PUSH_OUTCOME,
  PUSH_OUTCOMES,
  PUSH_PURPOSE_LABEL,
  pushOutcome,
  sameConversation,
  type PushOutcome,
} from "@/components/ops/patient/channels-tab";
import { FormError, Muted, TEXTAREA_CLASS, TwoCol } from "@/components/ops/patient/shared";
import { ListSkeleton, Notice, RetryNotice } from "@/components/ops/ops-ui";
import { useToast } from "@/components/ops/toast";
import type { Schemas } from "@/lib/api";
import { ApiError, errorMessage, http, unwrap } from "@/lib/api/client";
import { Link } from "@/lib/link";
import { usePathname, useSearchParams } from "@/lib/navigation";
import { formatDate, formatDateTime } from "@/lib/ops/format";
import { MEDIA_STAGE_LABEL, PHOTO_REGIONS, PHOTO_VIEWS } from "@/lib/ops/labels";
import { checkPhotoFile, uploadPhoto } from "@/lib/ops/media-upload";
import { pemaHubGetLink, pemaHubPushPhoto } from "@/lib/pemahub/client";
import type { PemaHubCrmLink, PemaHubPushInput, PemaHubPushRecord } from "@/lib/pemahub/types";
import { useLoad } from "@/lib/use-load";
import { Badge } from "@/ui/badge";
import { Button, buttonClass } from "@/ui/button";
import { Card } from "@/ui/card";
import { Dialog } from "@/ui/dialog";
import { Field, FIELD_CONTROL_CLASS } from "@/ui/field";

type Media = Schemas["MediaOut"];
type Stage = Schemas["MediaStage"];
type Purpose = NonNullable<PemaHubPushInput["purpose"]>;

const STAGES: readonly Stage[] = ["before", "after"];
const ALL_VIEWS = "all";
const PURPOSES: readonly Purpose[] = ["after", "before", "clinical"];

function captionOf(media: Media): string {
  const where = [media.region, media.view].filter((part): part is string => !!part).join(" · ");
  return `${formatDate(media.created_at)}${where === "" ? "" : ` · ${where}`}`;
}

function altOf(media: Media): string {
  return `Ảnh ${MEDIA_STAGE_LABEL[media.stage].toLowerCase()}, ${captionOf(media)}`;
}

function linkKey(link: Pick<PemaHubCrmLink, "accountKey" | "threadId">): string {
  return `${link.accountKey}\n${link.threadId}`;
}

function PhotoTile({
  media,
  outcome,
  canPush,
  onOpen,
  onPush,
}: {
  media: Media;
  /** Undefined: never pushed. */
  outcome: PushOutcome | undefined;
  canPush: boolean;
  onOpen: () => void;
  onPush: () => void;
}) {
  return (
    <li className="flex min-w-0 flex-col overflow-hidden rounded-control border border-line bg-tile hover:border-brand-500">
      <button
        type="button"
        onClick={onOpen}
        className="block w-full text-left"
        aria-label={`Xem ảnh: ${captionOf(media)}`}
      >
        {/* The image is a same-origin, cookie-authenticated stream: an image optimiser cannot fetch it. */}
        <img
          src={media.content_path}
          alt={altOf(media)}
          loading="lazy"
          className="aspect-[4/5] w-full object-cover"
        />
        <span className="block px-2 py-1.5 text-label break-words text-ink-soft">
          {captionOf(media)}
        </span>
      </button>
      <div className="mt-auto space-y-1.5 px-2 pb-2">
        {outcome !== undefined && <OutcomeBadge outcome={outcome} />}
        <Button
          variant="secondary"
          className="w-full px-2 whitespace-normal"
          disabled={!canPush}
          onClick={onPush}
          aria-label={`Push ảnh về FB: ${captionOf(media)}`}
        >
          📲 Push ảnh về FB
        </Button>
      </div>
    </li>
  );
}

function OutcomeBadge({ outcome }: { outcome: PushOutcome }) {
  const { label, tone } = PUSH_OUTCOME[outcome];
  return (
    <Badge tone={tone} dot={false}>
      {outcome === "sent" ? "✓ Đã push FB" : label}
    </Badge>
  );
}

/** The best outcome of these pushes, and the newest push that has it. */
function bestPush(
  pushes: readonly PemaHubPushRecord[],
): { outcome: PushOutcome; push: PemaHubPushRecord } | undefined {
  const newest = pushes.toSorted((a, b) => b.pushedAt.localeCompare(a.pushedAt));
  for (const outcome of PUSH_OUTCOMES) {
    const push = newest.find((p) => pushOutcome(p) === outcome);
    if (push !== undefined) return { outcome, push };
  }
  return undefined;
}

/**
 * Pushes one photo out of the patient's file. Nothing leaves until the tick, and the tick is for one destination
 * only. The server refuses a conversation that is not linked to the patient, so only linked ones are offered.
 */
function PushPhotoDialog({
  media,
  links,
  pushes,
  linksLoading,
  linksError,
  onClose,
  onReload,
}: {
  media: Media;
  links: readonly PemaHubCrmLink[];
  /** Earlier pushes of this photo. */
  pushes: readonly PemaHubPushRecord[];
  linksLoading: boolean;
  linksError: string;
  onClose: () => void;
  /** Read links and pushes again. Also after a failed attempt: a lost answer does not prove that nothing was done. */
  onReload: () => void;
}) {
  const toast = useToast();
  const [choice, setChoice] = useState<string | null>(null);
  const [purpose, setPurpose] = useState<Purpose>(media.stage);
  const [caption, setCaption] = useState("");
  const [confirmedFor, setConfirmedFor] = useState("");
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState("");
  // The state is one render late for a fast second click; the ref is not.
  const sending = useRef(false);
  const pathname = usePathname();
  const channelsQuery = new URLSearchParams(useSearchParams());
  channelsQuery.set("tab", "channels");

  // One link: it is the obvious choice. Several: the person has to say which.
  const only = links.length === 1 ? links[0] : undefined;
  const link = choice === null ? only : links.find((l) => linkKey(l) === choice);
  const selected = link === undefined ? "" : linkKey(link);
  const confirmed = selected !== "" && confirmedFor === selected;
  const before =
    link === undefined ? undefined : bestPush(pushes.filter((p) => sameConversation(p, link)));

  // Leaving while the request runs would hide its result and invite a second send.
  const close = useCallback(() => {
    if (!sending.current) onClose();
  }, [onClose]);

  async function submit(e: FormEvent) {
    e.preventDefault();
    if (sending.current || link === undefined || !confirmed) return;
    sending.current = true;
    // Pinned: the links are read again after the attempt and must not move the destination.
    setChoice(selected);
    setBusy(true);
    setProblem("");
    try {
      const { push } = await pemaHubPushPhoto({
        accountKey: link.accountKey,
        threadId: link.threadId,
        patientId: media.patient_id,
        mediaId: media.id,
        caption: caption.trim() || undefined,
        purpose,
        confirm: true,
      });
      const outcome = pushOutcome(push);
      if (outcome === "failed") {
        setProblem("Kênh chat báo gửi lỗi. Ảnh chưa tới khách.");
        setConfirmedFor("");
        return;
      }
      if (outcome === "sent") toast.push("success", "Đã gửi ảnh vào hội thoại.");
      else if (outcome === "saved") {
        toast.push("info", "Đã lưu ảnh vào hội thoại, chưa gửi tới khách.");
      } else toast.push("info", "Chưa rõ ảnh đã gửi hay chưa. Hãy kiểm tra hội thoại.");
      onClose();
    } catch (err) {
      // An answer that cannot be read (not an ApiError) does not tell whether the photo went out either.
      const known = err instanceof ApiError;
      const message = known ? errorMessage(err) : "Không đọc được trả lời của máy chủ.";
      const unsure = !known || err.status === 0 || err.status >= 500;
      setProblem(
        unsure
          ? `${message} (Ảnh có thể đã vào hội thoại: kiểm tra hội thoại trước khi push lại.)`
          : message,
      );
      setConfirmedFor("");
    } finally {
      sending.current = false;
      setBusy(false);
      onReload();
    }
  }

  return (
    <Dialog
      title="Push ảnh về FB"
      subtitle={`${MEDIA_STAGE_LABEL[media.stage]} · ${captionOf(media)}`}
      onClose={close}
      footer={
        <>
          <Button variant="secondary" disabled={busy} onClick={close}>
            {links.length > 0 ? "Hủy" : "Đóng"}
          </Button>
          {links.length > 0 && (
            <Button type="submit" form="push-photo-form" disabled={busy || !confirmed}>
              {busy ? "Đang push…" : "Push ảnh"}
            </Button>
          )}
        </>
      }
    >
      {linksError !== "" && (
        <div className="mb-3.5">
          <RetryNotice message={linksError} onRetry={onReload} />
        </div>
      )}
      {links.length === 0 && linksLoading && <ListSkeleton rows={1} />}
      {links.length === 0 && !linksLoading && linksError === "" && (
        <Notice
          tone="warn"
          action={
            <Link
              href={`${pathname}?${channelsQuery.toString()}`}
              onClick={onClose}
              className={buttonClass("primary")}
            >
              Gắn hội thoại
            </Link>
          }
        >
          Hồ sơ chưa gắn hội thoại nào nên chưa push được ảnh. Hãy gắn hội thoại của người bệnh ở
          tab Kênh chat &amp; Liên thông trước.
        </Notice>
      )}
      {links.length > 0 && (
        <form id="push-photo-form" onSubmit={(e) => void submit(e)} noValidate>
          <img
            src={media.content_path}
            alt={altOf(media)}
            className="mx-auto mb-3.5 max-h-40 w-auto max-w-full rounded-control object-contain"
          />
          <Field label="Hội thoại nhận ảnh" required>
            {(control) => (
              <select
                {...control}
                value={selected}
                disabled={busy}
                onChange={(e) => setChoice(e.target.value)}
                className={FIELD_CONTROL_CLASS}
              >
                {selected === "" && <option value="">Chọn hội thoại</option>}
                {links.map((l) => (
                  <option key={linkKey(l)} value={linkKey(l)}>
                    {l.peerName || l.threadId} · {channelLabel(l)}
                  </option>
                ))}
              </select>
            )}
          </Field>
          <Field label="Loại ảnh">
            {(control) => (
              <select
                {...control}
                value={purpose}
                disabled={busy}
                onChange={(e) =>
                  setPurpose(PURPOSES.find((p) => p === e.target.value) ?? media.stage)
                }
                className={FIELD_CONTROL_CLASS}
              >
                {PURPOSES.map((p) => (
                  <option key={p} value={p}>
                    {PUSH_PURPOSE_LABEL[p]}
                  </option>
                ))}
              </select>
            )}
          </Field>
          <Field label="Lời nhắn kèm ảnh">
            {(control) => (
              <textarea
                {...control}
                value={caption}
                disabled={busy}
                maxLength={2000}
                onChange={(e) => setCaption(e.target.value)}
                className={TEXTAREA_CLASS}
              />
            )}
          </Field>
          {(before?.outcome === "sent" || before?.outcome === "saved") && (
            <div className="mb-3.5">
              <Notice tone="warn">
                {before.outcome === "sent"
                  ? `Ảnh này đã gửi tới hội thoại này lúc ${formatDateTime(before.push.pushedAt)}. Push nữa là người nhận có thêm một tin.`
                  : `Ảnh này đã lưu vào hội thoại này lúc ${formatDateTime(before.push.pushedAt)}, chưa gửi tới khách.`}
              </Notice>
            </div>
          )}
          <div className="mb-3.5">
            <Notice>
              Có trường hợp ảnh chỉ được lưu vào hội thoại mà chưa gửi tới khách. Sau khi push, xem
              trạng thái trên ảnh để biết ảnh đã gửi hay chưa.
            </Notice>
          </div>
          <label className="flex min-h-11 items-start gap-2.5 text-body text-ink">
            <input
              type="checkbox"
              checked={confirmed}
              disabled={busy || link === undefined}
              onChange={(e) => setConfirmedFor(e.target.checked ? selected : "")}
              className="mt-0.5 size-4 shrink-0 accent-brand-500"
            />
            <span className="min-w-0 break-words">
              {link === undefined ? (
                "Chọn hội thoại nhận ảnh trước khi xác nhận."
              ) : (
                <>
                  Tôi xác nhận đưa ảnh này <strong>ra ngoài hồ sơ phòng khám</strong>, vào hội thoại
                  với <strong>{link.peerName || link.threadId}</strong> qua kênh{" "}
                  <strong>{channelLabel(link)}</strong>.
                </>
              )}
            </span>
          </label>
          <FormError message={problem} />
        </form>
      )}
    </Dialog>
  );
}

export function PhotosTab({
  patientId,
  consentGranted,
  canUpload,
  canRecordConsent,
  onChanged,
}: {
  patientId: string;
  /** The patient's current media consent is a grant. */
  consentGranted: boolean;
  /** `media.write`. */
  canUpload: boolean;
  /** `consent.write`: may record the consent from here. */
  canRecordConsent: boolean;
  onChanged: () => void;
}) {
  const toast = useToast();
  const load = useCallback(
    (signal: AbortSignal) =>
      unwrap(
        http.GET("/api/v1/patients/{patient_id}/media", {
          params: { path: { patient_id: patientId } },
          signal,
        }),
      ),
    [patientId],
  );
  const { data, error, loading, reload } = useLoad(load);
  const loadHub = useCallback(() => pemaHubGetLink({ patientId }), [patientId]);
  const hub = useLoad(loadHub);
  const [view, setView] = useState(ALL_VIEWS);
  const [open, setOpen] = useState<Media | null>(null);
  const [pushing, setPushing] = useState<Media | null>(null);
  const closePush = useCallback(() => setPushing(null), []);
  const [stage, setStage] = useState<Stage>("after");
  const [region, setRegion] = useState<string>(PHOTO_REGIONS[0]);
  const [photoView, setPhotoView] = useState<string>(PHOTO_VIEWS[0]);
  const [file, setFile] = useState<File | null>(null);
  const [problem, setProblem] = useState("");
  const [busy, setBusy] = useState(false);
  const fileInput = useRef<HTMLInputElement>(null);

  const photos = (data ?? []).filter((m) => view === ALL_VIEWS || m.view === view);

  const pushes = hub.data?.pushes ?? [];
  const outcomeOf = (mediaId: string) =>
    bestPush(pushes.filter((p) => p.mediaId === mediaId))?.outcome;
  const openOutcome = open === null ? undefined : outcomeOf(open.id);

  /** One dialog at a time: the viewer closes. The links may have changed in the channels tab, so read them again. */
  function startPush(media: Media) {
    setOpen(null);
    setPushing(media);
    if (!hub.loading) hub.reload();
  }

  function choosePhoto(chosen: File | null) {
    const message = chosen === null ? null : checkPhotoFile(chosen);
    setProblem(message ?? "");
    setFile(message === null ? chosen : null);
    if (message !== null && fileInput.current !== null) fileInput.current.value = "";
  }

  async function recordConsent() {
    setBusy(true);
    setProblem("");
    try {
      await unwrap(
        http.POST("/api/v1/patients/{patient_id}/consents", {
          params: { path: { patient_id: patientId } },
          body: { kind: "media", granted: true, source: "Ghi nhận ở tab Ảnh" },
        }),
      );
      toast.push("success", "Đã ghi nhận đồng ý sử dụng hình ảnh.");
      onChanged();
    } catch (e) {
      setProblem(errorMessage(e));
    } finally {
      setBusy(false);
    }
  }

  async function submit(e: FormEvent) {
    e.preventDefault();
    if (file === null) {
      setProblem("Hãy chọn một ảnh.");
      return;
    }
    setBusy(true);
    setProblem("");
    try {
      await uploadPhoto({ patientId, file, stage, region, view: photoView });
      toast.push("success", "Đã tải ảnh lên.");
      setFile(null);
      if (fileInput.current !== null) fileInput.current.value = "";
      reload();
      onChanged();
    } catch (err) {
      setProblem(errorMessage(err));
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="space-y-4">
      <Card
        title="Ảnh trước / sau"
        subtitle="Lưu và xem ảnh lâm sàng của người bệnh. Hệ thống không phân tích nội dung ảnh."
        aside={
          <div className="flex flex-wrap items-center gap-2">
            <Badge tone={consentGranted ? "success" : "warning"}>
              {consentGranted ? "Đã đồng ý ảnh" : "Chưa có đồng ý ảnh"}
            </Badge>
            {!consentGranted && canRecordConsent && (
              <Button variant="secondary" disabled={busy} onClick={() => void recordConsent()}>
                Ghi nhận đồng ý
              </Button>
            )}
          </div>
        }
      >
        <div className="flex flex-wrap items-end gap-3">
          <div className="min-w-0">
            <label
              htmlFor="photo-view-filter"
              className="mb-1.5 block text-label font-semibold text-ink-soft"
            >
              Góc ảnh
            </label>
            <select
              id="photo-view-filter"
              value={view}
              onChange={(e) => setView(e.target.value)}
              className={`${FIELD_CONTROL_CLASS} sm:w-52`}
            >
              <option value={ALL_VIEWS}>Tất cả các góc</option>
              {PHOTO_VIEWS.map((v) => (
                <option key={v}>{v}</option>
              ))}
            </select>
          </div>
        </div>
        {error !== "" && (
          <div className="mt-3">
            <RetryNotice message={error} onRetry={reload} />
          </div>
        )}
        {loading && data === undefined && <ListSkeleton rows={2} />}
        {!consentGranted && (
          <div className="mt-3">
            <Notice tone="warn">
              Người bệnh chưa có đồng ý sử dụng hình ảnh: không thể tải ảnh mới lên hay push ảnh ra
              kênh chat, và nhân viên chăm sóc không xem được ảnh đã có.
            </Notice>
          </div>
        )}
        {hub.error !== "" && (
          <div className="mt-3">
            <Muted>Chưa đọc được lịch sử push ảnh: {hub.error}</Muted>
          </div>
        )}
      </Card>

      <div className="grid grid-cols-1 gap-4 lg:grid-cols-2">
        {STAGES.map((s) => {
          const ofStage = photos.filter((m) => m.stage === s);
          return (
            <Card key={s} title={MEDIA_STAGE_LABEL[s]} subtitle={`${ofStage.length} ảnh`}>
              {data !== undefined && ofStage.length === 0 && (
                <Muted>Chưa có ảnh ở giai đoạn này.</Muted>
              )}
              <ul className="grid grid-cols-2 gap-3 md:grid-cols-3 lg:grid-cols-2 xl:grid-cols-3">
                {ofStage.map((m) => (
                  <PhotoTile
                    key={m.id}
                    media={m}
                    outcome={outcomeOf(m.id)}
                    canPush={consentGranted}
                    onOpen={() => setOpen(m)}
                    onPush={() => startPush(m)}
                  />
                ))}
              </ul>
            </Card>
          );
        })}
      </div>

      {canUpload && (
        <Card
          title="Thêm ảnh"
          subtitle="Cần đồng ý hình ảnh của người bệnh. PNG, JPEG hoặc WebP, tối đa 8 MB."
        >
          <form onSubmit={(e) => void submit(e)} noValidate>
            <TwoCol>
              <Field label="Giai đoạn">
                {(control) => (
                  <select
                    {...control}
                    value={stage}
                    onChange={(e) => setStage(e.target.value === "before" ? "before" : "after")}
                    className={FIELD_CONTROL_CLASS}
                  >
                    {STAGES.map((s) => (
                      <option key={s} value={s}>
                        {MEDIA_STAGE_LABEL[s]}
                      </option>
                    ))}
                  </select>
                )}
              </Field>
              <Field label="Tệp ảnh">
                {(control) => (
                  <input
                    {...control}
                    ref={fileInput}
                    type="file"
                    accept="image/png,image/jpeg,image/webp"
                    onChange={(e) => choosePhoto(e.target.files?.[0] ?? null)}
                    className={`${FIELD_CONTROL_CLASS} file:mr-3 file:rounded-control file:border-0 file:bg-tile file:px-3 file:py-1.5`}
                  />
                )}
              </Field>
            </TwoCol>
            <TwoCol>
              <Field label="Vùng chụp">
                {(control) => (
                  <select
                    {...control}
                    value={region}
                    onChange={(e) => setRegion(e.target.value)}
                    className={FIELD_CONTROL_CLASS}
                  >
                    {PHOTO_REGIONS.map((r) => (
                      <option key={r}>{r}</option>
                    ))}
                  </select>
                )}
              </Field>
              <Field label="Góc chụp">
                {(control) => (
                  <select
                    {...control}
                    value={photoView}
                    onChange={(e) => setPhotoView(e.target.value)}
                    className={FIELD_CONTROL_CLASS}
                  >
                    {PHOTO_VIEWS.map((v) => (
                      <option key={v}>{v}</option>
                    ))}
                  </select>
                )}
              </Field>
            </TwoCol>
            <Button type="submit" disabled={busy || !consentGranted}>
              Tải ảnh lên
            </Button>
            <FormError message={problem} />
          </form>
        </Card>
      )}

      {open !== null && (
        <Dialog
          title={MEDIA_STAGE_LABEL[open.stage]}
          subtitle={captionOf(open)}
          onClose={() => setOpen(null)}
          wide
          footer={
            <>
              {openOutcome !== undefined && (
                <span className="self-center sm:mr-auto">
                  <OutcomeBadge outcome={openOutcome} />
                </span>
              )}
              <Button disabled={!consentGranted} onClick={() => startPush(open)}>
                📲 Push ảnh về FB
              </Button>
            </>
          }
        >
          <img
            src={open.content_path}
            alt={altOf(open)}
            className="mx-auto max-h-[70dvh] w-auto max-w-full object-contain"
          />
        </Dialog>
      )}
      {pushing !== null && (
        <PushPhotoDialog
          media={pushing}
          links={hub.data?.links ?? []}
          pushes={pushes.filter((p) => p.mediaId === pushing.id)}
          linksLoading={hub.loading}
          linksError={hub.error}
          onClose={closePush}
          onReload={hub.reload}
        />
      )}
    </div>
  );
}
