/** Smart pickers with accent-insensitive search, status filters, bulk actions, and fixed scroll viewports. */
import { useMemo, useState } from "react";

import { type Item, initialsOf, matching, parseManualIds, setManyIds, toggledIds } from "./logic";
import { ui } from "./sdk";

type FilterStatus = "all" | "on" | "off";

const INITIAL_VISIBLE = 40;
const VISIBLE_STEP = 60;
const CHIPS_PREVIEW = 8;
const MANUAL_ID_PATTERN = /^[0-9a-zA-Z_-]{4,64}$/;

export interface PeopleAllowlistPickerProps {
  saved: boolean;
  items: readonly Item[];
  chosen: readonly string[];
  totalContactsLoaded: number;
  contactsCap: number;
  onChange: (nextChosen: string[]) => void;
}

export interface ToolAccessPickerProps {
  availableTools: readonly string[];
  disabledTools: readonly string[];
  onChangeDisabled: (nextDisabled: string[]) => void;
}

function FilterTabs({
  label,
  value,
  options,
  onChange,
}: {
  label: string;
  value: FilterStatus;
  options: readonly { value: FilterStatus; text: string }[];
  onChange: (next: FilterStatus) => void;
}) {
  return (
    <div role="group" aria-label={label} className="flex flex-wrap gap-1.5">
      {options.map((opt) => {
        const active = value === opt.value;
        return (
          <button
            key={opt.value}
            type="button"
            aria-pressed={active}
            onClick={() => onChange(opt.value)}
            className={`rounded-pill border px-2.5 py-1 text-label font-medium transition-colors ${
              active
                ? "border-brand-200 bg-brand-50 text-heading"
                : "border-line bg-surface text-ink-soft hover:bg-tile hover:text-ink"
            }`}
          >
            {opt.text}
          </button>
        );
      })}
    </div>
  );
}

export function PeopleAllowlistPicker(props: PeopleAllowlistPickerProps) {
  if (!props.saved) {
    return (
      <div className="rounded-tile border border-line bg-tile p-3 text-small text-ink-soft">
        Tạo tài khoản và đăng nhập trước. Người nhắn tới và bạn bè của nick sẽ hiện ở đây để bạn bật nhanh.
      </div>
    );
  }
  return <PeopleAllowlistPickerBody {...props} />;
}

