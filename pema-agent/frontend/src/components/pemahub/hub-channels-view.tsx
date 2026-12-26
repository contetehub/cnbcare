// "Kết nối kênh": the message channels of the clinic, and how to add one (token, Pancake account, app configuration).
// Secrets live only in their own input until the request leaves, then the input is emptied, whatever the answer.
import { useCallback, useEffect, useMemo, useRef, useState, type FormEvent } from "react";

import { useConfirmDialog } from "@/components/admin/shared/confirm-dialog";
import { EmptyState, Notice, RetryNotice, Spinner } from "@/components/ops/ops-ui";
import { useToast } from "@/components/ops/toast";
import { useHub } from "@/components/pemahub/hub-shell";
import { foldForSearch } from "@/lib/admin/shared/fold-for-search";
import { errorMessage } from "@/lib/api/client";
import { Link } from "@/lib/link";
import { useRouter } from "@/lib/navigation";
import { formatDateTime } from "@/lib/ops/format";
import { pemaHubRpc } from "@/lib/pemahub/client";
import type { PemaHubAccount, PemaHubConfig, PemaHubProvider } from "@/lib/pemahub/types";
import { useSession } from "@/lib/session/session-context";
import { useLoad } from "@/lib/use-load";
import { Badge } from "@/ui/badge";
import { Button, buttonClass } from "@/ui/button";
import { Card } from "@/ui/card";
import { cx } from "@/ui/classnames";
import { Dialog } from "@/ui/dialog";
import { Field, FIELD_CONTROL_CLASS } from "@/ui/field";
import { IconConnectors } from "@/ui/icons";
import { TabPanel, Tabs } from "@/ui/tabs";

type AppProvider = Exclude<PemaHubProvider, "pancake">;

type PancakeUser = { saved: boolean; checkedAt?: number };
type PancakePage = { id: string; name: string; available: boolean };

const PROVIDERS: { id: PemaHubProvider; label: string; shortLabel: string }[] = [
  { id: "facebook", label: "Facebook", shortLabel: "Facebook" },
  { id: "pancake", label: "Pancake", shortLabel: "Pancake" },
  { id: "tiktok", label: "TikTok", shortLabel: "TikTok" },
  { id: "zalo", label: "Zalo OA", shortLabel: "Zalo" },
];
const PROVIDER_LABEL = Object.fromEntries(PROVIDERS.map((p) => [p.id, p.label])) as Record<
  PemaHubProvider,
  string
>;

/** The simulated Facebook page, which never leaves the clinic. */
const SANDBOX_KEY = "facebook:fb-sandbox-pema";
const MAX_ALIAS = 80;
/** The server forgets the Pancake page list after this long. */
const PAGE_LIST_MS = 5 * 60_000;

const TOKEN_LABEL: Record<PemaHubProvider, string> = {
  facebook: "Page Access Token",
  pancake: "Page Access Token",
  tiktok: "Access Token của chủ tài khoản",
  zalo: "OA Access Token",
};

const AUTH_URL_LABEL: Record<AppProvider, string> = {
  facebook: "Config ID của Facebook Login for Business",
  tiktok: "TikTok account holder authorization URL",
  zalo: "Đường dẫn cấp quyền OA",
};

const accountKey = (a: PemaHubAccount) => `${a.p}:${a.id}`;
const AGENT_CONNECT_HREF = "/admin/agent/connect";
const inboxHref = (k: string) => `/hub/inbox?k=${encodeURIComponent(k)}`;

