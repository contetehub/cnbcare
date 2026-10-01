"use client";

import { CheckCircle2, CircleAlert } from "lucide-react";
import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState } from "react";
import type { ReactNode } from "react";

type ToastTone = "ok" | "error";

interface ToastState {
  id: number;
  tone: ToastTone;
  text: string;
}

interface ToastApi {
  success: (text: string) => void;
  error: (text: string) => void;
}

const ToastContext = createContext<ToastApi | null>(null);

const TOAST_MS = 4000;

export function ToastProvider({ children }: { children: ReactNode }) {
  const [toast, setToast] = useState<ToastState | null>(null);
  const counter = useRef(0);

  const show = useCallback((tone: ToastTone, text: string) => {
    counter.current += 1;
    setToast({ id: counter.current, tone, text });
  }, []);

  useEffect(() => {
    if (!toast) return;
    const timer = window.setTimeout(() => setToast(null), TOAST_MS);
    return () => window.clearTimeout(timer);
  }, [toast]);

  const api = useMemo<ToastApi>(
    () => ({
      success: (text) => show("ok", text),
      error: (text) => show("error", text),
    }),
    [show],
  );

  return (
    <ToastContext.Provider value={api}>
      {children}
      <div
        aria-live="polite"
        className="pointer-events-none fixed inset-x-0 bottom-20 z-[60] flex justify-center px-4 lg:bottom-6"
      >
        {toast ? (
          <div
            role="status"
            className={
              toast.tone === "ok"
                ? "pointer-events-auto flex max-w-md items-start gap-2 rounded-xl bg-navy px-4 py-3 text-sm text-white shadow-lg"
                : "pointer-events-auto flex max-w-md items-start gap-2 rounded-xl bg-danger px-4 py-3 text-sm text-white shadow-lg"
            }
          >
            {toast.tone === "ok" ? (
              <CheckCircle2 className="mt-0.5 size-4 shrink-0" aria-hidden />
            ) : (
              <CircleAlert className="mt-0.5 size-4 shrink-0" aria-hidden />
            )}
            <span>{toast.text}</span>
          </div>
        ) : null}
      </div>
    </ToastContext.Provider>
  );
}

export function useToast(): ToastApi {
  const value = useContext(ToastContext);
  if (!value) throw new Error("useToast must be used inside ToastProvider");
  return value;
}
