// Kênh chat & Liên thông tab: the chat conversations linked to this patient, the form that links another one, and
// the photos pushed through them. Everything is read through `@/lib/pemahub/client`. When no channel is connected,
// or the channel list cannot be read, the codes are typed by hand.
import { useCallback, useEffect, useRef, useState, type FormEvent } from "react";

import { FormError, Muted, TwoCol } from "@/components/ops/patient/shared";
import { ListSkeleton, Notice, RetryNotice } from "@/components/ops/ops-ui";
import { useToast } from "@/components/ops/toast";
import type { Schemas } from "@/lib/api";
import { errorMessage } from "@/lib/api/client";
import { Link } from "@/lib/link";
import { useSearchParams } from "@/lib/navigation";
import { formatDateTime } from "@/lib/ops/format";
import { pemaHubGetLink, pemaHubRpc, pemaHubSaveLink, pemaHubState } from "@/lib/pemahub/client";
import type { PemaHubCrmLink, PemaHubPushRecord, PemaHubThread } from "@/lib/pemahub/types";
import { useLoad } from "@/lib/use-load";
import { Badge, type BadgeTone } from "@/ui/badge";
import { Button, buttonClass } from "@/ui/button";
import { Card } from "@/ui/card";
import { Dialog } from "@/ui/dialog";
import { Field, FIELD_CONTROL_CLASS } from "@/ui/field";
import { TableShell } from "@/ui/table-shell";

type Patient = Schemas["PatientOut"];
type Conversation = Pick<PemaHubCrmLink, "accountKey" | "channelName" | "threadId" | "peerName">;

const PROVIDER_LABEL: Record<string, string> = {
  facebook: "Facebook",
  pancake: "Pancake",
  tiktok: "TikTok",
  zalo: "Zalo",
};

export const PUSH_PURPOSE_LABEL = {
  after: "Ảnh sau điều trị",
  before: "Ảnh trước điều trị",
  clinical: "Ảnh lâm sàng",
} as const;

/** `<provider>:<id>`, the only form the server accepts. The id may itself hold a `:`. */
function isAccountKey(value: string): boolean {
  return /^(facebook|pancake|tiktok|zalo):\S+$/.test(value);
}

/** "Facebook · Pema Clinic": the provider always shows, the channel by its name or else its id. */
export function channelLabel(link: Pick<Conversation, "accountKey" | "channelName">): string {
  // Only the first `:` separates the two parts.
  const colon = link.accountKey.indexOf(":");
  const provider = link.accountKey.slice(0, Math.max(colon, 0));
  const id = link.accountKey.slice(colon + 1);
  return `${PROVIDER_LABEL[provider] ?? provider} · ${link.channelName || id}`;
}

export function sameConversation(
  a: Pick<Conversation, "accountKey" | "threadId">,
  b: Pick<Conversation, "accountKey" | "threadId">,
): boolean {
  return a.accountKey === b.accountKey && a.threadId === b.threadId;
}

/** Best first: what a photo pushed several times is said to be. */
export const PUSH_OUTCOMES = ["sent", "saved", "unknown", "failed"] as const;
export type PushOutcome = (typeof PUSH_OUTCOMES)[number];

export const PUSH_OUTCOME: Record<PushOutcome, { label: string; tone: BadgeTone }> = {
  sent: { label: "Đã gửi", tone: "success" },
  saved: { label: "Đã lưu vào hội thoại, chưa gửi tới khách", tone: "warning" },
  unknown: { label: "Chưa rõ đã gửi hay chưa", tone: "neutral" },
  failed: { label: "Gửi lỗi", tone: "danger" },
};

/** Only `sent` means the patient has the photo. Statuses are free text on the wire: a new one is never "sent". */
export function pushOutcome(push: Pick<PemaHubPushRecord, "status">): PushOutcome {
  if (push.status === "sent" || push.status === "saved") return push.status;
  return push.status === "failed" || push.status === "error" ? "failed" : "unknown";
}

function purposeLabel(purpose: string | undefined): string {
  return purpose === "after" || purpose === "before" || purpose === "clinical"
    ? PUSH_PURPOSE_LABEL[purpose]
    : "-";
}

function inboxHref(link: PemaHubCrmLink): string {
  return `/hub/inbox?k=${encodeURIComponent(link.accountKey)}&thread=${encodeURIComponent(link.threadId)}`;
}