export function HubChannelsView() {
  const { state, loading, error, refresh, openSandbox } = useHub();
  const router = useRouter();
  const [provider, setProvider] = useState<PemaHubProvider>("facebook");
  const [opening, setOpening] = useState(false);

  async function createSandbox() {
    if (opening) return;
    setOpening(true);
    const thread = await openSandbox();
    setOpening(false);
    if (thread) {
      router.push(`${inboxHref(thread.k)}&thread=${encodeURIComponent(thread.threadId)}`);
    }
  }

  if (loading) return <Spinner label="Đang tải danh sách kênh" />;
  if (error || !state?.reachable) {
    return (
      <div className="space-y-4">
        <AgentConnectCard />
        <EmptyState
          title="Chưa xem được kênh"
          hint="CRM chưa tải được danh sách kênh. Bấm Làm mới kênh để thử lại."
          icon={<IconConnectors size={20} />}
        />
      </div>
    );
  }

  return (
    <div className="space-y-4">
      <AgentConnectCard />
      <Card
        title="Kênh đã kết nối"
        subtitle="Tin nhắn của các kênh này vào chung Hộp thư đa kênh."
        aside={
          <Button variant="secondary" disabled={opening} onClick={() => void createSandbox()}>
            {opening ? "Đang tạo…" : "🧪 Tạo kênh FB Sandbox"}
          </Button>
        }
      >
        {state.accounts.length === 0 ? (
          <p className="py-6 text-center text-body text-ink-soft">
            Chưa có kênh nào. Kết nối ở phần bên dưới, hoặc tạo kênh Sandbox để thử.
          </p>
        ) : (
          <ul className="divide-y divide-line">
            {state.accounts.map((account) => (
              <AccountRow key={accountKey(account)} account={account} onChanged={refresh} />
            ))}
          </ul>
        )}
      </Card>

      <Card title="Thêm hoặc cấp quyền lại">
        <Tabs
          label="Nền tảng"
          idPrefix="hub-provider"
          items={PROVIDERS}
          value={provider}
          onChange={(id) => setProvider(id as PemaHubProvider)}
          segmentedOnPhone
        />
        <TabPanel idPrefix="hub-provider" id={provider} value={provider}>
          {/* `key`: a token typed for one platform never stays in the form of another one. */}
          <div key={provider} className="grid gap-6 pt-4 lg:grid-cols-2">
            {provider === "pancake" ? (
              <PancakePages accounts={state.accounts} onChanged={refresh} />
            ) : (
              <AppConfig
                provider={provider}
                config={state.configs.find((c) => c.p === provider)}
                publicUrl={state.publicUrl}
                onChanged={refresh}
              />
            )}
            <TokenForm provider={provider} onChanged={refresh} />
          </div>
        </TabPanel>
      </Card>
    </div>
  );
}

/** The way to the agent's side of a channel. The agent area only answers people who hold `admin.agents`. */
function AgentConnectCard() {
  const { can } = useSession();
  if (!can("admin.agents")) return null;
  return (
    <Card
      title="Agent trả lời trên kênh"
      subtitle="Cấp khóa và gán vai Lễ tân hoặc Chăm sóc cho từng kênh trong Điều khiển Agent."
    >
      <Link href={AGENT_CONNECT_HREF} className={buttonClass("secondary")}>
        Cấp khóa và gán vai
      </Link>
    </Card>
  );
}

