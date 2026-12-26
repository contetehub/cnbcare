// Frame of the "Kênh & Liên thông" screens: heading, status of the message channels and tabs. It loads that status
// once and shares it with the screen inside through `useHub()`. Only the inbox and the channel screen depend on it:
// shipping, prescriptions and MISA have their own APIs, so the frame always draws the screen inside.
import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";

import { SubNav } from "@/components/agent/sub-nav";
import { RetryNotice } from "@/components/ops/ops-ui";
import { useToast } from "@/components/ops/toast";
import { errorMessage } from "@/lib/api/client";
import { NAV_SECTIONS } from "@/lib/nav";
import { usePathname, useRouter } from "@/lib/navigation";
import { pemaHubRpc, pemaHubState } from "@/lib/pemahub/client";
import type { PemaHubState } from "@/lib/pemahub/types";
import { useSession } from "@/lib/session/session-context";
import { Badge } from "@/ui/badge";
import { Button } from "@/ui/button";
import { PageHeading } from "@/ui/workspace";

type SandboxThread = { k: string; threadId: string; name: string };

type HubValue = {
  state: PemaHubState | null;
  /** True only until the first answer: a later `refresh` keeps the screen (and what is typed in it) in place. */
  loading: boolean;
  error: string;
  refresh: () => Promise<void>;
  openSandbox: () => Promise<SandboxThread | null>;
};

const HUB_ITEMS = NAV_SECTIONS.flatMap((s) => s.items).filter((i) => i.to.startsWith("/hub/"));
/** The screens that show the message channels, so the only ones a channel failure is reported on. */
const CHANNEL_SCREENS = ["/hub/inbox", "/hub/channels"];

export const HubContext = createContext<HubValue | null>(null);

export function useHub(): HubValue {
  const ctx = useContext(HubContext);
  if (!ctx) throw new Error("useHub must be used inside HubLayout");
  return ctx;
}

export function HubLayout({ children }: { children: ReactNode }) {
  const router = useRouter();
  const pathname = usePathname();
  const { canAny } = useSession();
  const { push } = useToast();
  const [state, setState] = useState<PemaHubState | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");
  const [refreshing, setRefreshing] = useState(false);
  const [openingSandbox, setOpeningSandbox] = useState(false);
  // The latest state for `openSandbox`, so its identity does not change on every refresh.
  const latest = useRef<PemaHubState | null>(null);
  const run = useRef(0);

  const refresh = useCallback(async () => {
    run.current += 1;
    const mine = run.current;
    setRefreshing(true);
    try {
      const next = await pemaHubState();
      if (run.current !== mine) return;
      latest.current = next;
      setState(next);
      setError("");
    } catch (e: unknown) {
      if (run.current === mine) setError(errorMessage(e));
    } finally {
      if (run.current === mine) {
        setLoading(false);
        setRefreshing(false);
      }
    }
  }, []);

  useEffect(() => {
    void refresh();
    return () => {
      run.current += 1;
    };
  }, [refresh]);

  const openSandbox = useCallback(async (): Promise<SandboxThread | null> => {
    if (!latest.current?.reachable) {
      push(
        "error",
        latest.current?.error || "Chưa tải được kênh nhắn tin. Bấm Làm mới kênh rồi thử lại.",
      );
      return null;
    }
    try {
      const thread = await pemaHubRpc<SandboxThread>("vttech", { action: "sandbox" });
      await refresh();
      return thread;
    } catch (e: unknown) {
      push("error", errorMessage(e));
      void refresh();
      return null;
    }
  }, [push, refresh]);

  async function goToSandbox() {
    setOpeningSandbox(true);
    const thread = await openSandbox();
    setOpeningSandbox(false);
    if (!thread) return;
    router.push(
      `/hub/inbox?k=${encodeURIComponent(thread.k)}&thread=${encodeURIComponent(thread.threadId)}`,
    );
  }

  const value = useMemo<HubValue>(
    () => ({ state, loading, error, refresh, openSandbox }),
    [state, loading, error, refresh, openSandbox],
  );

  const connected = !error && state?.reachable === true;
  const onChannelScreen = CHANNEL_SCREENS.some(
    (p) => pathname === p || pathname.startsWith(`${p}/`),
  );
  const tabs = HUB_ITEMS.filter((i) => canAny(i.needs)).map((i) => ({
    href: i.to,
    label: i.label,
  }));

  return (
    <HubContext.Provider value={value}>
      <PageHeading
        title="Kênh & Liên thông"
        subtitle="Tin nhắn, vận chuyển, đơn thuốc và kế toán ngay trong CRM"
        actions={
          <>
            <HubBadge loading={loading} connected={connected} />
            <Button variant="secondary" disabled={refreshing} onClick={() => void refresh()}>
              {refreshing ? "Đang tải…" : "Làm mới kênh"}
            </Button>
            <Button disabled={loading || openingSandbox} onClick={() => void goToSandbox()}>
              {openingSandbox ? "Đang mở…" : "🧪 Mở FB Sandbox"}
            </Button>
          </>
        }
      />
      <SubNav label="Kênh & Liên thông" items={tabs} />
      {onChannelScreen && !loading && !connected && (
        <div className="mb-4">
          <RetryNotice
            message={
              error || state?.error || "CRM chưa tải được kênh nhắn tin. Thử lại sau ít phút."
            }
            onRetry={() => void refresh()}
          />
        </div>
      )}
      {children}
    </HubContext.Provider>
  );
}

function HubBadge({ loading, connected }: { loading: boolean; connected: boolean }) {
  if (loading) return <Badge>Đang kiểm tra kênh</Badge>;
  if (!connected) return <Badge tone="danger">Kênh chưa sẵn sàng</Badge>;
  return <Badge tone="success">Kênh sẵn sàng</Badge>;
}