function PeopleAllowlistPickerBody({
  items,
  chosen,
  totalContactsLoaded,
  contactsCap,
  onChange,
}: PeopleAllowlistPickerProps) {
  const [query, setQuery] = useState("");
  const [status, setStatus] = useState<FilterStatus>("all");
  const [visibleCount, setVisibleCount] = useState(INITIAL_VISIBLE);
  const [showAllChips, setShowAllChips] = useState(false);

  const chosenSet = useMemo(() => new Set(chosen), [chosen]);

  const nameById = useMemo(() => {
    const map = new Map<string, string>();
    for (const item of items) {
      map.set(item.id, item.name);
    }
    return map;
  }, [items]);

  const onCount = useMemo(
    () => items.reduce((count, item) => count + (chosenSet.has(item.id) ? 1 : 0), 0),
    [items, chosenSet],
  );

  const candidateIds = useMemo(() => {
    const seen = new Set<string>();
    const ids: string[] = [];
    for (const token of parseManualIds(query)) {
      if (MANUAL_ID_PATTERN.test(token) && !chosenSet.has(token) && !seen.has(token)) {
        seen.add(token);
        ids.push(token);
      }
    }
    return ids;
  }, [query, chosenSet]);

  const filtered = useMemo(() => {
    const matched = matching(items, query);
    if (status === "all") return matched;
    if (status === "on") return matched.filter((item) => chosenSet.has(item.id));
    return matched.filter((item) => !chosenSet.has(item.id));
  }, [items, query, status, chosenSet]);

  const filteredOnCount = useMemo(
    () => filtered.reduce((count, item) => count + (chosenSet.has(item.id) ? 1 : 0), 0),
    [filtered, chosenSet],
  );

  function updateQuery(next: string) {
    setQuery(next);
    setVisibleCount(INITIAL_VISIBLE);
  }

  function updateStatus(next: FilterStatus) {
    setStatus(next);
    setVisibleCount(INITIAL_VISIBLE);
  }

  function clearFilters() {
    setQuery("");
    setStatus("all");
    setVisibleCount(INITIAL_VISIBLE);
  }

  function handleQuickAdd() {
    if (candidateIds.length === 0) return;
    onChange(setManyIds(chosen, candidateIds, true));
    updateQuery("");
  }

  const expandedChips = showAllChips && chosen.length > CHIPS_PREVIEW;
  const visibleChips = expandedChips ? chosen : chosen.slice(0, CHIPS_PREVIEW);
  const hiddenChipCount = chosen.length - CHIPS_PREVIEW;

  const visibleItems = filtered.slice(0, visibleCount);
  const remainingCount = filtered.length - visibleItems.length;
  const nextBatchCount = Math.min(VISIBLE_STEP, remainingCount);
  const firstCandidate = candidateIds[0];

  return (
    <div className="space-y-2.5">
      {chosen.length > 0 && (
        <div className="space-y-2 rounded-tile border border-brand-200 bg-brand-50 p-3">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <span className="text-small font-medium text-heading">
              Đang cho phép trả lời: {chosen.length} người
            </span>
            <button
              type="button"
              onClick={() => onChange([])}
              className="text-label font-medium text-danger hover:underline"
            >
              Bỏ chọn tất cả
            </button>
          </div>
          <div className="flex flex-wrap gap-1.5">
            {visibleChips.map((id) => {
              const label = nameById.get(id) ?? id;
              return (
                <span
                  key={id}
                  className="inline-flex max-w-full items-center gap-1 rounded-pill border border-brand-200 bg-surface px-2.5 py-0.5 text-label text-ink"
                >
                  <span className="truncate">{label}</span>
                  <button
                    type="button"
                    aria-label={`Bỏ chọn ${label}`}
                    onClick={() => onChange(toggledIds(chosen, id, false))}
                    className="shrink-0 rounded-full px-1 text-ink-soft transition-colors hover:bg-tile hover:text-danger"
                  >
                    ×
                  </button>
                </span>
              );
            })}
            {hiddenChipCount > 0 && (
              <button
                type="button"
                onClick={() => setShowAllChips((prev) => !prev)}
                className="rounded-pill border border-brand-200 bg-surface px-2.5 py-0.5 text-label font-medium text-heading transition-colors hover:bg-tile"
              >
                {expandedChips ? "Thu gọn" : `+${hiddenChipCount} người nữa`}
              </button>
            )}
          </div>
        </div>
      )}

      <div className="flex items-center gap-2">
        <input
          type="search"
          aria-label="Tìm nhanh người theo tên hoặc dán User ID"
          placeholder="Tìm nhanh không dấu theo tên, hoặc dán User ID (cách nhau dấu phẩy)..."
          className={`${ui.FIELD_CLASS} min-w-0 flex-1`}
          value={query}
          onChange={(e) => updateQuery(e.target.value)}
        />
        {query.length > 0 && (
          <ui.Button variant="secondary" className="shrink-0" onClick={() => updateQuery("")}>
            Xóa
          </ui.Button>
        )}
      </div>

      {candidateIds.length > 0 && (
        <button
          type="button"
          onClick={handleQuickAdd}
          className="flex w-full items-center justify-between gap-2 rounded-control border border-brand-200 bg-brand-50 px-3 py-2 text-left text-small font-medium text-heading transition-colors hover:bg-tile"
        >
          <span className="truncate">
            + Bật ngay{" "}
            {candidateIds.length === 1 && firstCandidate !== undefined
              ? `ID "${firstCandidate}"`
              : `${candidateIds.length} User ID vừa nhập`}
          </span>
        </button>
      )}

      <div className="flex flex-wrap items-center justify-between gap-2">
        <FilterTabs
          label="Lọc trạng thái người dùng"
          value={status}
          onChange={updateStatus}
          options={[
            { value: "all", text: `Tất cả (${items.length})` },
            { value: "on", text: `Đang bật (${onCount})` },
            { value: "off", text: `Chưa bật (${items.length - onCount})` },
          ]}
        />
        <div className="flex flex-wrap items-center gap-1.5">
          <button
            type="button"
            disabled={filtered.length === 0 || filteredOnCount === filtered.length}
            onClick={() =>
              onChange(
                setManyIds(
                  chosen,
                  filtered.map((item) => item.id),
                  true,
                ),
              )
            }
            className="rounded-control border border-line bg-surface px-2.5 py-1 text-label font-medium text-ink transition-colors hover:bg-tile disabled:cursor-not-allowed disabled:opacity-50"
          >
            Bật hết đang lọc ({filtered.length})
          </button>
          <button
            type="button"
            disabled={filteredOnCount === 0}
            onClick={() =>
              onChange(
                setManyIds(
                  chosen,
                  filtered.map((item) => item.id),
                  false,
                ),
              )
            }
            className="rounded-control border border-line bg-surface px-2.5 py-1 text-label font-medium text-danger transition-colors hover:bg-tile disabled:cursor-not-allowed disabled:opacity-50"
          >
            Tắt đang lọc
          </button>
        </div>
      </div>

      <div
        role="list"
        aria-label="Danh sách người dùng"
        className="divide-y divide-line overflow-y-auto rounded-tile border border-line bg-surface"
        style={{ maxHeight: "min(44dvh, 360px)" }}
      >
        {visibleItems.length === 0 ? (
          <div className="space-y-2 p-4 text-center text-small text-ink-soft">
            <p>
              {items.length === 0
                ? "Chưa có ai nhắn tới hoặc bạn bè nào. Dán trực tiếp User ID vào ô ở trên để bật nhanh."
                : "Không tìm thấy người nào khớp điều kiện đang lọc."}
            </p>
            {(query.trim().length > 0 || status !== "all") && (
              <ui.Button variant="secondary" onClick={clearFilters}>
                Xóa bộ lọc
              </ui.Button>
            )}
          </div>
        ) : (
          <>
            {visibleItems.map((item) => {
              const isOn = chosenSet.has(item.id);
              return (
                <div
                  key={item.id}
                  role="listitem"
                  className={`flex items-center justify-between gap-3 px-3 py-2 transition-colors ${
                    isOn ? "bg-brand-50" : "bg-surface hover:bg-tile"
                  }`}
                >
                  <button
                    type="button"
                    onClick={() => onChange(toggledIds(chosen, item.id, !isOn))}
                    className="flex min-w-0 flex-1 items-center gap-2.5 text-left"
                  >
                    <span
                      aria-hidden="true"
                      style={{ width: "2rem", height: "2rem" }}
                      className={`flex shrink-0 items-center justify-center rounded-full border text-micro font-medium ${
                        isOn
                          ? "border-brand-200 bg-surface text-heading"
                          : "border-line bg-tile text-ink-soft"
                      }`}
                    >
                      {initialsOf(item.name)}
                    </span>
                    <span className="min-w-0 flex-1">
                      <span className="block truncate text-small font-medium text-ink">{item.name}</span>
                      <span className="block truncate font-mono text-micro text-ink-soft">{item.id}</span>
                    </span>
                  </button>
                  <ui.Toggle
                    checked={isOn}
                    label={item.name}
                    onChange={(next) => onChange(toggledIds(chosen, item.id, next))}
                  />
                </div>
              );
            })}
            {remainingCount > 0 && (
              <div className="bg-canvas p-2 text-center">
                <button
                  type="button"
                  onClick={() => setVisibleCount((prev) => prev + VISIBLE_STEP)}
                  className="w-full rounded-control border border-line bg-surface px-3 py-1.5 text-label font-medium text-heading transition-colors hover:bg-tile"
                >
                  Xem thêm {nextBatchCount} người (còn {remainingCount})
                </button>
              </div>
            )}
          </>
        )}
      </div>

      {totalContactsLoaded >= contactsCap && (
        <p className="text-label text-ink-soft">
          Đang tải {totalContactsLoaded} liên hệ gần nhất (giới hạn {contactsCap}). Bạn có thể dán trực tiếp User ID ở ô trên hoặc xem thêm ở trang Danh bạ Zalo.
        </p>
      )}
    </div>
  );
}