function AccountRow({
  account,
  onChanged,
}: {
  account: PemaHubAccount;
  onChanged: () => Promise<void>;
}) {
  const { push } = useToast();
  const { confirm, confirmDialog } = useConfirmDialog();
  const [busy, setBusy] = useState<"" | "sync" | "disconnect">("");
  const [renaming, setRenaming] = useState(false);
  // Stable: the dialog moves the focus back to its panel whenever `onClose` changes.
  const closeRename = useCallback(() => setRenaming(false), []);
  const k = accountKey(account);
  const sandbox = k === SANDBOX_KEY;

  async function sync() {
    setBusy("sync");
    try {
      const { threads } = await pemaHubRpc<{ threads: unknown[] }>("sync", { k });
      push("success", `Đã đồng bộ ${account.name}: ${threads.length} hội thoại.`);
      await onChanged();
    } catch (e: unknown) {
      push("error", errorMessage(e));
    } finally {
      setBusy("");
    }
  }

  async function disconnect() {
    const ok = await confirm({
      title: `Ngắt kết nối ${account.name}?`,
      message:
        "Bản sao hội thoại và token của kênh này trong CRM sẽ bị xóa. Tin nhắn trên nền tảng gốc và hồ sơ khách vẫn giữ nguyên.",
      confirmLabel: "Ngắt kết nối",
    });
    if (!ok) return;
    setBusy("disconnect");
    try {
      await pemaHubRpc("disconnect", { k });
      push("success", `Đã ngắt kết nối ${account.name}.`);
      await onChanged();
    } catch (e: unknown) {
      push("error", errorMessage(e));
    } finally {
      setBusy("");
    }
  }

  return (
    <li className="flex flex-col gap-3 py-3 lg:flex-row lg:items-center lg:justify-between">
      <div className="min-w-0">
        <div className="flex flex-wrap items-center gap-2">
          <span className="text-body-lg font-semibold break-words text-ink">{account.name}</span>
          <Badge dot={false}>{PROVIDER_LABEL[account.p]}</Badge>
          {sandbox ? (
            <Badge tone="info">Giả lập</Badge>
          ) : account.expired ? (
            <Badge tone="warning">Hết hạn, cần kết nối lại</Badge>
          ) : (
            <Badge tone="success">Đang kết nối</Badge>
          )}
        </div>
        <p className="mt-0.5 text-small break-all text-ink-soft">
          {account.originalName &&
            account.originalName !== account.name &&
            `${account.originalName} · `}
          ID {account.id}
        </p>
      </div>
      <div className="flex flex-wrap gap-2">
        <Link href={inboxHref(k)} className={buttonClass()}>
          Mở hộp thư
        </Link>
        <Button variant="secondary" disabled={busy !== ""} onClick={() => void sync()}>
          {busy === "sync" ? "Đang đồng bộ…" : "Đồng bộ"}
        </Button>
        <Button variant="secondary" disabled={busy !== ""} onClick={() => setRenaming(true)}>
          Đổi tên
        </Button>
        <Button variant="danger" disabled={busy !== ""} onClick={() => void disconnect()}>
          {busy === "disconnect" ? "Đang ngắt…" : "Ngắt kết nối"}
        </Button>
      </div>
      {renaming && <RenameDialog account={account} onClose={closeRename} onSaved={onChanged} />}
      {confirmDialog}
    </li>
  );
}

function RenameDialog({
  account,
  onClose,
  onSaved,
}: {
  account: PemaHubAccount;
  onClose: () => void;
  onSaved: () => Promise<void>;
}) {
  const { push } = useToast();
  const [name, setName] = useState(account.alias ?? "");
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState("");
  const value = name.normalize("NFC").trim().replace(/ +/g, " ");

  /** `null` goes back to the platform's name. `previous` lets the server refuse a rename based on an old name. */
  async function save(alias: string | null) {
    if (saving) return;
    setSaving(true);
    setError("");
    try {
      await pemaHubRpc("renameChannel", {
        k: accountKey(account),
        alias,
        previous: account.alias ?? null,
      });
      push("success", "Đã đổi tên hiển thị.");
      await onSaved();
      onClose();
    } catch (e: unknown) {
      setError(errorMessage(e));
      setSaving(false);
    }
  }

  const formId = `rename-${accountKey(account)}`;
  return (
    <Dialog
      title="Đổi tên hiển thị"
      subtitle={`${PROVIDER_LABEL[account.p]} · tên gốc: ${account.originalName ?? account.name}`}
      onClose={onClose}
      footer={
        <>
          {account.alias && (
            <Button variant="secondary" disabled={saving} onClick={() => void save(null)}>
              Dùng tên gốc
            </Button>
          )}
          <Button variant="secondary" disabled={saving} onClick={onClose}>
            Hủy
          </Button>
          <Button
            type="submit"
            form={formId}
            disabled={saving || !value || value === (account.alias ?? "")}
          >
            {saving ? "Đang lưu…" : "Lưu tên"}
          </Button>
        </>
      }
    >
      <form
        id={formId}
        onSubmit={(e) => {
          e.preventDefault();
          if (value && value !== (account.alias ?? "")) void save(value);
        }}
      >
        <Field
          label="Tên hiển thị"
          hint="Chỉ đổi tên trong CRM, không đổi trên nền tảng."
          error={error || undefined}
          required
        >
          {(control) => (
            <input
              {...control}
              value={name}
              maxLength={MAX_ALIAS}
              placeholder={account.originalName ?? account.name}
              autoComplete="off"
              disabled={saving}
              onChange={(e) => setName(e.target.value)}
              className={FIELD_CONTROL_CLASS}
            />
          )}
        </Field>
      </form>
    </Dialog>
  );
}