function UnlinkDialog({
  link,
  patient,
  onClose,
  onDone,
}: {
  link: PemaHubCrmLink;
  patient: Patient;
  onClose: () => void;
  onDone: () => void;
}) {
  const toast = useToast();
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState("");

  async function unlink() {
    setBusy(true);
    setProblem("");
    try {
      await pemaHubSaveLink({
        action: "unlink",
        accountKey: link.accountKey,
        threadId: link.threadId,
        patientId: patient.id,
      });
      toast.push("success", "Đã gỡ liên kết hội thoại.");
      onDone();
      onClose();
    } catch (e) {
      setProblem(errorMessage(e));
      setBusy(false);
    }
  }

  return (
    <Dialog
      title="Gỡ liên kết hội thoại?"
      subtitle={`${link.peerName || link.threadId} · ${channelLabel(link)}`}
      onClose={onClose}
      footer={
        <>
          <Button variant="secondary" disabled={busy} onClick={onClose}>
            Giữ lại
          </Button>
          <Button variant="danger-solid" disabled={busy} onClick={() => void unlink()}>
            {busy ? "Đang gỡ…" : "Gỡ liên kết"}
          </Button>
        </>
      }
    >
      <p className="text-body text-ink">
        Hội thoại sẽ không còn gắn với hồ sơ {patient.full_name}. Tin nhắn và lịch sử push ảnh vẫn
        giữ nguyên; có thể gắn lại sau.
      </p>
      <FormError message={problem} />
    </Dialog>
  );
}

/** Mounted with `key={accountKey}`: another channel never shows the conversations of the previous one. */
function ThreadPicker({
  accountKey,
  value,
  onPick,
}: {
  accountKey: string;
  value: string;
  onPick: (thread: PemaHubThread | null) => void;
}) {
  const load = useCallback(
    () => pemaHubRpc<{ threads?: PemaHubThread[] }>("threads", { k: accountKey }),
    [accountKey],
  );
  const { data, error, loading, reload } = useLoad(load);
  // A comment thread is public: a patient's photo must never have it as a ready-made destination.
  const threads = (data?.threads ?? []).filter((t) => !t.comment && !t.livestream);

  if (error !== "") {
    return (
      <div className="mb-3.5">
        <RetryNotice message={error} onRetry={reload} />
      </div>
    );
  }
  return (
    <Field label="Hội thoại" hint="Chỉ hiện tin nhắn riêng, không hiện bình luận." required>
      {(control) => (
        <select
          {...control}
          value={value}
          disabled={loading || threads.length === 0}
          onChange={(e) => onPick(threads.find((t) => t.id === e.target.value) ?? null)}
          className={FIELD_CONTROL_CLASS}
        >
          <option value="">
            {loading
              ? "Đang tải hội thoại…"
              : threads.length === 0
                ? "Kênh này chưa có hội thoại"
                : "Chọn hội thoại"}
          </option>
          {threads.map((t) => (
            <option key={t.id} value={t.id}>
              {t.name || t.id}
              {t.snippet ? ` · ${t.snippet.slice(0, 60)}` : ""}
            </option>
          ))}
        </select>
      )}
    </Field>
  );
}

