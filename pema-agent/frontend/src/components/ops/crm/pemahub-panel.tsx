// "Đa kênh & PemaHub" of `/crm`: the state of the channels with shortcuts to the hub screens, every conversation
// linked to a patient, and every photo pushed through one. The two lists hold only patients the caller may open and
// are a request of their own, so they still show when the state of the channels cannot be read.
import { useCallback, useState } from "react";

import {
  channelLabel,
  PUSH_OUTCOME,
  PUSH_PURPOSE_LABEL,
  pushOutcome,
  sameConversation,
} from "@/components/ops/patient/channels-tab";
import { Muted } from "@/components/ops/patient/shared";
import { EmptyState, ListSkeleton, Notice, RetryNotice } from "@/components/ops/ops-ui";
import { Link } from "@/lib/link";
import { NAV_SECTIONS } from "@/lib/nav";
import { formatDateTime } from "@/lib/ops/format";
import { displayName, usePatientIndex, type PatientIndex } from "@/lib/ops/use-patient-names";
import { pemaHubGetLink, pemaHubState } from "@/lib/pemahub/client";
import type { PemaHubCrmLink, PemaHubPushRecord } from "@/lib/pemahub/types";
import { useSession } from "@/lib/session/session-context";
import { useLoad } from "@/lib/use-load";
import { Badge } from "@/ui/badge";
import { Button, buttonClass } from "@/ui/button";
import { Card } from "@/ui/card";
import { TableShell } from "@/ui/table-shell";
import { Tile } from "@/ui/tile";

const PAGE_SIZE = 50;
const HUB_ITEMS = NAV_SECTIONS.flatMap((s) => s.items).filter((i) => i.to.startsWith("/hub/"));
/** The purpose is free text on the wire. */
const PURPOSE: Partial<Record<string, string>> = PUSH_PURPOSE_LABEL;

const PATIENT_LINK_CLASS = "font-medium text-ink hover:text-brand-600 hover:underline";
const ROW_CLASS = "border-b border-line align-top last:border-0";

function inboxHref(link: PemaHubCrmLink): string {
  return `/hub/inbox?k=${encodeURIComponent(link.accountKey)}&thread=${encodeURIComponent(link.threadId)}`;
}

function StateBadge({ loading, connected }: { loading: boolean; connected: boolean }) {
  if (loading) return <Badge>Đang kiểm tra</Badge>;
  if (!connected) return <Badge tone="danger">Chưa sẵn sàng</Badge>;
  return <Badge tone="success">Sẵn sàng</Badge>;
}

/** The first rows of a long list, and the button that shows more of them. */
function useShown<T>(rows: readonly T[]) {
  const [limit, setLimit] = useState(PAGE_SIZE);
  const more =
    rows.length > limit ? (
      <div className="mt-3 flex flex-wrap items-center gap-3 text-small text-ink-soft">
        <span>
          Hiển thị {limit}/{rows.length}
        </span>
        <Button variant="secondary" onClick={() => setLimit((n) => n + PAGE_SIZE)}>
          Xem thêm
        </Button>
      </div>
    ) : null;
  return { shown: rows.slice(0, limit), more };
}

function LinksTable({
  links,
  patients,
}: {
  links: readonly PemaHubCrmLink[];
  patients: PatientIndex;
}) {
  const { shown, more } = useShown(links);
  return (
    <>
      <TableShell
        headers={["Kênh", "Khách chat", "Bệnh nhân", "Số điện thoại", "Liên kết lúc", "Thao tác"]}
        minWidth={860}
        ghimCotCuoi
      >
        {shown.map((link) => (
          <tr key={`${link.accountKey} ${link.threadId} ${link.patientId}`} className={ROW_CLASS}>
            <td className="px-4 py-3 break-words">{channelLabel(link)}</td>
            <td className="px-4 py-3 break-words">{link.peerName || link.threadId}</td>
            <td className="px-4 py-3 break-words">
              <Link
                href={`/patients/${link.patientId}?tab=channels`}
                className={PATIENT_LINK_CLASS}
              >
                {link.patientName ||
                  displayName(patients, link.patientId, link.patientCode ?? null)}
              </Link>
            </td>
            <td className="px-4 py-3 whitespace-nowrap">
              {link.phone || patients.get(link.patientId)?.phone || "-"}
            </td>
            <td className="px-4 py-3 whitespace-nowrap">{formatDateTime(link.linkedAt)}</td>
            <td className="sticky right-0 bg-surface px-4 py-3">
              <Link href={inboxHref(link)} className={buttonClass("secondary")}>
                Mở hội thoại
              </Link>
            </td>
          </tr>
        ))}
      </TableShell>
      {more}
    </>
  );
}