/** Runs `connect` or `pickPage`, then shows the new channel. It may have been saved even when the first sync failed. */
function useConnect(onChanged: () => Promise<void>) {
  const { push } = useToast();
  const [connecting, setConnecting] = useState(false);
  const [error, setError] = useState("");

  async function connect(op: "connect" | "pickPage", payload: Record<string, unknown>) {
    if (connecting) return;
    setConnecting(true);
    setError("");
    try {
      await pemaHubRpc<{ k: string }>(op, payload);
      push("success", "Đã kết nối kênh và tải hội thoại.");
    } catch (e: unknown) {
      setError(errorMessage(e));
    }
    await onChanged();
    setConnecting(false);
  }

  return { connect, connecting, error };
}

function TokenForm({
  provider,
  onChanged,
}: {
  provider: PemaHubProvider;
  onChanged: () => Promise<void>;
}) {
  const { connect, connecting, error } = useConnect(onChanged);
  const [id, setId] = useState("");
  const [token, setToken] = useState("");
  const needsId = provider === "tiktok" || provider === "pancake";

  function submit(e: FormEvent) {
    e.preventDefault();
    const secret = token.trim();
    if (connecting || !secret || (needsId && !id.trim())) return;
    setToken("");
    void connect("connect", { p: provider, token: secret, id: needsId ? id.trim() : undefined });
  }

  return (
    <form onSubmit={submit} className="min-w-0">
      <h3 className="mb-1 text-body font-semibold text-ink">Dùng token có sẵn</h3>
      <p className="mb-3 text-small text-ink-soft">
        {provider === "facebook" &&
          "Lấy token trong Meta Developers, Messenger, API Setup; Fanpage cần quyền pages_messaging. "}
        Token không hiện lại sau khi gửi.
      </p>
      {needsId && (
        <Field label={provider === "pancake" ? "Page ID" : "Business ID (open_id)"} required>
          {(control) => (
            <input
              {...control}
              value={id}
              autoComplete="off"
              disabled={connecting}
              onChange={(e) => setId(e.target.value)}
              className={FIELD_CONTROL_CLASS}
            />
          )}
        </Field>
      )}
      <Field label={TOKEN_LABEL[provider]} error={error || undefined} required>
        {(control) => (
          <input
            {...control}
            type="password"
            value={token}
            maxLength={8192}
            autoComplete="off"
            disabled={connecting}
            onChange={(e) => setToken(e.target.value)}
            className={FIELD_CONTROL_CLASS}
          />
        )}
      </Field>
      <Button type="submit" disabled={connecting || !token.trim() || (needsId && !id.trim())}>
        {connecting ? "Đang kết nối…" : "Xác minh và kết nối"}
      </Button>
    </form>
  );
}

/**
 * The app used by the platform's own sign-in. The sign-in itself runs at `publicUrl`, the address the platform
 * sends the browser back to; without that address only a token can be used.
 */