function LinkForm({
  patient,
  links,
  onSaved,
}: {
  patient: Patient;
  links: readonly PemaHubCrmLink[];
  onSaved: () => void;
}) {
  const toast = useToast();
  const { data: hub, error: hubError, loading, reload } = useLoad(pemaHubState);
  const [typing, setTyping] = useState(false);
  const [account, setAccount] = useState("");
  const [thread, setThread] = useState<PemaHubThread | null>(null);
  const [typedAccount, setTypedAccount] = useState("");
  const [typedThread, setTypedThread] = useState("");
  const [typedName, setTypedName] = useState("");
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState("");

  const connected = hubError === "" && hub?.reachable === true;
  const accounts = connected ? hub.accounts : [];
  const hubProblem = hubError || hub?.error || "";
  const canPick = accounts.length > 0;
  const manual = typing || !canPick;

  function target(): Conversation | null {
    if (manual) {
      const accountKey = typedAccount.trim();
      const threadId = typedThread.trim();
      if (!isAccountKey(accountKey) || threadId === "") return null;
      return { accountKey, threadId, peerName: typedName.trim() || undefined };
    }
    const chosen = accounts.find((a) => `${a.p}:${a.id}` === account);
    if (chosen === undefined || thread === null) return null;
    return {
      accountKey: account,
      channelName: chosen.name,
      threadId: thread.id,
      peerName: thread.name,
    };
  }

  async function submit(e: FormEvent) {
    e.preventDefault();
    if (busy) return;
    const next = target();
    if (next === null) {
      setProblem(
        manual
          ? "Nhập đủ mã kênh (bắt đầu bằng facebook:, pancake:, tiktok: hoặc zalo:) và mã hội thoại."
          : "Hãy chọn kênh và hội thoại.",
      );
      return;
    }
    if (links.some((l) => sameConversation(l, next))) {
      setProblem("Hội thoại này đã gắn với hồ sơ.");
      return;
    }
    setBusy(true);
    setProblem("");
    try {
      await pemaHubSaveLink({ action: "link", ...next, patientId: patient.id });
      toast.push("success", "Đã gắn hội thoại vào hồ sơ.");
      setThread(null);
      setTypedThread("");
      setTypedName("");
      onSaved();
    } catch (err) {
      setProblem(errorMessage(err));
    } finally {
      setBusy(false);
    }
  }

  return (
    <Card
      title="Gắn thêm hội thoại"
      subtitle={`Kiểm tra đúng người trước khi gắn: ảnh của ${patient.full_name} có thể được push vào hội thoại này.`}
    >
      {loading && hub === undefined ? (
        <ListSkeleton rows={1} />
      ) : (
        <form onSubmit={(e) => void submit(e)} noValidate>
          {!canPick && (
            <div className="mb-3.5">
              <Notice
                tone="warn"
                action={
                  connected ? (
                    <Link href="/hub/channels" className={buttonClass("secondary")}>
                      Kết nối kênh
                    </Link>
                  ) : (
                    <Button variant="secondary" disabled={loading} onClick={reload}>
                      Thử lại
                    </Button>
                  )
                }
              >
                {connected
                  ? "Chưa nối kênh chat nào nên chưa có hội thoại để chọn."
                  : "Chưa tải được danh sách kênh chat nên chưa có hội thoại để chọn."}{" "}
                Vẫn có thể nhập tay mã kênh và mã hội thoại.
                {hubProblem !== "" && ` Chi tiết: ${hubProblem}`}
              </Notice>
            </div>
          )}
          {manual ? (
            <>
              <TwoCol>
                <Field label="Mã kênh" hint="Nhập cả mã, ví dụ facebook:fb-sandbox-pema, pancake:123456, tiktok:123456." required>
                  {(control) => (
                    <input
                      {...control}
                      value={typedAccount}
                      autoComplete="off"
                      onChange={(e) => setTypedAccount(e.target.value)}
                      className={FIELD_CONTROL_CLASS}
                    />
                  )}
                </Field>
                <Field label="Mã hội thoại" required>
                  {(control) => (
                    <input
                      {...control}
                      value={typedThread}
                      autoComplete="off"
                      onChange={(e) => setTypedThread(e.target.value)}
                      className={FIELD_CONTROL_CLASS}
                    />
                  )}
                </Field>
              </TwoCol>
              <Field label="Tên người nhắn" hint="Để nhận ra hội thoại trong danh sách.">
                {(control) => (
                  <input
                    {...control}
                    value={typedName}
                    autoComplete="off"
                    onChange={(e) => setTypedName(e.target.value)}
                    className={FIELD_CONTROL_CLASS}
                  />
                )}
              </Field>
            </>
          ) : (
            <TwoCol>
              <Field label="Kênh" required>
                {(control) => (
                  <select
                    {...control}
                    value={account}
                    onChange={(e) => {
                      setAccount(e.target.value);
                      setThread(null);
                    }}
                    className={FIELD_CONTROL_CLASS}
                  >
                    <option value="">Chọn kênh</option>
                    {accounts.map((a) => {
                      const key = `${a.p}:${a.id}`;
                      return (
                        <option key={key} value={key}>
                          {channelLabel({ accountKey: key, channelName: a.name })}
                          {a.expired ? " (hết hạn kết nối)" : ""}
                        </option>
                      );
                    })}
                  </select>
                )}
              </Field>
              {account !== "" && (
                <ThreadPicker
                  key={account}
                  accountKey={account}
                  value={thread?.id ?? ""}
                  onPick={setThread}
                />
              )}
            </TwoCol>
          )}
          <div className="flex flex-wrap items-center gap-3">
            <Button type="submit" disabled={busy}>
              {busy ? "Đang gắn…" : "Gắn hội thoại"}
            </Button>
            {canPick && (
              <Button
                variant="quiet"
                disabled={busy}
                onClick={() => {
                  setTyping(!typing);
                  setProblem("");
                }}
              >
                {typing ? "Chọn từ danh sách" : "Nhập tay mã hội thoại"}
              </Button>
            )}
          </div>
          <FormError message={problem} />
        </form>
      )}
    </Card>
  );
}

