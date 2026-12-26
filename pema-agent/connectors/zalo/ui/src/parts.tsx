/** Pieces the pages share that the dashboard's kit does not have: the dialogs, a section, a switch, the account list. */
import { type CSSProperties, type ReactNode, useCallback, useEffect, useRef, useState } from "react";

import { messageOf, zalo } from "./client";
import { CHANNEL_LABEL } from "./logic";
import { ui } from "./sdk";
import type { Account } from "./types";

function useEscape(onClose: () => void) {
  useEffect(() => {
    const listener = (event: KeyboardEvent) => {
      if (event.key === "Escape" && !event.defaultPrevented) onClose();
    };
    window.addEventListener("keydown", listener);
    return () => window.removeEventListener("keydown", listener);
  }, [onClose]);
}

/** Whether the window matches a media query, kept up to date while it is resized. */
export function useMedia(query: string): boolean {
  const [matches, setMatches] = useState(() => window.matchMedia(query).matches);
  useEffect(() => {
    const list = window.matchMedia(query);
    const update = () => setMatches(list.matches);
    update();
    list.addEventListener("change", update);
    return () => list.removeEventListener("change", update);
  }, [query]);
  return matches;
}

/** Stops everything behind the dialog from scrolling (the dashboard scrolls `main`, a phone the page); returns the undo. */
function lockScrollBehind(dialog: HTMLElement): () => void {
  const undo: (() => void)[] = [];
  for (let el = dialog.parentElement; el; el = el.parentElement) {
    const isPage = el === document.documentElement;
    if (!isPage && !/auto|scroll/.test(getComputedStyle(el).overflowY)) continue;
    const { style } = el;
    const { overflowY, scrollbarGutter } = style;
    // Keeps the room of the scrollbar, so the page does not shift sideways.
    if (el.scrollHeight > el.clientHeight) style.scrollbarGutter = "stable";
    style.overflowY = "hidden";
    undo.push(() => {
      style.overflowY = overflowY;
      style.scrollbarGutter = scrollbarGutter;
    });
  }
  return () => undo.forEach((step) => step());
}

const FOCUSABLE =
  'a[href],button:not([disabled]),input:not([disabled]),select:not([disabled]),textarea:not([disabled]),summary,[tabindex]:not([tabindex="-1"])';

/** Focus goes into the dialog, Tab stays in it, and the page behind is held still until it closes. */
function useModal() {
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const dialog = ref.current;
    if (!dialog) return;
    const opener = document.activeElement;
    dialog.focus({ preventScroll: true });
    const unlock = lockScrollBehind(dialog);

    const keepTabInside = (event: KeyboardEvent) => {
      if (event.key !== "Tab") return;
      const stops = [...dialog.querySelectorAll<HTMLElement>(FOCUSABLE)].filter(
        (el) => el.tabIndex >= 0 && el.getClientRects().length > 0,
      );
      const active = document.activeElement;
      const outside = !dialog.contains(active);
      const edge = event.shiftKey ? stops[0] : stops[stops.length - 1];
      if (!outside && active !== edge && !(event.shiftKey && active === dialog)) return;
      event.preventDefault();
      (event.shiftKey ? stops[stops.length - 1] : stops[0])?.focus();
    };
    window.addEventListener("keydown", keepTabInside);
    return () => {
      window.removeEventListener("keydown", keepTabInside);
      unlock();
      if (opener instanceof HTMLElement) opener.focus({ preventScroll: true });
    };
  }, []);
  return ref;
}

/** The frame of `FormDialog` and `Drawer`: title and close button, the body, a footer that is always in view.
 * Sizes are inline: they must hold whatever classes the dashboard's stylesheet was built with. */
function Frame({
  title,
  subtitle,
  onClose,
  onBackdrop,
  size,
  footer,
  children,
}: {
  title: string;
  subtitle?: ReactNode;
  onClose: () => void;
  onBackdrop?: () => void;
  size: CSSProperties;
  footer: ReactNode;
  children: ReactNode;
}) {
  useEscape(onClose);
  const ref = useModal();
  return (
    <div
      className="bg-overlay"
      style={{ position: "fixed", inset: 0, zIndex: 50, display: "flex", alignItems: "center", justifyContent: "center" }}
      onMouseDown={(e) => e.target === e.currentTarget && onBackdrop?.()}
    >
      <div
        ref={ref}
        role="dialog"
        aria-modal="true"
        aria-label={title}
        tabIndex={-1}
        className="rounded-card border border-line bg-surface shadow-card"
        style={{ display: "flex", flexDirection: "column", overflow: "hidden", outline: "none", ...size }}
      >
        <div
          className="border-b border-line"
          style={{ flex: "none", display: "flex", alignItems: "center", justifyContent: "space-between", gap: 12, padding: "10px 20px" }}
        >
          <div style={{ minWidth: 0 }}>
            <h2 className="text-section font-bold break-words text-heading">{title}</h2>
            {subtitle && <p className="text-label break-words text-ink-soft">{subtitle}</p>}
          </div>
          <ui.Button variant="secondary" onClick={onClose}>
            Đóng
          </ui.Button>
        </div>
        {children}
        <div
          className="border-t border-line"
          style={{ flex: "none", padding: "12px 20px max(12px, env(safe-area-inset-bottom))" }}
        >
          {footer}
        </div>
      </div>
    </div>
  );
}