function AppConfig({
  provider,
  config,
  publicUrl,
  onChanged,
}: {
  provider: AppProvider;
  config: PemaHubConfig | undefined;
  publicUrl: string;
  onChanged: () => Promise<void>;
}) {
  const { push } = useToast();
  const [id, setId] = useState(config?.id ?? "");
  const [origin, setOrigin] = useState(config?.origin ?? "");
  const [authUrl, setAuthUrl] = useState(config?.authUrl ?? "");
  const [secret, setSecret] = useState("");
  const [verify, setVerify] = useState("");
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState("");
  const label = PROVIDER_LABEL[provider];
  const saved = !!config?.id;
  const address = origin.trim().replace(/\/+$/, "") || "https://…";
  const canOpen = /^https?:\/\//i.test(publicUrl);

  async function submit(e: FormEvent) {
    e.preventDefault();
    if (saving) return;
    if (!/^\d{1,30}$/.test(id.trim())) return setError("App ID chỉ gồm chữ số.");
    if (!/^https:\/\/[^/]+\/?$/i.test(origin.trim())) {
      return setError("Nhập địa chỉ HTTPS gốc, không kèm đường dẫn.");
    }
    // An empty secret keeps the saved one, but only for the same app.
    if (!secret.trim() && config?.id !== id.trim())
      return setError("Nhập App Secret của ứng dụng này.");
    const payload = {
      p: provider,
      id: id.trim(),
      origin: origin.trim(),
      authUrl: authUrl.trim(),
      secret: secret.trim(),
      verify: verify.trim(),
    };
    setSecret("");
    setVerify("");
    setSaving(true);
    setError("");
    try {
      await pemaHubRpc("configure", payload);
      push("success", `Đã lưu cấu hình ${label}.`);
      await onChanged();
    } catch (err: unknown) {
      setError(errorMessage(err));
    } finally {
      setSaving(false);
    }
  }

  return (
    <form onSubmit={(e) => void submit(e)} noValidate className="min-w-0">
      <h3 className="mb-1 text-body font-semibold text-ink">Đăng nhập bằng {label}</h3>
      <p className="mb-3 text-small text-ink-soft">
        Lưu cấu hình ứng dụng ở đây, rồi mở trang đăng nhập {label}. Xong thì quay lại bấm Làm mới
        kênh.
      </p>
      {saved &&
        (canOpen ? (
          <a
            href={publicUrl}
            target="_blank"
            rel="noreferrer"
            className={buttonClass("secondary", "mb-4")}
          >
            Mở trang đăng nhập {label} ↗
          </a>
        ) : (
          <div className="mb-4">
            <Notice tone="warn">
              Chưa có trang đăng nhập {label}. Nhờ quản trị viên cấu hình, hoặc dùng token có sẵn.
            </Notice>
          </div>
        ))}
      <Field label="App ID" required>
        {(control) => (
          <input
            {...control}
            inputMode="numeric"
            value={id}
            autoComplete="off"
            disabled={saving}
            onChange={(e) => setId(e.target.value)}
            className={FIELD_CONTROL_CLASS}
          />
        )}
      </Field>
      <Field
        label="App Secret"
        hint={saved ? "Để trống để giữ App Secret đã lưu." : undefined}
        required={!saved}
      >
        {(control) => (
          <input
            {...control}
            type="password"
            value={secret}
            maxLength={2048}
            autoComplete="off"
            disabled={saving}
            onChange={(e) => setSecret(e.target.value)}
            className={FIELD_CONTROL_CLASS}
          />
        )}
      </Field>
      <Field
        label={`Địa chỉ HTTPS công khai nhận tin từ ${label}`}
        hint="Chỉ tên miền, ví dụ https://hub.example.com"
        required
      >
        {(control) => (
          <input
            {...control}
            type="url"
            value={origin}
            placeholder="https://"
            autoComplete="off"
            disabled={saving}
            onChange={(e) => setOrigin(e.target.value)}
            className={FIELD_CONTROL_CLASS}
          />
        )}
      </Field>
      <dl className="mb-3.5 rounded-tile bg-tile px-3 py-2 text-small text-ink">
        <dt className="text-label font-semibold text-ink-soft">Redirect URI</dt>
        <dd className="font-mono break-all">
          {address}/oauth/{provider}
        </dd>
        <dt className="mt-1.5 text-label font-semibold text-ink-soft">Webhook</dt>
        <dd className="font-mono break-all">
          {address}/webhook/{provider}
        </dd>
      </dl>
      <Field label={AUTH_URL_LABEL[provider]} hint="Không bắt buộc">
        {(control) => (
          <input
            {...control}
            value={authUrl}
            maxLength={4096}
            autoComplete="off"
            disabled={saving}
            onChange={(e) => setAuthUrl(e.target.value)}
            className={FIELD_CONTROL_CLASS}
          />
        )}
      </Field>
      {provider !== "tiktok" && (
        <Field
          label={
            provider === "facebook" ? "Verify Token tự đặt (webhook)" : "OA Secret Key (webhook)"
          }
          hint={config?.verified ? "Đã lưu. Để trống để giữ nguyên." : "Không bắt buộc"}
        >
          {(control) => (
            <input
              {...control}
              type="password"
              value={verify}
              maxLength={2048}
              autoComplete="off"
              disabled={saving}
              onChange={(e) => setVerify(e.target.value)}
              className={FIELD_CONTROL_CLASS}
            />
          )}
        </Field>
      )}
      {error && (
        <p role="alert" className="mb-2 text-small text-danger">
          {error}
        </p>
      )}
      <Button type="submit" disabled={saving}>
        {saving ? "Đang lưu…" : "Lưu cấu hình"}
      </Button>
    </form>
  );
}

