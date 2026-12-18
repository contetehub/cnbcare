/** Unified group matrix picker for Zalo listening and reply allowlist settings. */
import { useEffect, useMemo, useState } from "react";

import { type Item, initialsOf, matching, parseManualIds, setManyIds, toggledIds } from "./logic";
import { ui } from "./sdk";

const INITIAL_VISIBLE = 40;
const LOAD_MORE_STEP = 60;
const MAX_COLLAPSED_CHIPS = 8;
const MANUAL_ID_PATTERN = /^[0-9a-zA-Z_-]{4,64}$/;

type GroupFilter = "all" | "listening" | "replying" | "off";

interface ActiveChip {
  id: string;
  name: string;
  listen: boolean;
  reply: boolean;
}

/** Props for {@link GroupMatrixPicker}. */
export interface GroupMatrixPickerProps {
  saved: boolean;
  canSync: boolean;
  syncing: boolean;
  onSync: () => void;
  items: readonly Item[];
  respondToGroups: boolean;
  groupAllowlistMode: "all" | "list";
  replyGroupIds: readonly string[];
  listenGroupIds: readonly string[];
  onChangeReplyGroups: (nextIds: string[]) => void;
  onChangeListenGroups: (nextIds: string[]) => void;
}

/** Renders a compact searchable matrix to toggle group listening and reply permissions together. */
export function GroupMatrixPicker({
  saved,
  canSync,
  syncing,
  onSync,
  items,
  respondToGroups,
  groupAllowlistMode,
  replyGroupIds,
  listenGroupIds,
  onChangeReplyGroups,
  onChangeListenGroups,
}: GroupMatrixPickerProps) {
  const [query, setQuery] = useState("");
  const [filter, setFilter] = useState<GroupFilter>("all");
  const [chipsExpanded, setChipsExpanded] = useState(false);
  const [visibleCount, setVisibleCount] = useState(INITIAL_VISIBLE);

  const showReplyColumn = respondToGroups && groupAllowlistMode === "list";
  const effectiveFilter: GroupFilter = !showReplyColumn && filter === "replying" ? "all" : filter;

  useEffect(() => {
    if (!showReplyColumn && filter === "replying") {
      setFilter("all");
    }
  }, [showReplyColumn, filter]);

  useEffect(() => {
    setVisibleCount(INITIAL_VISIBLE);
  }, [query, effectiveFilter]);

  const listenSet = useMemo(() => new Set(listenGroupIds), [listenGroupIds]);
  const replySet = useMemo(() => new Set(replyGroupIds), [replyGroupIds]);

  const allItems = useMemo(() => {
    const seen = new Set(items.map((item) => item.id));
    const extras: Item[] = [];
    const appendMissing = (id: string) => {
      if (seen.has(id)) return;
      seen.add(id);
      extras.push({ id, name: id });
    };
    for (const id of listenGroupIds) appendMissing(id);
    if (showReplyColumn) {
      for (const id of replyGroupIds) appendMissing(id);
    }
    return extras.length === 0 ? items : [...items, ...extras];
  }, [items, listenGroupIds, replyGroupIds, showReplyColumn]);

  const activeChips = useMemo<ActiveChip[]>(() => {
    const result: ActiveChip[] = [];
    for (const item of allItems) {
      const listen = listenSet.has(item.id);
      const reply = showReplyColumn && replySet.has(item.id);
      if (listen || reply) {
        result.push({ id: item.id, name: item.name, listen, reply });
      }
    }
    return result;
  }, [allItems, listenSet, replySet, showReplyColumn]);

  const counts = useMemo(() => {
    let listenCount = 0;
    let replyCount = 0;
    let offCount = 0;
    for (const item of allItems) {
      const listen = listenSet.has(item.id);
      const reply = showReplyColumn && replySet.has(item.id);
      if (listen) listenCount += 1;
      if (reply) replyCount += 1;
      if (!listen && !reply) offCount += 1;
    }
    return { listenCount, replyCount, offCount };
  }, [allItems, listenSet, replySet, showReplyColumn]);

  const parsedManualIds = useMemo(() => {
    const unique: string[] = [];
    const seen = new Set<string>();
    for (const rawId of parseManualIds(query)) {
      if (!MANUAL_ID_PATTERN.test(rawId) || seen.has(rawId)) continue;
      seen.add(rawId);
      unique.push(rawId);
    }
    return unique;
  }, [query]);

  const listenCandidateIds = useMemo(
    () => parsedManualIds.filter((id) => !listenSet.has(id)),
    [parsedManualIds, listenSet],
  );

  const bothCandidateIds = useMemo(
    () => (showReplyColumn ? parsedManualIds.filter((id) => !listenSet.has(id) || !replySet.has(id)) : []),
    [parsedManualIds, listenSet, replySet, showReplyColumn],
  );

  const filtered = useMemo(() => {
    const matched = matching(allItems, query);
    if (effectiveFilter === "all") return matched;
    if (effectiveFilter === "listening") return matched.filter((item) => listenSet.has(item.id));
    if (effectiveFilter === "replying") return matched.filter((item) => replySet.has(item.id));
    return matched.filter((item) => !listenSet.has(item.id) && !(showReplyColumn && replySet.has(item.id)));
  }, [allItems, query, effectiveFilter, listenSet, replySet, showReplyColumn]);

  const filteredIds = useMemo(() => filtered.map((item) => item.id), [filtered]);
  const filteredListenOnCount = useMemo(
    () => filteredIds.filter((id) => listenSet.has(id)).length,
    [filteredIds, listenSet],
  );
  const filteredReplyOnCount = useMemo(
    () => (showReplyColumn ? filteredIds.filter((id) => replySet.has(id)).length : 0),
    [filteredIds, replySet, showReplyColumn],
  );

  if (!saved) {
    return (
      <div className="rounded-tile border border-line bg-tile p-3 text-small text-ink-soft">
        Tạo tài khoản và đăng nhập trước. Sau khi đăng nhập, bấm Đồng bộ nhóm từ Zalo để chọn nhanh nhóm lắng nghe và
        nhóm trả lời.
      </div>
    );
  }

  const visibleChips = chipsExpanded ? activeChips : activeChips.slice(0, MAX_COLLAPSED_CHIPS);
  const extraChipCount = Math.max(0, activeChips.length - MAX_COLLAPSED_CHIPS);
  const visibleItems = filtered.slice(0, visibleCount);
  const remainingCount = filtered.length - visibleItems.length;

  function handleRemoveChip(id: string) {
    if (listenSet.has(id)) {
      onChangeListenGroups(toggledIds(listenGroupIds, id, false));
    }
    if (showReplyColumn && replySet.has(id)) {
      onChangeReplyGroups(toggledIds(replyGroupIds, id, false));
    }
  }

  function handleQuickAddListen() {
    if (listenCandidateIds.length === 0) return;
    onChangeListenGroups(setManyIds(listenGroupIds, listenCandidateIds, true));
    setQuery("");
  }

  function handleQuickAddBoth() {
    if (!showReplyColumn || bothCandidateIds.length === 0) return;
    onChangeListenGroups(setManyIds(listenGroupIds, bothCandidateIds, true));
    onChangeReplyGroups(setManyIds(replyGroupIds, bothCandidateIds, true));
    setQuery("");
  }

  const filterButtons: readonly { key: GroupFilter; label: string }[] = showReplyColumn
    ? [
        { key: "all", label: `Tất cả (${allItems.length})` },
        { key: "listening", label: `Đang nghe (${counts.listenCount})` },
        { key: "replying", label: `Được trả lời (${counts.replyCount})` },
        { key: "off", label: `Chưa bật (${counts.offCount})` },
      ]
    : [
        { key: "all", label: `Tất cả (${allItems.length})` },
        { key: "listening", label: `Đang nghe (${counts.listenCount})` },
        { key: "off", label: `Chưa bật (${counts.offCount})` },
      ];

  return (
    <div className="space-y-3">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex flex-wrap items-center gap-2">
          <ui.Badge tone="info">Lắng nghe: {listenGroupIds.length} nhóm</ui.Badge>
          {!respondToGroups && <ui.Badge>Trả lời nhóm: Đang tắt</ui.Badge>}
          {respondToGroups && groupAllowlistMode === "all" && <ui.Badge tone="success">Trả lời: Mọi nhóm</ui.Badge>}
          {showReplyColumn && <ui.Badge tone="success">Cho trả lời: {replyGroupIds.length} nhóm</ui.Badge>}
        </div>
        <ui.Button type="button" variant="secondary" busy={syncing} disabled={!canSync} onClick={onSync}>
          Đồng bộ nhóm từ Zalo
        </ui.Button>
      </div>

      {activeChips.length > 0 && (
        <div className="space-y-2 rounded-tile border border-brand-200 bg-brand-50 p-3">
          <div className="flex items-center justify-between gap-2">
            <span className="text-micro font-semibold tracking-wider text-heading uppercase">
              Nhóm đang bật ({activeChips.length})
            </span>
          </div>
          <div className="flex flex-wrap items-center gap-1.5">
            {visibleChips.map((chip) => {
              const roleTag = chip.listen && chip.reply ? "Nghe + TL" : chip.listen ? "Nghe" : "TL";
              return (
                <span
                  key={chip.id}
                  className="inline-flex items-center gap-1.5 rounded-pill border border-brand-200 bg-surface px-2.5 py-0.5 text-label text-ink"
                >
                  <span className="truncate font-medium" style={{ maxWidth: "16rem" }} title={chip.name}>
                    {chip.name}
                  </span>
                  <span className="rounded-pill bg-tile px-1.5 py-0.5 text-micro font-medium text-heading">
                    {roleTag}
                  </span>
                  <button
                    type="button"
                    aria-label={`Tắt nhóm ${chip.name}`}
                    onClick={() => handleRemoveChip(chip.id)}
                    className="rounded-pill px-1 text-small leading-none text-ink-soft hover:bg-tile hover:text-heading"
                  >
                    ×
                  </button>
                </span>
              );
            })}
            {extraChipCount > 0 && (
              <button
                type="button"
                onClick={() => setChipsExpanded((prev) => !prev)}
                className="rounded-pill border border-brand-200 bg-surface px-2.5 py-0.5 text-label font-medium text-heading hover:bg-tile"
              >
                {chipsExpanded ? "Thu gọn" : `+${extraChipCount} nhóm nữa`}
              </button>
            )}
          </div>
        </div>
      )}

      <div className="space-y-2">
        <div className="flex items-center gap-2">
          <input
            type="search"
            aria-label="Tìm nhanh không dấu theo tên nhóm hoặc dán Thread ID"
            placeholder="Tìm nhanh không dấu theo tên nhóm hoặc dán Thread ID..."
            className={ui.FIELD_CLASS}
            value={query}
            onChange={(e) => setQuery(e.target.value)}
          />
          {query.length > 0 && (
            <ui.Button type="button" variant="secondary" onClick={() => setQuery("")}>
              Xóa
            </ui.Button>
          )}
        </div>

        {(listenCandidateIds.length > 0 || bothCandidateIds.length > 0) && (
          <div className="flex flex-wrap items-center gap-2">
            {listenCandidateIds.length > 0 && (
              <ui.Button type="button" variant="secondary" onClick={handleQuickAddListen}>
                + Bật Nghe ({listenCandidateIds.length})
              </ui.Button>
            )}
            {showReplyColumn && bothCandidateIds.length > 0 && (
              <ui.Button type="button" variant="primary" onClick={handleQuickAddBoth}>
                + Bật Nghe &amp; Trả lời
              </ui.Button>
            )}
          </div>
        )}
      </div>

      <div className="space-y-2">
        <div className="flex flex-wrap items-center gap-1.5" role="group" aria-label="Lọc nhanh nhóm Zalo">
          {filterButtons.map((btn) => {
            const selected = effectiveFilter === btn.key;
            return (
              <button
                key={btn.key}
                type="button"
                aria-pressed={selected}
                onClick={() => setFilter(btn.key)}
                className={`rounded-pill border px-2.5 py-1 text-label transition-colors ${
                  selected
                    ? "border-brand-200 bg-brand-50 font-semibold text-heading"
                    : "border-line bg-surface text-ink-soft hover:bg-tile"
                }`}
              >
                {btn.label}
              </button>
            );
          })}
        </div>

        <div className="flex flex-wrap items-center gap-1.5">
          <button
            type="button"
            disabled={filteredIds.length === 0 || filteredListenOnCount === filteredIds.length}
            onClick={() => onChangeListenGroups(setManyIds(listenGroupIds, filteredIds, true))}
            className="rounded-control border border-line bg-surface px-2.5 py-1 text-label font-medium text-ink transition-colors hover:bg-tile disabled:cursor-not-allowed disabled:opacity-50"
          >
            Bật nghe ({filteredIds.length})
          </button>
          <button
            type="button"
            disabled={filteredListenOnCount === 0}
            onClick={() => onChangeListenGroups(setManyIds(listenGroupIds, filteredIds, false))}
            className="rounded-control border border-line bg-surface px-2.5 py-1 text-label font-medium text-ink transition-colors hover:bg-tile disabled:cursor-not-allowed disabled:opacity-50"
          >
            Tắt nghe
          </button>
          {showReplyColumn && (
            <>
              <button
                type="button"
                disabled={filteredIds.length === 0 || filteredReplyOnCount === filteredIds.length}
                onClick={() => onChangeReplyGroups(setManyIds(replyGroupIds, filteredIds, true))}
                className="rounded-control border border-line bg-surface px-2.5 py-1 text-label font-medium text-ink transition-colors hover:bg-tile disabled:cursor-not-allowed disabled:opacity-50"
              >
                Bật trả lời ({filteredIds.length})
              </button>
              <button
                type="button"
                disabled={filteredReplyOnCount === 0}
                onClick={() => onChangeReplyGroups(setManyIds(replyGroupIds, filteredIds, false))}
                className="rounded-control border border-line bg-surface px-2.5 py-1 text-label font-medium text-ink transition-colors hover:bg-tile disabled:cursor-not-allowed disabled:opacity-50"
              >
                Tắt trả lời
              </button>
            </>
          )}
        </div>
      </div>

      <div
        role="region"
        aria-label="Bảng nhóm Zalo"
        className="overflow-y-auto rounded-tile border border-line bg-surface"
        style={{ maxHeight: "min(44dvh, 360px)" }}
      >
        <div className="sticky top-0 z-10 flex items-center justify-between gap-3 border-b border-line bg-table-head px-3 py-2 text-micro font-semibold tracking-wider text-ink-soft uppercase">
          <span className="min-w-0 truncate">Nhóm Zalo ({filtered.length})</span>
          <div className="flex shrink-0 items-center gap-5">
            <span className="w-20 text-center">Lắng nghe</span>
            {showReplyColumn && <span className="w-20 text-center">Trả lời</span>}
          </div>
        </div>

        {allItems.length === 0 ? (
          <p className="px-3 py-6 text-center text-small text-ink-soft">
            Chưa có nhóm nào. Bấm Đồng bộ nhóm từ Zalo hoặc dán Thread ID vào ô tìm kiếm ở trên.
          </p>
        ) : filtered.length === 0 ? (
          <div className="flex flex-col items-center gap-2 px-3 py-6 text-center text-small text-ink-soft">
            <span>Không có nhóm nào khớp bộ lọc hiện tại.</span>
            <button
              type="button"
              onClick={() => {
                setQuery("");
                setFilter("all");
              }}
              className="rounded-control border border-line bg-tile px-3 py-1 text-label font-medium text-heading hover:bg-brand-50"
            >
              Xóa bộ lọc
            </button>
          </div>
        ) : (
          <>
            <ul className="divide-y divide-line">
              {visibleItems.map((item) => {
                const isListening = listenSet.has(item.id);
                const isReplying = showReplyColumn && replySet.has(item.id);
                const isActive = isListening || isReplying;
                return (
                  <li
                    key={item.id}
                    className={`flex items-center justify-between gap-3 px-3 py-2 transition-colors ${
                      isActive ? "bg-brand-50" : "bg-surface hover:bg-tile"
                    }`}
                  >
                    <div className="flex min-w-0 flex-1 items-center gap-2">
                      <span
                        aria-hidden="true"
                        className={`flex shrink-0 items-center justify-center rounded-pill border text-micro font-semibold ${
                          isActive
                            ? "border-brand-200 bg-surface text-heading"
                            : "border-line bg-tile text-ink-soft"
                        }`}
                        style={{ width: "2rem", height: "2rem" }}
                      >
                        {initialsOf(item.name)}
                      </span>
                      <div className="min-w-0 flex-1">
                        <p className="truncate text-small font-medium text-ink" title={item.name}>
                          {item.name}
                        </p>
                        <p className="truncate font-mono text-micro text-ink-soft" title={item.id}>
                          {item.id}
                        </p>
                      </div>
                    </div>

                    <div className="flex shrink-0 items-center gap-5">
                      <div className="flex w-20 justify-center">
                        <ui.Toggle
                          checked={isListening}
                          label={`Lắng nghe nhóm ${item.name}`}
                          onChange={(next) => onChangeListenGroups(toggledIds(listenGroupIds, item.id, next))}
                        />
                      </div>
                      {showReplyColumn && (
                        <div className="flex w-20 justify-center">
                          <ui.Toggle
                            checked={isReplying}
                            label={`Cho trả lời nhóm ${item.name}`}
                            onChange={(next) => onChangeReplyGroups(toggledIds(replyGroupIds, item.id, next))}
                          />
                        </div>
                      )}
                    </div>
                  </li>
                );
              })}
            </ul>

            {remainingCount > 0 && (
              <div className="border-t border-line bg-surface p-2 text-center">
                <button
                  type="button"
                  onClick={() => setVisibleCount((count) => count + LOAD_MORE_STEP)}
                  className="w-full rounded-control border border-line bg-tile px-3 py-1.5 text-label font-medium text-heading transition-colors hover:bg-brand-50"
                >
                  Xem thêm {Math.min(LOAD_MORE_STEP, remainingCount)} nhóm (còn {remainingCount})
                </button>
              </div>
            )}
          </>
        )}
      </div>
    </div>
  );
}