function PushesTable({
  pushes,
  links,
  patients,
}: {
  pushes: readonly PemaHubPushRecord[];
  links: readonly PemaHubCrmLink[];
  patients: PatientIndex;
}) {
  const { shown, more } = useShown(pushes);
  return (
    <>
      <TableShell
        headers={["Trạng thái", "Loại ảnh", "Hội thoại", "Bệnh nhân", "Lời dặn", "Thời gian"]}
        minWidth={920}
      >
        {shown.map((push) => {
          const { label, tone } = PUSH_OUTCOME[pushOutcome(push)];
          const link = links.find((l) => sameConversation(l, push));
          const owner = links.find((l) => l.patientId === push.patientId);
          return (
            <tr key={push.id} className={ROW_CLASS}>
              <td className="px-4 py-3">
                <Badge tone={tone}>{label}</Badge>
              </td>
              <td className="px-4 py-3">{PURPOSE[push.purpose ?? ""] ?? "-"}</td>
              <td className="px-4 py-3 break-words">
                <span className="block text-ink">{channelLabel(link ?? push)}</span>
                <span className="block text-label text-ink-soft">{push.threadId}</span>
              </td>
              <td className="px-4 py-3 break-words">
                <Link
                  href={`/patients/${push.patientId}?tab=photos`}
                  className={PATIENT_LINK_CLASS}
                >
                  {owner?.patientName ||
                    displayName(patients, push.patientId, owner?.patientCode ?? null)}
                </Link>
              </td>
              <td className="max-w-xs px-4 py-3 break-words">{push.caption || "-"}</td>
              <td className="px-4 py-3 whitespace-nowrap">{formatDateTime(push.pushedAt)}</td>
            </tr>
          );
        })}
      </TableShell>
      {more}
    </>
  );
}

export function PemahubCrmPanel() {
  const { canAny } = useSession();
  const patients = usePatientIndex();
  const hub = useLoad(pemaHubState);
  const loadAll = useCallback(() => pemaHubGetLink({ all: true }), []);
  const { data, error, loading, reload } = useLoad(loadAll);

  const state = hub.data;
  const checking = hub.loading && state === undefined;
  const connected = hub.error === "" && state?.reachable === true;
  const hubProblem = hub.error || state?.error || "";
  const busy = loading || hub.loading;
  const links = data?.links ?? [];
  const pushes = data?.pushes ?? [];
  const firstLoad = loading && data === undefined;
  const failed = data === undefined && !loading;
  const shortcuts = HUB_ITEMS.filter((i) => canAny(i.needs));

  function refreshAll() {
    hub.reload();
    reload();
  }

  return (
    <div className="space-y-4">
      <Card
        title="Tổng quan PemaHub"
        subtitle="Tin nhắn, vận chuyển, đơn thuốc và kế toán của phòng khám."
        aside={
          <div className="flex flex-wrap items-center gap-3">
            <StateBadge loading={checking} connected={connected} />
            <Button variant="secondary" disabled={busy} onClick={refreshAll}>
              {busy ? "Đang tải…" : "Làm mới"}
            </Button>
          </div>
        }
      >
        <div className="space-y-4">
          {!checking && !connected && (
            <Notice tone="warn">
              Chưa tải được trạng thái các kênh. Hãy bấm Làm mới để thử lại.
              {hubProblem !== "" && ` Chi tiết: ${hubProblem}`}
            </Notice>
          )}
          {connected && state.error && <Notice tone="warn">{state.error}</Notice>}
          <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
            <Tile label="Kênh đã nối" value={connected ? state.accountsCount : "-"} />
            <Tile label="Liên kết bệnh nhân" value={data ? links.length : "-"} />
            <Tile label="Lượt push ảnh" value={data ? pushes.length : "-"} />
          </div>
          {shortcuts.length > 0 && (
            <nav aria-label="Mở nhanh màn PemaHub" className="flex flex-wrap gap-2">
              {shortcuts.map((item) => (
                <Link key={item.to} href={item.to} className={buttonClass("secondary")}>
                  {item.label}
                </Link>
              ))}
            </nav>
          )}
        </div>
      </Card>

      {error !== "" && <RetryNotice message={error} onRetry={reload} />}

      <Card
        title="Liên kết hội thoại Đa kênh ↔ Bệnh nhân"
        subtitle="Chỉ gồm bệnh nhân bạn được phép mở hồ sơ."
      >
        {firstLoad && <ListSkeleton rows={2} />}
        {failed && <Muted>Chưa tải được danh sách liên kết.</Muted>}
        {data !== undefined && links.length === 0 && (
          <EmptyState
            title="Chưa có hội thoại nào gắn với bệnh nhân"
            hint="Gắn hội thoại ở Hộp thư đa kênh hoặc ở tab Kênh chat & Liên thông của hồ sơ."
          />
        )}
        {links.length > 0 && <LinksTable links={links} patients={patients} />}
      </Card>

      <Card
        title="Lịch sử Push ảnh qua kênh chat"
        subtitle="Ảnh đã push từ hồ sơ bệnh nhân, mới nhất ở trên."
      >
        {firstLoad && <ListSkeleton rows={2} />}
        {failed && <Muted>Chưa tải được lịch sử push ảnh.</Muted>}
        {data !== undefined && pushes.length === 0 && (
          <EmptyState
            title="Chưa push ảnh nào"
            hint="Push ảnh từ tab Ảnh trước / sau của hồ sơ bệnh nhân."
          />
        )}
        {pushes.length > 0 && <PushesTable pushes={pushes} links={links} patients={patients} />}
      </Card>
    </div>
  );
}