/** Pancake: list the pages of one Pancake account, then connect one of them. */
function PancakePages({
  accounts,
  onChanged,
}: {
  accounts: PemaHubAccount[];
  onChanged: () => Promise<void>;
}) {
  const { push } = useToast();
  const { confirm, confirmDialog } = useConfirmDialog();
  const { connect, connecting, error: connectError } = useConnect(onChanged);
  const loadUser = useCallback(
    () => pemaHubRpc<{ pancakeUser: PancakeUser }>("status").then((s) => s.pancakeUser),
    [],
  );
  const user = useLoad(loadUser);
  const [token, setToken] = useState("");
  const [remember, setRemember] = useState(true);
  const [changing, setChanging] = useState(false);
  const [pages, setPages] = useState<PancakePage[] | null>(null);
  const [query, setQuery] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const expiry = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  useEffect(() => () => clearTimeout(expiry.current), []);

  const saved = user.data?.saved === true;
  const connected = useMemo(
    () => new Set(accounts.filter((a) => a.p === "pancake").map((a) => a.id)),
    [accounts],
  );
  const needle = foldForSearch(query);
  const shown = (pages ?? []).filter((p) => foldForSearch(`${p.name} ${p.id}`).includes(needle));
  const locked = busy || connecting;

  /** Without a token the server uses the one it saved. */
  async function lookup(payload: { token?: string; remember?: boolean }) {
    if (locked) return;
    clearTimeout(expiry.current);
    setPages(null);
    setQuery("");
    setError("");
    setBusy(true);
    try {
      const result = await pemaHubRpc<{ pages: PancakePage[] }>("pageList", payload);
      setPages(result.pages);
      setChanging(false);
      expiry.current = setTimeout(() => {
        setPages(null);
        setError("Danh sách Trang đã hết hạn. Tải lại để chọn.");
      }, PAGE_LIST_MS);
      user.refresh();
      await onChanged();
    } catch (e: unknown) {
      setError(errorMessage(e));
    } finally {
      setBusy(false);
    }
  }

  function submit(e: FormEvent) {
    e.preventDefault();
    const secret = token.trim();
    if (!secret) return;
    setToken("");
    void lookup({ token: secret, remember: saved || remember });
  }

  async function forget() {
    const ok = await confirm({
      title: "Xóa User Access Token đã lưu?",
      message:
        "Các Trang đã kết nối vẫn giữ hội thoại và token riêng. Lần sau cần nhập lại token để tìm Trang.",
      confirmLabel: "Xóa token",
    });
    if (!ok) return;
    setBusy(true);
    setError("");
    try {
      await pemaHubRpc("forgetPancakeUser", { confirm: true });
      clearTimeout(expiry.current);
      setPages(null);
      user.reload();
      push("success", "Đã xóa token Pancake đã lưu.");
    } catch (e: unknown) {
      setError(errorMessage(e));
    } finally {
      setBusy(false);
    }
  }

  async function pick(page: PancakePage) {
    if (!page.available) {
      const ok = await confirm({
        title: `Cấp lại token cho ${page.name}?`,
        message:
          "Token cũ của Trang này sẽ mất hiệu lực và có thể làm ngừng ứng dụng khác đang dùng nó. Chỉ tiếp tục khi bạn là quản trị viên và đã kiểm tra các kết nối.",
        confirmLabel: "Cấp lại token",
      });
      if (!ok) return;
    }
    await connect("pickPage", {
      id: page.id,
      confirm: page.available ? undefined : `generate:${page.id}`,
    });
  }

  return (
    <div className="min-w-0">
      <h3 className="mb-1 text-body font-semibold text-ink">Chọn Trang từ tài khoản Pancake</h3>
      {user.loading && !user.data ? (
        <Spinner label="Đang kiểm tra tài khoản Pancake" />
      ) : saved && !changing ? (
        <>
          <p className="mb-3 text-small text-ink-soft">
            Đã lưu User Access Token
            {user.data?.checkedAt
              ? `, xác minh lúc ${formatDateTime(new Date(user.data.checkedAt).toISOString())}`
              : ""}
            .
          </p>
          <div className="flex flex-wrap gap-2">
            <Button disabled={locked} onClick={() => void lookup({})}>
              {busy ? "Đang tải…" : "Tải danh sách Trang"}
            </Button>
            <Button variant="secondary" disabled={locked} onClick={() => setChanging(true)}>
              Đổi token
            </Button>
            <Button variant="danger" disabled={locked} onClick={() => void forget()}>
              Xóa token
            </Button>
          </div>
        </>
      ) : (
        <form onSubmit={submit}>
          {user.error && (
            <div className="mb-3">
              <RetryNotice message={user.error} onRetry={user.reload} />
            </div>
          )}
          <Field
            label="User Access Token của Pancake"
            hint="Lấy trên Pancake: Cài đặt cá nhân, API Access Token."
            required
          >
            {(control) => (
              <input
                {...control}
                type="password"
                value={token}
                maxLength={8192}
                autoComplete="off"
                disabled={locked}
                onChange={(e) => setToken(e.target.value)}
                className={FIELD_CONTROL_CLASS}
              />
            )}
          </Field>
          {!saved && (
            <label className="mb-2 flex min-h-11 items-center gap-2 text-body text-ink">
              <input
                type="checkbox"
                checked={remember}
                onChange={(e) => setRemember(e.target.checked)}
                className="h-4 w-4 shrink-0"
              />
              Lưu token trong CRM để dùng lần sau
            </label>
          )}
          <div className="flex flex-wrap gap-2">
            <Button type="submit" disabled={locked || !token.trim()}>
              {busy ? "Đang tìm…" : "Tìm Trang"}
            </Button>
            {saved && (
              <Button
                variant="secondary"
                disabled={locked}
                onClick={() => {
                  setToken("");
                  setChanging(false);
                }}
              >
                Hủy
              </Button>
            )}
          </div>
        </form>
      )}
      {(error || connectError) && (
        <p role="alert" className="mt-3 text-small text-danger">
          {error || connectError}
        </p>
      )}
      {pages && (
        <div className="mt-4">
          {pages.length > 4 && (
            <input
              type="search"
              aria-label="Tìm Trang"
              placeholder="Tên Trang hoặc ID"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              className={cx(FIELD_CONTROL_CLASS, "mb-2")}
            />
          )}
          {shown.length === 0 ? (
            <p className="py-4 text-body text-ink-soft">
              {pages.length === 0 ? "Tài khoản này chưa có Trang nào." : "Không có Trang nào khớp."}
            </p>
          ) : (
            <ul className="max-h-80 divide-y divide-line overflow-y-auto rounded-tile border border-line">
              {shown.map((page) => (
                <li
                  key={page.id}
                  className="flex flex-wrap items-center justify-between gap-2 px-3 py-2"
                >
                  <div className="min-w-0">
                    <p className="text-body font-medium break-words text-ink">{page.name}</p>
                    <p className="text-label break-all text-ink-soft">
                      {page.id}
                      {!page.available &&
                        !connected.has(page.id) &&
                        " · chưa có token, phải cấp lại"}
                    </p>
                  </div>
                  {connected.has(page.id) ? (
                    <Link
                      href={inboxHref(`pancake:${page.id}`)}
                      className={buttonClass("secondary")}
                    >
                      Mở hộp thư
                    </Link>
                  ) : (
                    <Button
                      variant={page.available ? "primary" : "danger"}
                      disabled={locked}
                      onClick={() => void pick(page)}
                    >
                      {page.available ? "Kết nối" : "Cấp lại token"}
                    </Button>
                  )}
                </li>
              ))}
            </ul>
          )}
        </div>
      )}
      {confirmDialog}
    </div>
  );
}