/** A form that takes most of the screen, all of it on a phone. A press on the backdrop does not close it: a slip
 * would lose what was typed. The children fill the body and scroll by themselves. */
export function FormDialog({
  title,
  subtitle,
  onClose,
  footer,
  children,
}: {
  title: string;
  subtitle?: ReactNode;
  onClose: () => void;
  footer: ReactNode;
  children: ReactNode;
}) {
  const phone = useMedia("(max-width: 639.98px)");
  const [dark, setDark] = useState(() => document.documentElement.classList.contains("dark"));
  useEffect(() => {
    const root = document.documentElement;
    const update = () => setDark(root.classList.contains("dark"));
    const observer = new MutationObserver(update);
    observer.observe(root, { attributes: true, attributeFilter: ["class"] });
    update();
    return () => observer.disconnect();
  }, []);
  return (
    <Frame
      title={title}
      subtitle={subtitle}
      onClose={onClose}
      footer={footer}
      size={{
        ...(phone ? { width: "100%", height: "100%", border: 0, borderRadius: 0 } : { width: "90vw", height: "90dvh" }),
        colorScheme: dark ? "dark" : "light",
      }}
    >
      <div style={{ flex: 1, minHeight: 0, display: "flex", flexDirection: "column" }}>{children}</div>
    </Frame>
  );
}

/** A middle-sized dialog whose body scrolls. */
export function Drawer({
  title,
  onClose,
  footer,
  children,
}: {
  title: string;
  onClose: () => void;
  footer: ReactNode;
  children: ReactNode;
}) {
  return (
    <Frame
      title={title}
      onClose={onClose}
      onBackdrop={onClose}
      footer={footer}
      size={{ width: "min(92vw, 720px)", maxHeight: "88dvh" }}
    >
      <div className="space-y-4" style={{ flex: "1 1 auto", minHeight: 0, overflowY: "auto", padding: "16px 20px" }}>
        {children}
      </div>
    </Frame>
  );
}

export function Dialog({ title, onClose, children }: { title: string; onClose: () => void; children: ReactNode }) {
  useEscape(onClose);
  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-ink/25 p-4"
      onMouseDown={(e) => e.target === e.currentTarget && onClose()}
    >
      <div
        role="dialog"
        aria-modal="true"
        aria-label={title}
        className="max-h-[85dvh] w-full max-w-sm overflow-y-auto rounded-card border border-line bg-surface p-6 text-center shadow-card"
      >
        <h2 className="mb-1 text-section font-bold break-words text-heading">{title}</h2>
        {children}
      </div>
    </div>
  );
}

export function Section({ title, children }: { title: string; children: ReactNode }) {
  return (
    <div className="space-y-3 rounded-tile border border-line p-4">
      <p className="text-micro font-semibold tracking-wider text-ink-soft uppercase">{title}</p>
      {children}
    </div>
  );
}

export function Switch({
  label,
  hint,
  checked,
  onChange,
}: {
  label: string;
  hint?: string;
  checked: boolean;
  onChange: (next: boolean) => void;
}) {
  return (
    <div className="flex items-center justify-between gap-3">
      <span>
        <span className="block text-small font-medium text-ink">{label}</span>
        {hint && <span className="block text-label text-ink-soft">{hint}</span>}
      </span>
      <ui.Toggle checked={checked} label={label} onChange={onChange} />
    </div>
  );
}

export function useAccounts() {
  const [accounts, setAccounts] = useState<Account[] | null>(null);
  const [error, setError] = useState("");
  const reload = useCallback(async () => {
    try {
      setAccounts(await zalo.accounts());
      setError("");
    } catch (err) {
      setError(messageOf(err));
    }
  }, []);
  useEffect(() => {
    void reload();
  }, [reload]);
  return { accounts, error, reload };
}

export function AccountPicker({
  accounts,
  value,
  onChange,
  all,
}: {
  accounts: readonly Account[];
  value: string;
  onChange: (id: string) => void;
  all?: string;
}) {
  const options = accounts.map((a) => ({ value: a.id, label: `${a.label} (${CHANNEL_LABEL[a.channel]})` }));
  return (
    <ui.Select
      aria-label="Tài khoản"
      value={value}
      onChange={(e) => onChange(e.target.value)}
      options={all === undefined ? options : [{ value: "", label: all }, ...options]}
    />
  );
}
