/** Searchable, paged list of people or groups. */
import { usePagination } from "@mantine/hooks";
import { type CSSProperties, type ReactNode, type RefObject, useLayoutEffect, useMemo, useRef, useState } from "react";

import { type Item, searchEntries, searched, toggledIds } from "./logic";
import { useMedia } from "./parts";
import { ui } from "./sdk";

interface ChoiceColumn {
  key: string;
  label: string;
  chosen: readonly string[];
  onChange: (next: string[]) => void;
  disabled?: boolean;
  allOn?: boolean;
}

interface ChoicePickerProps {
  label: string;
  noun: string;
  items: readonly Item[];
  columns: readonly ChoiceColumn[];
  viewportRef: RefObject<HTMLDivElement | null>;
  searchPlaceholder?: string;
  empty: ReactNode;
  footnote?: ReactNode;
}

const ACTIVE = "*active";
const ALL = "*all";
const OFF = "*off";
const count = (n: number) => n.toLocaleString("vi-VN");
const ROW_HEIGHT = 40;

function selectionOf(columns: readonly ChoiceColumn[]) {
  return columns.map(({ key, chosen, disabled, allOn }) => ({ key, chosen: new Set(chosen), disabled, allOn }));
}

type Selection = ReturnType<typeof selectionOf>;

function isOn(column: Selection[number] | undefined, id: string) {
  return column !== undefined && !column.disabled && (column.allOn === true || column.chosen.has(id));
}

function isActive(selection: Selection, id: string) {
  return selection.some((column) => isOn(column, id));
}

const rowStyle: CSSProperties = {
  display: "grid",
  alignItems: "center",
  minHeight: 44,
  gap: 8,
  padding: "4px 10px",
};

