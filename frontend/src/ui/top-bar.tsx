import { IconMenu } from "@/components/admin/shared/dashboard-icons";

import { GuardedLink } from "./guarded-link";

export function TopBar({
  title,
  onOpenMenu,
}: {
  /** Name of the current screen (breadcrumb); empty when the path is not in the menu. */
  title: string;
  onOpenMenu: () => void;
}) {
  return (
    <header className="sticky top-0 z-(--z-topbar) flex h-(--layout-topbar-h) shrink-0 items-center gap-3 border-b border-line bg-surface/90 px-4 backdrop-blur lg:px-(--layout-content-pad-x) wide:h-(--layout-topbar-h-wide) print:hidden">
      <button
        onClick={onOpenMenu}
        aria-label="Mở menu"
        className="-ml-1.5 rounded-lg p-2 text-ink-soft hover:bg-tile hover:text-ink lg:hidden"
      >
        <IconMenu size={20} />
      </button>
      <GuardedLink href="/" className="flex min-w-0 items-center gap-2 lg:hidden" title="Về trang chính">
        <img src="/contete-logo.png" alt="" width={294} height={156} className="h-7 w-auto" />
        <span className="truncate text-body-lg font-medium text-ink">Contete Agent</span>
      </GuardedLink>
      <nav
        aria-label="Vị trí"
        className="hidden min-w-0 items-center gap-2 text-body text-ink-soft lg:flex"
      >
        <span>Contete Agent</span>
        {title !== "" && (
          <>
            <span aria-hidden>/</span>
            <strong className="truncate font-medium text-ink">{title}</strong>
          </>
        )}
      </nav>
    </header>
  );
}