export function ToolAccessPicker({
  availableTools,
  disabledTools,
  onChangeDisabled,
}: ToolAccessPickerProps) {
  const [query, setQuery] = useState("");
  const [status, setStatus] = useState<FilterStatus>("all");

  const availableSet = useMemo(() => new Set(availableTools), [availableTools]);
  const disabledSet = useMemo(() => new Set(disabledTools), [disabledTools]);

  const allTools = useMemo(() => {
    const seen = new Set<string>();
    const merged: string[] = [];
    for (const tool of availableTools) {
      if (!seen.has(tool)) {
        seen.add(tool);
        merged.push(tool);
      }
    }
    for (const tool of disabledTools) {
      if (!seen.has(tool)) {
        seen.add(tool);
        merged.push(tool);
      }
    }
    return merged;
  }, [availableTools, disabledTools]);

  const toolItems = useMemo<Item[]>(() => allTools.map((tool) => ({ id: tool, name: tool })), [allTools]);

  const disabledCount = useMemo(
    () => allTools.reduce((count, tool) => count + (disabledSet.has(tool) ? 1 : 0), 0),
    [allTools, disabledSet],
  );
  const enabledCount = allTools.length - disabledCount;

  const filteredTools = useMemo(() => {
    const matched = matching(toolItems, query);
    if (status === "all") return matched;
    if (status === "on") return matched.filter((item) => !disabledSet.has(item.id));
    return matched.filter((item) => disabledSet.has(item.id));
  }, [toolItems, query, status, disabledSet]);

  function clearFilters() {
    setQuery("");
    setStatus("all");
  }

  return (
    <div className="space-y-2.5">
      <div className="flex items-center gap-2">
        <input
          type="search"
          aria-label="Tìm nhanh tool theo tên"
          placeholder="Tìm nhanh theo tên tool..."
          className={`${ui.FIELD_CLASS} min-w-0 flex-1`}
          value={query}
          onChange={(e) => setQuery(e.target.value)}
        />
        {query.length > 0 && (
          <ui.Button variant="secondary" className="shrink-0" onClick={() => setQuery("")}>
            Xóa
          </ui.Button>
        )}
      </div>

      <div className="flex flex-wrap items-center justify-between gap-2">
        <FilterTabs
          label="Lọc trạng thái tool"
          value={status}
          onChange={setStatus}
          options={[
            { value: "all", text: `Tất cả (${allTools.length})` },
            { value: "on", text: `Đang bật (${enabledCount})` },
            { value: "off", text: `Đang tắt (${disabledCount})` },
          ]}
        />
        <div className="flex flex-wrap items-center gap-1.5">
          <button
            type="button"
            disabled={disabledCount === 0}
            onClick={() => onChangeDisabled([])}
            className="rounded-control border border-line bg-surface px-2.5 py-1 text-label font-medium text-ink transition-colors hover:bg-tile disabled:cursor-not-allowed disabled:opacity-50"
          >
            Bật tất cả
          </button>
          <button
            type="button"
            disabled={allTools.length === 0 || enabledCount === 0}
            onClick={() => onChangeDisabled([...allTools])}
            className="rounded-control border border-line bg-surface px-2.5 py-1 text-label font-medium text-danger transition-colors hover:bg-tile disabled:cursor-not-allowed disabled:opacity-50"
          >
            Tắt tất cả
          </button>
        </div>
      </div>

      <div
        role="list"
        aria-label="Danh sách tool dùng được"
        className="grid gap-2 overflow-y-auto p-1 sm:grid-cols-2"
        style={{ maxHeight: "min(46dvh, 380px)" }}
      >
        {filteredTools.length === 0 ? (
          <div className="space-y-2 rounded-tile border border-line bg-surface p-4 text-center text-small text-ink-soft sm:col-span-2">
            <p>
              {allTools.length === 0
                ? "Chưa có tool nào khả dụng."
                : "Không tìm thấy tool nào khớp điều kiện đang lọc."}
            </p>
            {(query.trim().length > 0 || status !== "all") && (
              <ui.Button variant="secondary" onClick={clearFilters}>
                Xóa bộ lọc
              </ui.Button>
            )}
          </div>
        ) : (
          filteredTools.map((item) => {
            const tool = item.id;
            const isEnabled = !disabledSet.has(tool);
            const pluginOff = !availableSet.has(tool);
            return (
              <div
                key={tool}
                role="listitem"
                className={`flex items-center justify-between gap-3 rounded-tile border px-3 py-2.5 transition-colors hover:bg-tile ${
                  isEnabled ? "border-brand-200 bg-brand-50/40" : "border-line bg-surface"
                }`}
              >
                <button
                  type="button"
                  onClick={() => onChangeDisabled(toggledIds(disabledTools, tool, isEnabled))}
                  className="flex min-w-0 flex-1 flex-wrap items-center gap-2 text-left"
                >
                  <span title={tool} className="max-w-full truncate font-mono text-small text-ink">
                    {tool}
                  </span>
                  {pluginOff && <ui.Badge tone="warning">Plugin đang tắt</ui.Badge>}
                </button>
                <ui.Toggle
                  checked={isEnabled}
                  label={tool}
                  onChange={(next) => onChangeDisabled(toggledIds(disabledTools, tool, !next))}
                />
              </div>
            );
          })
        )}
      </div>
    </div>
  );
}