function PushHistory({
  pushes,
  links,
}: {
  pushes: readonly PemaHubPushRecord[];
  links: readonly PemaHubCrmLink[];
}) {
  const rows = pushes.toSorted((a, b) => b.pushedAt.localeCompare(a.pushedAt));
  return (
    <TableShell
      headers={["Thời gian", "Hội thoại", "Loại ảnh", "Lời nhắn", "Trạng thái"]}
      minWidth={680}
    >
      {rows.map((push) => {
        const link = links.find((l) => sameConversation(l, push));
        const { label, tone } = PUSH_OUTCOME[pushOutcome(push)];
        return (
          <tr key={push.id} className="border-b border-line align-top last:border-0">
            <td className="px-4 py-3 whitespace-nowrap">{formatDateTime(push.pushedAt)}</td>
            <td className="px-4 py-3 break-words">
              <span className="block font-medium text-ink">{link?.peerName || push.threadId}</span>
              <span className="block text-label text-ink-soft">{channelLabel(link ?? push)}</span>
            </td>
            <td className="px-4 py-3">{purposeLabel(push.purpose)}</td>
            <td className="max-w-xs px-4 py-3 break-words">{push.caption || "-"}</td>
            <td className="px-4 py-3">
              <Badge tone={tone}>{label}</Badge>
            </td>
          </tr>
        );
      })}
    </TableShell>
  );
}

export function ChannelsTab({ patient }: { patient: Patient }) {
  const load = useCallback(() => pemaHubGetLink({ patientId: patient.id }), [patient.id]);
  const { data, error, loading, reload, refresh } = useLoad(load);
  const [unlinking, setUnlinking] = useState<PemaHubCrmLink | null>(null);
  const closeUnlink = useCallback(() => setUnlinking(null), []);

  // The tab stays mounted while hidden: coming back to it shows the photos pushed from the photo tab meanwhile.
  const visible = useSearchParams().get("tab") === "channels";
  const wasVisible = useRef(visible);
  useEffect(() => {
    if (visible && !wasVisible.current) refresh();
    wasVisible.current = visible;
  }, [visible, refresh]);

  const links = data?.links ?? [];
  const pushes = data?.pushes ?? [];
  const firstLoad = loading && data === undefined;

  return (
    <div className="space-y-4">
      <Card
        title="Hội thoại đã liên kết"
        subtitle="Tin nhắn Facebook, Zalo, TikTok, Pancake của người bệnh."
        aside={
          <Button variant="secondary" disabled={loading} onClick={reload}>
            {loading ? "Đang tải…" : "Làm mới"}
          </Button>
        }
      >
        {error !== "" && <RetryNotice message={error} onRetry={reload} />}
        {firstLoad && <ListSkeleton rows={2} />}
        {data !== undefined && links.length === 0 && (
          <Muted>Chưa có hội thoại nào gắn với hồ sơ này.</Muted>
        )}
        {links.length > 0 && (
          <ul className="divide-y divide-line">
            {links.map((link) => (
              <li
                key={`${link.accountKey} ${link.threadId}`}
                className="flex flex-wrap items-center justify-between gap-3 py-3 first:pt-0 last:pb-0"
              >
                <div className="min-w-0 flex-1 basis-56">
                  <p className="text-body font-medium break-words text-ink">
                    {link.peerName || link.threadId}
                  </p>
                  <p className="text-label break-words text-ink-soft">
                    {channelLabel(link)} · Gắn lúc {formatDateTime(link.linkedAt)}
                  </p>
                </div>
                <div className="flex flex-wrap gap-2">
                  <Link href={inboxHref(link)} className={buttonClass("secondary")}>
                    Mở hội thoại
                  </Link>
                  <Button variant="danger" onClick={() => setUnlinking(link)}>
                    Gỡ liên kết
                  </Button>
                </div>
              </li>
            ))}
          </ul>
        )}
      </Card>

      <LinkForm patient={patient} links={links} onSaved={reload} />

      <Card title="Lịch sử push ảnh" subtitle="Push ảnh từ tab Ảnh trước / sau.">
        {firstLoad && <ListSkeleton rows={1} />}
        {data === undefined && !loading && <Muted>Chưa tải được lịch sử push ảnh.</Muted>}
        {data !== undefined && pushes.length === 0 && <Muted>Chưa push ảnh nào.</Muted>}
        {pushes.length > 0 && <PushHistory pushes={pushes} links={links} />}
      </Card>

      {unlinking !== null && (
        <UnlinkDialog link={unlinking} patient={patient} onClose={closeUnlink} onDone={reload} />
      )}
    </div>
  );
}
