/** The groups the accounts are in, by the names last seen; switch on the ones an account listens to. */
import { useEffect, useState } from "react";

import { messageOf, zalo } from "../client";
import { toggledIds } from "../logic";
import { PagingProvider, usePaged } from "../paging";
import { AccountPicker, useAccounts } from "../parts";
import { ui } from "../sdk";
import type { Account, Group, GroupMetaUpdate } from "../types";

type StatusFilter = "all" | "report" | "listening" | "allowed";

const STATUS_FILTER_OPTIONS: readonly { value: StatusFilter; label: string }[] = [
  { value: "all", label: "Mọi trạng thái" },
  { value: "report", label: "Đang nhận báo cáo AI" },
  { value: "listening", label: "Đang lắng nghe" },
  { value: "allowed", label: "Được phép trả lời" },
];

function normalizeSearchText(value: string): string {
  return value
    .normalize("NFD")
    .replace(/[\u0300-\u036f]/g, "")
    .replace(/[đĐ]/g, "d")
    .toLowerCase()
    .trim();
}

export function GroupsPage() {
  const { accounts, error: accountsError, reload: reloadAccounts } = useAccounts();
  const [accountId, setAccountId] = useState("");
  const [search, setSearch] = useState("");
  const [statusFilter, setStatusFilter] = useState<StatusFilter>("all");
  const [groups, setGroups] = useState<Group[] | null>(null);
  const [syncing, setSyncing] = useState(false);
  const [error, setError] = useState("");

  useEffect(() => {
    let stale = false;
    zalo.groups(accountId || undefined).then(
      (found) => !stale && setGroups(found),
      (err: unknown) => !stale && setError(messageOf(err)),
    );
    return () => {
      stale = true;
    };
  }, [accountId]);

  async function handleSync() {
    setSyncing(true);
    try {
      const fresh = await zalo.syncGroups(accountId || undefined);
      setGroups(fresh);
      setError("");
    } catch (err) {
      setError(messageOf(err));
    } finally {
      setSyncing(false);
    }
  }

  async function listen(account: Account, threadId: string, listening: boolean) {
    try {
      await zalo.update(account.id, { listen_group_ids: toggledIds(account.listen_group_ids, threadId, listening) });
      await reloadAccounts();
      setError("");
    } catch (err) {
      setError(messageOf(err));
    }
  }

  async function allow(account: Account, threadId: string, allowed: boolean) {
    try {
      await zalo.update(account.id, {
        group_allowlist: {
          mode: account.group_allowlist.mode,
          group_ids: toggledIds(account.group_allowlist.group_ids, threadId, allowed),
        },
      });
      await reloadAccounts();
      setError("");
    } catch (err) {
      setError(messageOf(err));
    }
  }

  async function updateGroupMeta(group: Group, body: GroupMetaUpdate) {
    try {
      const updated = await zalo.updateGroup(group.account_id, group.thread_id, body);
      setGroups((prev) =>
        prev
          ? prev.map((item) =>
              item.account_id === group.account_id && item.thread_id === group.thread_id ? updated : item,
            )
          : prev,
      );
      setError("");
    } catch (err) {
      setError(messageOf(err));
    }
  }

  const byId = new Map((accounts ?? []).map((a) => [a.id, a]));
  const normalizedQuery = normalizeSearchText(search);
  const tokens = normalizedQuery ? normalizedQuery.split(/\s+/).filter(Boolean) : [];
  const filteredGroups = (groups ?? []).filter((g) => {
    if (statusFilter === "report" && !g.report_enabled) return false;
    if (statusFilter === "listening" && !byId.get(g.account_id)?.listen_group_ids.includes(g.thread_id)) return false;
    if (statusFilter === "allowed") {
      const acc = byId.get(g.account_id);
      if (!acc || (acc.group_allowlist.mode !== "all" && !acc.group_allowlist.group_ids.includes(g.thread_id))) {
        return false;
      }
    }
    if (tokens.length === 0) return true;
    const haystack = normalizeSearchText(
      `${g.name} ${g.thread_id} ${g.description ?? ""} ${byId.get(g.account_id)?.label ?? ""} ${g.account_id}`,
    );
    return tokens.every((token) => haystack.includes(token));
  });
  const isFiltering = normalizedQuery !== "" || statusFilter !== "all";
  const latestByKey = new Map((groups ?? []).map((g) => [`${g.account_id}:${g.thread_id}`, g]));
  const listened = (groups ?? []).filter((g) => byId.get(g.account_id)?.listen_group_ids.includes(g.thread_id)).length;
  const reportEnabledCount = (groups ?? []).filter((g) => Boolean(g.report_enabled)).length;
  return (
    <PagingProvider>
      <div>
        <ui.PageHeader
          title="Nhóm Zalo"
          subtitle="Quản lý từng nhóm: lắng nghe (agent ghi nhớ tin của nhóm), cho phép trả lời (với tài khoản đặt 'chỉ trả lời nhóm trong danh sách'), nhận báo cáo AI và mô tả chủ đề nhóm."
          aside={
            <ui.Button variant="secondary" busy={syncing} onClick={() => void handleSync()}>
              Đồng bộ nhóm từ Zalo
            </ui.Button>
          }
        />
        {(error || accountsError) && <ui.Notice tone="danger">{error || accountsError}</ui.Notice>}
        <div className="mb-4 grid gap-3 sm:grid-cols-[1fr_14rem_14rem]">
          <ui.Input
            type="search"
            aria-label="Tìm nhóm Zalo"
            placeholder="Tìm theo tên nhóm, chủ đề hoặc thread ID..."
            value={search}
            onChange={(e) => setSearch(e.target.value)}
          />
          <ui.Select
            aria-label="Lọc trạng thái nhóm"
            value={statusFilter}
            onChange={(e) => setStatusFilter(e.target.value as StatusFilter)}
            options={STATUS_FILTER_OPTIONS}
          />
          <AccountPicker accounts={accounts ?? []} value={accountId} all="Mọi tài khoản" onChange={setAccountId} />
        </div>
        <ui.Card>
          {groups?.length === 0 && (
            <ui.Empty>
              Chưa có nhóm nào. Bấm "Đồng bộ nhóm từ Zalo" ngay sau khi tài khoản cá nhân đã đăng nhập QR, hoặc chờ tin
              nhắn đầu tiên của nhóm đó.
            </ui.Empty>
          )}
          {groups !== null && groups.length > 0 && filteredGroups.length === 0 && (
            <ui.Empty>
              <span className="flex flex-col items-center gap-3">
                <span>Không tìm thấy nhóm nào khớp từ khóa hoặc bộ lọc hiện tại.</span>
                <ui.Button
                  type="button"
                  variant="secondary"
                  onClick={() => {
                    setSearch("");
                    setStatusFilter("all");
                  }}
                >
                  Xóa bộ lọc
                </ui.Button>
              </span>
            </ui.Empty>
          )}
          {groups !== null && filteredGroups.length > 0 && (
            <GroupList
              groups={filteredGroups}
              latestByKey={latestByKey}
              scope={`${accountId}|${normalizedQuery}|${statusFilter}`}
              byId={byId}
              onListen={listen}
              onAllow={allow}
              onUpdateMeta={updateGroupMeta}
            />
          )}
        </ui.Card>
        {groups !== null && groups.length > 0 && (
          <p className="mt-3 text-label text-ink-soft">
            {isFiltering && `Hiển thị ${filteredGroups.length}/${groups.length} nhóm · `}
            Đang nghe {listened}/{groups.length} nhóm · Nhận báo cáo AI {reportEnabledCount}/{groups.length} nhóm. Nhóm
            tắt: tin không được lưu. Việc trả lời theo cài đặt của tài khoản: mọi nhóm, hoặc chỉ nhóm được bật "Cho trả
            lời".
          </p>
        )}
      </div>
    </PagingProvider>
  );
}

