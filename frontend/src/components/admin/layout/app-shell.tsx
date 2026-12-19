// The signed-in layout filters navigation by the permissions returned by `GET /api/v1/me`. It also holds the one
// `AgentPluginsProvider`: the sidebar lists the plugins' entries, so the plugins load for the whole frame and the pages
// under `/admin/agent` read them from the same provider.
import { usePathname, useRouter } from "@/lib/navigation";
import { useCallback, useEffect, useMemo, useState, type ReactNode } from "react";

import { coCanHoiTruocKhiRoi, xinPhepRoiTrang } from "@/lib/admin/shared/unsaved-changes-guard";
import { ApiError, errorMessage, http, unwrap } from "@/lib/api/client";
import {
  AgentPluginsProvider,
  pluginPageHref,
  useAgentPlugins,
} from "@/components/agent/agent-plugins";
import { pluginHref } from "@/lib/agent/plugins";
import {
  agentSections,
  currentNavItem,
  visibleSections,
  type NavItem,
  type PluginNavEntry,
} from "@/lib/nav";
import {
  SessionProvider,
  useSession,
  type Permission,
  type UserSummary,
} from "@/lib/session/session-context";
import { AppShell as ShellLayout } from "@/ui/app-shell";
import { Sidebar } from "@/ui/sidebar";
import { TopBar } from "@/ui/top-bar";

import { MobileTabBar } from "./mobile-tab-bar";

type Me = { user: UserSummary; permissions: Permission[] };

/**
 * Khung chính sau đăng nhập. Không có "account đang chọn" toàn cục - các trang
 * dữ liệu mặc định xem trộn mọi account, lọc bằng dropdown ngay trong trang
 * (theo pattern GoClaw); sidebar chỉ còn điều hướng.
 */
export function AppShell({ children }: { children: ReactNode }) {
  const router = useRouter();
  const pathname = usePathname();
  const [me, setMe] = useState<Me | null>(null);
  const [loadError, setLoadError] = useState("");
  const [menuOpen, setMenuOpen] = useState(false);

  useEffect(() => {
    let cancelled = false;
    unwrap(http.GET("/api/v1/me"))
      .then((data) => {
        if (!cancelled) setMe({ user: data.user, permissions: data.permissions });
      })
      .catch((e: unknown) => {
        // 401 is already redirecting to /login inside `unwrap`
        if (!cancelled && !(e instanceof ApiError && e.status === 401))
          setLoadError(errorMessage(e));
      });
    return () => {
      cancelled = true;
    };
  }, []);

  // Đóng drawer khi đổi trang (điều hướng bằng tab bar hoặc link trong trang)
  useEffect(() => {
    setMenuOpen(false);
  }, [pathname]);

  const onLoggedOut = useCallback(() => router.replace("/login"), [router]);

  /** Đăng xuất cũng là RỜI TRANG - phải qua chốt "chưa lưu" như mọi đường rời trang khác. */
  const guardedLogout = useCallback(async (logout: () => Promise<void>) => {
    if (coCanHoiTruocKhiRoi() && !(await xinPhepRoiTrang())) return;
    await logout();
  }, []);

  if (loadError) {
    return (
      <div className="flex min-h-[100dvh] items-center justify-center bg-canvas p-6">
        <div className="gc-card max-w-sm p-6 text-center">
          <p className="text-body-lg font-semibold text-ink">Không tải được phiên làm việc</p>
          <p className="mt-1 text-small text-ink-soft">{loadError}</p>
          <button
            type="button"
            onClick={() => window.location.reload()}
            className="mt-4 rounded-control bg-brand-500 px-4 py-2 text-body font-medium text-white hover:bg-brand-600"
          >
            Thử lại
          </button>
        </div>
      </div>
    );
  }
  if (!me) {
    return (
      <div
        className="flex min-h-[100dvh] items-center justify-center bg-canvas"
        role="status"
        aria-label="Đang tải"
      >
        <span className="h-8 w-8 animate-spin rounded-full border-4 border-brand-200 border-t-brand-500" />
      </div>
    );
  }

  return (
    <SessionProvider user={me.user} permissions={me.permissions} onLoggedOut={onLoggedOut}>
      <AgentPluginsProvider>
        <ShellFrame
          online={null}
          user={me.user}
          pathname={pathname}
          menuOpen={menuOpen}
          onMenu={setMenuOpen}
          onLogoutRequest={guardedLogout}
        >
          {children}
        </ShellFrame>
      </AgentPluginsProvider>
    </SessionProvider>
  );
}

function ShellFrame({
  online,
  user,
  pathname,
  menuOpen,
  onMenu,
  onLogoutRequest,
  children,
}: {
  online: boolean | null;
  user: UserSummary;
  pathname: string;
  menuOpen: boolean;
  onMenu: (open: boolean) => void;
  onLogoutRequest: (logout: () => Promise<void>) => Promise<void>;
  children: ReactNode;
}) {
  const { logout, canAny } = useSession();
  const { registered } = useAgentPlugins();
  const all = useMemo(() => {
    const plugins: PluginNavEntry[] = [...registered].flatMap(([plugin, contribution]) =>
      contribution.section
        ? [
            {
              plugin,
              title: contribution.section.title,
              to: pluginPageHref(plugin, contribution.section.page),
              within: pluginHref(plugin),
            },
          ]
        : [],
    );
    return agentSections(plugins);
  }, [registered]);
  const sections = useMemo(() => visibleSections(all, canAny), [all, canAny]);
  const tabs = useMemo<NavItem[]>(
    () => sections.flatMap((s) => s.items).filter((i) => i.tab && !i.planned),
    [sections],
  );
  const current = currentNavItem(all, pathname);
  const forbidden = current !== undefined && !current.planned && !canAny(current.needs);
  const closeMenu = useCallback(() => onMenu(false), [onMenu]);
  const openMenu = useCallback(() => onMenu(true), [onMenu]);
  const doLogout = useCallback(() => void onLogoutRequest(logout), [onLogoutRequest, logout]);

  return (
    <ShellLayout
      sidebar={
        <Sidebar
          sections={sections}
          pathname={pathname}
          online={online}
          user={user}
          onLogout={doLogout}
          mobileOpen={menuOpen}
          onCloseMobile={closeMenu}
        />
      }
      topBar={<TopBar title={current?.label ?? ""} onOpenMenu={openMenu} />}
      tabBar={<MobileTabBar tabs={tabs} onOpenMenu={openMenu} />}
    >
      {forbidden ? (
        <div className="gc-card mx-auto max-w-md p-6 text-center">
          <p className="text-body-lg font-semibold text-ink">Bạn không có quyền xem màn này</p>
          <p className="mt-1 text-small text-ink-soft">
            Vai trò hiện tại không được cấp quyền. Liên hệ quản trị viên nếu cần.
          </p>
        </div>
      ) : (
        children
      )}
    </ShellLayout>
  );
}
