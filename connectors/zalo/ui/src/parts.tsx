/** Pieces the pages share that the dashboard's kit does not have: a drawer, a dialog, the account list. */
import { type ReactNode, useCallback, useEffect, useState } from "react";

import { messageOf, zalo } from "./client";
import { CHANNEL_LABEL } from "./logic";
import { ui } from "./sdk";
import type { Account } from "./types";

function useEscape(onClose: () => void) {
  useEffect(() => {
    const listener = (event: KeyboardEvent) => {
      if (event.key === "Escape") onClose();
    };
    window.addEventListener("keydown", listener);
    return () => window.removeEventListener("keydown", listener);
  }, [onClose]);
}

export function Drawer({
  title,
  subtitle,
  tabs,
  wide = false,
  onClose,
  footer,
  children,
}: {
  title: string;
  subtitle?: ReactNode;
  tabs?: ReactNode;
  wide?: boolean;
  onClose: () => void;
  footer: ReactNode;
  children: ReactNode;
}) {
  useEscape(onClose);
  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-ink/25 p-4 sm:p-6"
      style={{ backgroundColor: "rgba(18, 59, 92, 0.45)", padding: "1.25rem" }}
      onMouseDown={(e) => e.target === e.currentTarget && onClose()}
    >
      <div
        role="dialog"
        aria-modal="true"
        aria-label={title}
        className={`flex w-full flex-col overflow-hidden rounded-card border border-line bg-surface shadow-pop ${
          wide ? "max-w-4xl" : "max-w-2xl"
        }`}
        style={{
          maxWidth: wide ? "56rem" : "40rem",
          maxHeight: wide ? "min(88dvh, 48rem)" : "min(86dvh, 44rem)",
          borderRadius: "18px",
        }}
      >
        <div className="flex items-center justify-between gap-3 border-b border-line bg-surface px-6 py-4">
          <div className="min-w-0">
            <h2 className="text-section font-bold break-words text-heading">{title}</h2>
            {subtitle && <p className="mt-0.5 text-label text-ink-soft">{subtitle}</p>}
          </div>
          <ui.Button variant="secondary" onClick={onClose}>
            Đóng
          </ui.Button>
        </div>
        {tabs && <div className="border-b border-line bg-canvas px-6 py-2.5">{tabs}</div>}
        <div className="flex-1 space-y-4 overflow-y-auto px-6 py-5" style={{ minHeight: 0 }}>
          {children}
        </div>
        <div className="border-t border-line bg-surface px-6 py-4">{footer}</div>
      </div>
    </div>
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