export function ChoicePicker({
  label,
  noun,
  items,
  columns,
  viewportRef,
  searchPlaceholder = "Tìm theo tên hoặc ID",
  empty,
  footnote,
}: ChoicePickerProps) {
  const wide = useMedia("(min-width: 1024px)");
  const narrow = useMedia("(max-width: 639px)");
  const [desktopPageSize, setDesktopPageSize] = useState(5);
  const pageSize = wide ? desktopPageSize : 5;
  const [query, setQuery] = useState("");
  const [filterChoice, setFilter] = useState<string | null>(null);
  const [pageStart, setPageStart] = useState(0);
  const liveSelection = selectionOf(columns);
  const modeKey = JSON.stringify(columns.map(({ key, disabled, allOn }) => [key, Boolean(disabled), Boolean(allOn)]));
  // Refresh membership only on search, filter or a change to the account's answering mode.
  const [snapshot, setSnapshot] = useState(() => ({ modeKey, selection: liveSelection }));
  if (snapshot.modeKey !== modeKey) {
    setSnapshot({ modeKey, selection: liveSelection });
    setPageStart(0);
  }
  const filterSelection = snapshot.selection;
  const rootRef = useRef<HTMLDivElement>(null);
  const rowsRef = useRef<HTMLDivElement>(null);
  const pagerRef = useRef<HTMLDivElement>(null);
  const entries = useMemo(() => searchEntries(items), [items]);
  const found = useMemo(() => searched(entries, query), [entries, query]);
  const filter = filterChoice ?? (query.trim() ? ALL : ACTIVE);
  const hasItems = items.length > 0;

  useLayoutEffect(() => {
    const viewport = viewportRef.current;
    const root = rootRef.current;
    const rows = rowsRef.current;
    const pager = pagerRef.current;
    if (!wide || !viewport || !root || !rows || !pager) return;

    function measure() {
      if (!viewport || !rows || !pager) return;
      // Measure from the top of the first row at the dialog's unscrolled position.
      const rowsTop = rows.getBoundingClientRect().top - viewport.getBoundingClientRect().top + viewport.scrollTop;
      // Keep room for the count and a single row of page buttons even when there is only one page.
      const reserved = Math.max(58, pager.getBoundingClientRect().height) + 12;
      const fit = Math.floor((viewport.clientHeight - rowsTop - reserved) / ROW_HEIGHT);
      setDesktopPageSize(Math.max(3, Math.min(15, fit)));
    }

    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(viewport);
    observer.observe(root);
    observer.observe(pager);
    return () => observer.disconnect();
  }, [wide, hasItems, viewportRef]);

  const single = columns.length === 1;
  const matches = found.filter((item) => {
    if (filter === ALL) return true;
    if (filter === ACTIVE) return isActive(filterSelection, item.id);
    if (filter === OFF) return !isActive(filterSelection, item.id);
    const column = filterSelection.find((column) => column.key === filter);
    return isOn(column, item.id);
  });
  const activeCount = items.filter((item) => isActive(liveSelection, item.id)).length;
  const totalPages = Math.max(1, Math.ceil(matches.length / pageSize));
  const currentPage = Math.min(Math.floor(pageStart / pageSize) + 1, totalPages);
  const pagination = usePagination({
    total: totalPages,
    page: currentPage,
    siblings: narrow ? 0 : 1,
    onChange: (page) => setPageStart((page - 1) * pageSize),
  });
  const start = (currentPage - 1) * pageSize;
  const shown = matches.slice(start, start + pageSize);
  const pageButtonStyle: CSSProperties = {
    flex: `0 1 ${narrow ? 30 : 36}px`,
    minWidth: 0,
    minHeight: 32,
    height: 32,
    padding: 0,
  };
  const columnWidths = single ? "minmax(0, 1fr) 72px" : narrow ? "minmax(0, 1fr) 56px 72px" : "minmax(0, 1fr) 64px 76px";
  const grid = { ...rowStyle, gridTemplateColumns: columnWidths };
  const row = wide ? { ...grid, minHeight: ROW_HEIGHT, height: ROW_HEIGHT, padding: "3px 10px" } : grid;
  const options = [
    { value: ACTIVE, label: `Đang bật (${count(activeCount)})` },
    { value: ALL, label: `Tất cả (${count(items.length)})` },
    ...(!single ? columns.map((column, index) => ({
      value: column.key,
      label: `${column.label} (${count(items.filter((item) => isOn(liveSelection[index], item.id)).length)})`,
    })) : []),
    { value: OFF, label: `Chưa bật (${count(items.length - activeCount)})` },
  ];
  const hiddenMatches = filter !== ALL && query.trim() !== "" && matches.length === 0 && found.length > 0;
  const filterName = filter === ACTIVE ? "Đang bật" : filter === OFF ? "Chưa bật" : columns.find((column) => column.key === filter)?.label;

  function search(value: string) {
    setQuery(value);
    if (!value.trim()) setFilter(null);
    setSnapshot({ modeKey, selection: liveSelection });
    setPageStart(0);
  }

  function changeFilter(value: string) {
    setFilter(value);
    setSnapshot({ modeKey, selection: liveSelection });
    setPageStart(0);
  }

  function setMatched(column: ChoiceColumn, next: boolean) {
    const ids = new Set(matches.map((item) => item.id));
    column.onChange(next ? [...new Set([...column.chosen, ...ids])] : column.chosen.filter((id) => !ids.has(id)));
  }

  function tick(column: ChoiceColumn, index: number, item: Item) {
    const locked = column.disabled || column.allOn;
    return (
      <label
        key={column.key}
        style={{ display: "flex", alignItems: "center", justifyContent: "center", minHeight: wide ? 32 : 34, cursor: locked ? "default" : "pointer" }}
      >
        <input
          type="checkbox"
          aria-label={`${column.label}: ${item.name} (${item.id})`}
          checked={isOn(liveSelection[index], item.id)}
          disabled={locked}
          onChange={(e) => column.onChange(toggledIds(column.chosen, item.id, e.target.checked))}
          style={{ width: 19, height: 19, accentColor: "var(--color-brand-500)", cursor: "inherit" }}
        />
      </label>
    );
  }

  if (items.length === 0) return <>{empty}</>;

  return (
    <div ref={rootRef} role="group" aria-label={label} style={{ display: "flex", flexDirection: "column", gap: 8, minWidth: 0 }}>
      <div style={{ display: "flex", flexWrap: "wrap", gap: 8, alignItems: "center" }}>
        <div style={{ position: "relative", flex: "1 1 180px", minWidth: 0 }}>
          <span aria-hidden="true" style={{ position: "absolute", left: 12, top: "50%", transform: "translateY(-50%)", width: 14, height: 14, border: "2px solid var(--color-ink-soft)", borderRadius: "50%", pointerEvents: "none" }}>
            <span style={{ position: "absolute", width: 6, height: 2, background: "var(--color-ink-soft)", top: 10, left: 9, transform: "rotate(45deg)" }} />
          </span>
          <input
            type="search"
            className={ui.FIELD_CLASS}
            aria-label={searchPlaceholder}
            placeholder={searchPlaceholder}
            value={query}
            onChange={(e) => search(e.target.value)}
            style={{ paddingLeft: 36, width: "100%" }}
          />
        </div>
        <div style={{ flex: "0 1 auto", minWidth: 132 }}>
          <ui.Select
            aria-label={`Lọc ${noun}`}
            value={filter}
            options={options}
            onChange={(e) => changeFilter(e.target.value)}
          />
        </div>
      </div>

      <div className="border-b border-line">
        <div className="bg-tile rounded-control text-ink-soft text-label font-semibold" style={{ ...grid, minHeight: 34, padding: "7px 10px" }}>
          <span>{single ? "Tên người" : "Tên nhóm"}</span>
          {columns.map((column) => <span key={column.key} style={{ textAlign: "center" }}>{column.label}</span>)}
        </div>
        <div ref={rowsRef}>
          {shown.map((item) => (
            <div key={item.id} className="border-t border-line hover:bg-tile" style={row}>
              <div style={{ minWidth: 0 }}>
                <span className={`block text-body font-medium text-ink ${narrow ? "" : "truncate"}`} style={{ lineHeight: "18px", overflowWrap: narrow ? "anywhere" : undefined }} title={item.name}>{item.name}</span>
                <span className="block truncate text-label text-ink-soft" style={{ lineHeight: "14px" }} title={item.id}>{item.id}</span>
              </div>
              {columns.map((column, index) => tick(column, index, item))}
            </div>
          ))}
          {shown.length === 0 && (
            <div style={{ padding: "28px 8px", textAlign: "center" }}>
              <p className="text-small font-medium text-ink">
                {hiddenMatches
                  ? `Không có trong “${filterName}”.`
                  : query.trim() ? `Không tìm thấy ${noun} phù hợp` : `Chưa có ${noun} nào trong danh sách này`}
              </p>
              <p className="text-label text-ink-soft" style={{ marginTop: 6 }}>
                {hiddenMatches
                  ? `Có ${count(found.length)} ${noun} khớp trong tất cả.`
                  : query.trim() ? "Thử tên khác hoặc ID." : "Gõ tên để tìm và chọn thêm."}
              </p>
              {filter !== ALL && (
                <button type="button" className="text-small font-semibold text-brand-500 hover:underline" style={{ marginTop: 12 }} onClick={() => changeFilter(ALL)}>
                  {hiddenMatches ? `Xem ${count(found.length)} ${noun} khớp` : `Xem tất cả ${noun}`}
                </button>
              )}
            </div>
          )}
        </div>
      </div>

      <div ref={pagerRef} style={{ display: "flex", flexDirection: "column", gap: 6 }}>
        <p role="status" className="text-label text-ink-soft">
          {matches.length > 0 ? `${count(start + 1)}–${count(start + shown.length)} / ${count(matches.length)} ${noun}` : `0 ${noun}`}
        </p>
        {totalPages > 1 && (
          <nav aria-label="Phân trang" style={{ display: "flex", gap: narrow ? 2 : 4, alignItems: "center", justifyContent: "flex-end", minWidth: 0 }}>
            <ui.Button variant="secondary" style={pageButtonStyle} aria-label="Trang đầu" disabled={currentPage === 1} onClick={pagination.first}>«</ui.Button>
            <ui.Button variant="secondary" style={pageButtonStyle} aria-label="Trang trước" disabled={currentPage === 1} onClick={pagination.previous}>‹</ui.Button>
            {pagination.range.map((page, index) => page === "dots" ? (
              <span key={`dots-${index}`} aria-hidden="true" className="text-label text-ink-soft" style={{ flex: "0 1 16px", minWidth: 0, textAlign: "center" }}>…</span>
            ) : (
              <ui.Button
                key={page}
                variant={page === currentPage ? "primary" : "secondary"}
                style={page === currentPage ? { ...pageButtonStyle, color: "var(--color-surface)" } : pageButtonStyle}
                aria-label={`Trang ${count(page)}`}
                aria-current={page === currentPage ? "page" : undefined}
                onClick={() => pagination.setPage(page)}
              >
                {count(page)}
              </ui.Button>
            ))}
            <ui.Button variant="secondary" style={pageButtonStyle} aria-label="Trang sau" disabled={currentPage === totalPages} onClick={pagination.next}>›</ui.Button>
            <ui.Button variant="secondary" style={pageButtonStyle} aria-label="Trang cuối" disabled={currentPage === totalPages} onClick={pagination.last}>»</ui.Button>
          </nav>
        )}
      </div>

      {columns.some((column) => !column.disabled && !column.allOn) && matches.length > 0 && (
        <details>
          <summary className="text-label text-ink-soft font-medium" style={{ cursor: "pointer", padding: "6px 0" }}>Thao tác hàng loạt</summary>
          <div style={{ display: "flex", flexDirection: "column", gap: 8, padding: "6px 0" }}>
            {columns.filter((column) => !column.disabled && !column.allOn).map((column) => (
              <div key={column.key} style={{ display: "flex", alignItems: "center", flexWrap: "wrap", gap: 8 }}>
                {!single && <span className="text-small text-ink-soft" style={{ minWidth: 76 }}>{column.label}</span>}
                <ui.Button variant="secondary" onClick={() => setMatched(column, true)}>Bật cả {count(matches.length)}</ui.Button>
                <ui.Button variant="secondary" onClick={() => setMatched(column, false)}>Tắt cả {count(matches.length)}</ui.Button>
              </div>
            ))}
          </div>
        </details>
      )}
      {footnote && <p className="text-label text-ink-soft">{footnote}</p>}
    </div>
  );
}

