import { useRouter, useSearchParams } from "@/lib/navigation";
import { useState, type FormEvent } from "react";

import { SecretInput } from "@/components/admin/shared/secret-input";
import { anhNen } from "@/lib/admin/shared/background-image";
import { useTheme } from "@/lib/admin/shared/use-theme";
import { ApiError, http, unwrap } from "@/lib/api/client";
import { homeFor } from "@/lib/nav";
import type { Permission } from "@/lib/session/session-context";

/** Only same-origin absolute paths: `//evil.example` and `https://...` are ignored. */
function safeNext(raw: string | null): string | null {
  if (!raw || !raw.startsWith("/") || raw.startsWith("//")) return null;
  return raw;
}

export function LoginForm() {
  const router = useRouter();
  const params = useSearchParams();
  const [email, setEmail] = useState("");
  const [password, setPassword] = useState("");
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const { theme } = useTheme();

  async function submit(e: FormEvent) {
    e.preventDefault();
    setBusy(true);
    setError("");
    try {
      await unwrap(
        http.POST("/api/v1/auth/login", {
          body: { email: email.trim(), password },
        }),
      );
      const me = await unwrap(http.GET("/api/v1/me"));
      const granted = new Set<Permission>(me.permissions);
      const home = homeFor((needs) => needs.some((p) => granted.has(p)));
      router.replace(safeNext(params.get("next")) ?? home);
    } catch (err) {
      setError(
        err instanceof ApiError && err.status === 401
          ? "Sai email hoặc mật khẩu."
          : err instanceof ApiError
            ? err.message
            : "Không kết nối được server",
      );
    } finally {
      setBusy(false);
    }
  }

  // Ảnh sóng chỉ ở vùng nhận diện (đăng nhập), không đặt sau bảng dữ liệu.
  return (
    <div
      className="flex min-h-[100dvh] items-center justify-center bg-canvas bg-cover bg-center px-4"
      style={{ backgroundImage: `url(${anhNen(theme)})` }}
    >
      <form onSubmit={submit} className="gc-card w-full max-w-sm p-6 sm:p-8">
        <div className="mb-6 flex flex-col items-center gap-2">
          <img
            src="/cnb-logo.svg"
            alt="CNB Agent"
            width={248}
            height={56}
            className="h-14 w-auto dark:rounded-tile dark:bg-plate dark:px-3 dark:py-1.5"
          />
          <h1 className="text-section font-medium text-ink">Đăng nhập CNB Agent</h1>
          <div className="text-small text-ink-soft">Bảng điều khiển quản trị agent</div>
        </div>

        <label htmlFor="email" className="mb-1.5 block text-small font-medium text-ink">
          Email
        </label>
        <input
          id="email"
          type="email"
          value={email}
          onChange={(e) => setEmail(e.target.value)}
          autoComplete="username"
          autoFocus
          className="gc-input mb-3 w-full"
        />

        <label htmlFor="password" className="mb-1.5 block text-small font-medium text-ink">
          Mật khẩu
        </label>
        <SecretInput id="password" value={password} onChange={setPassword} className="mb-3" />
        {error && (
          <p role="alert" className="mb-3 text-small text-danger">
            {error}
          </p>
        )}

        <button
          type="submit"
          disabled={busy || !email.trim() || password.length === 0}
          className="min-h-11 w-full rounded-control bg-brand-500 py-2.5 text-body font-medium text-white hover:bg-brand-600 disabled:opacity-50"
        >
          {busy ? "Đang đăng nhập..." : "Đăng nhập"}
        </button>
      </form>
    </div>
  );
}