/** The groups of the page, five at first and five more each time the page is scrolled to the end of the list. */
function GroupList({
  groups,
  latestByKey,
  scope,
  byId,
  onListen,
  onAllow,
  onUpdateMeta,
}: {
  groups: readonly Group[];
  latestByKey: ReadonlyMap<string, Group>;
  scope: string;
  byId: ReadonlyMap<string, Account>;
  onListen: (account: Account, threadId: string, listening: boolean) => Promise<void>;
  onAllow: (account: Account, threadId: string, allowed: boolean) => Promise<void>;
  onUpdateMeta: (group: Group, body: GroupMetaUpdate) => Promise<void>;
}) {
  const { shown, hasNext, endRef } = usePaged(["groups-page", scope], groups);
  return (
    <>
      <ul className="divide-y divide-line">
        {shown.map((g) => {
          const key = `${g.account_id}:${g.thread_id}`;
          const liveGroup = latestByKey.get(key) ?? g;
          return (
            <GroupRow
              key={key}
              group={liveGroup}
              account={byId.get(liveGroup.account_id)}
              onListen={onListen}
              onAllow={onAllow}
              onUpdateMeta={onUpdateMeta}
            />
          );
        })}
      </ul>
      {hasNext && (
        <div ref={endRef} className="py-3 text-center text-label text-ink-soft">
          Kéo xuống để xem thêm
        </div>
      )}
    </>
  );
}

function GroupRow({
  group,
  account,
  onListen,
  onAllow,
  onUpdateMeta,
}: {
  group: Group;
  account: Account | undefined;
  onListen: (account: Account, threadId: string, listening: boolean) => Promise<void>;
  onAllow: (account: Account, threadId: string, allowed: boolean) => Promise<void>;
  onUpdateMeta: (group: Group, body: GroupMetaUpdate) => Promise<void>;
}) {
  const name = group.name || "(không tên)";
  const reportEnabled = Boolean(group.report_enabled);
  const [draftDesc, setDraftDesc] = useState(group.description ?? "");
  const [savingDesc, setSavingDesc] = useState(false);
  const [togglingReport, setTogglingReport] = useState(false);

  useEffect(() => {
    setDraftDesc(group.description ?? "");
  }, [group.description]);

  const descUnchanged = draftDesc.trim() === (group.description ?? "").trim();

  async function handleToggleReport(next: boolean) {
    setTogglingReport(true);
    try {
      await onUpdateMeta(group, { report_enabled: next });
    } finally {
      setTogglingReport(false);
    }
  }

  async function handleSaveDesc() {
    if (descUnchanged || savingDesc) return;
    setSavingDesc(true);
    try {
      await onUpdateMeta(group, { description: draftDesc.trim() });
    } finally {
      setSavingDesc(false);
    }
  }

  return (
    <li className="flex flex-col gap-3 py-3">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <span className="min-w-0">
          <span className="flex flex-wrap items-center gap-2">
            <span className="font-medium break-words text-ink">{name}</span>
            {reportEnabled && <ui.Badge tone="success">Nhận báo cáo</ui.Badge>}
          </span>
          <span className="block text-label break-all text-ink-soft">
            <span className="font-mono">{group.thread_id}</span> · {account?.label ?? group.account_id}
          </span>
        </span>
        <span className="flex flex-wrap items-center gap-4">
          {account && account.group_allowlist.mode === "list" && (
            <span className="flex items-center gap-2 text-label text-ink-soft">
              Cho trả lời
              <ui.Toggle
                checked={account.group_allowlist.group_ids.includes(group.thread_id)}
                label={`Cho trả lời trong nhóm ${name}`}
                onChange={(allowed) => void onAllow(account, group.thread_id, allowed)}
              />
            </span>
          )}
          {account && (
            <span className="flex items-center gap-2 text-label text-ink-soft">
              Lắng nghe
              <ui.Toggle
                checked={account.listen_group_ids.includes(group.thread_id)}
                label={`Lắng nghe nhóm ${name}`}
                onChange={(listening) => void onListen(account, group.thread_id, listening)}
              />
            </span>
          )}
          <span className="flex items-center gap-2 text-label text-ink-soft">
            Nhận báo cáo AI
            <ui.Toggle
              checked={reportEnabled}
              disabled={togglingReport}
              label={`Nhận báo cáo AI cho nhóm ${name}`}
              onChange={(next) => void handleToggleReport(next)}
            />
          </span>
        </span>
      </div>
      <div className="flex flex-col gap-2 sm:flex-row sm:items-center">
        <div className="min-w-0 flex-1">
          <ui.Input
            type="text"
            maxLength={500}
            aria-label={`Mô tả chủ đề nhóm ${name}`}
            placeholder="Mô tả chủ đề nhóm cho Trợ lý AI (VD: Báo cáo doanh thu, Kế toán, Điều phối dự án, Vận hành...)"
            value={draftDesc}
            onChange={(e) => setDraftDesc(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter") {
                e.preventDefault();
                void handleSaveDesc();
              }
            }}
          />
        </div>
        <ui.Button
          type="button"
          variant="secondary"
          busy={savingDesc}
          disabled={descUnchanged}
          className="shrink-0"
          onClick={() => void handleSaveDesc()}
        >
          Lưu mô tả
        </ui.Button>
      </div>
    </li>
  );
}
