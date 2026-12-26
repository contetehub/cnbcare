// "Vòng đời khách hàng" (`/crm`): what the old CRM01 workspace had that Today, Patient 360, Inbox and Review do not
// show. Four tabs: the customer groups (new, returning, treating, dormant, reactivated, at risk) with the marketing
// opt-out switch, the contact log (outcome and channel), the automation rules as read-only text, and the PemaHub
// conversations and photo pushes of all patients. The tab is kept in `?tab=`, so a link opens it. The queue and the
// resolve sheet are `/today`; the day's KPI are `/dashboard`; the clinical and CRM panels are Patient 360.
import { createFileRoute } from "@tanstack/react-router";

import { PageHeader } from "@/components/admin/layout/page-header";
import { ActivitiesPanel } from "@/components/ops/crm/activities-panel";
import { PemahubCrmPanel } from "@/components/ops/crm/pemahub-panel";
import { RulesPanel } from "@/components/ops/crm/rules-panel";
import { SegmentsPanel } from "@/components/ops/crm/segments-panel";
import { usePathname, useRouter, useSearchParams } from "@/lib/navigation";
import { TabPanel, Tabs, type TabItem } from "@/ui/tabs";

const TABS: readonly TabItem[] = [
  { id: "segments", label: "Nhóm khách" },
  { id: "activities", label: "Nhật ký chăm sóc" },
  { id: "rules", label: "Quy tắc tự động" },
  { id: "pemahub", label: "Đa kênh & PemaHub" },
];

const DEFAULT_TAB = "segments";
const ID_PREFIX = "crm";

function CrmPage() {
  const router = useRouter();
  const pathname = usePathname();
  const search = useSearchParams();
  const requested = search.get("tab");
  const tab = TABS.find((t) => t.id === requested)?.id ?? DEFAULT_TAB;

  function select(id: string) {
    const next = new URLSearchParams(search.toString());
    if (id === DEFAULT_TAB) next.delete("tab");
    else next.set("tab", id);
    const query = next.toString();
    router.replace(query === "" ? pathname : `${pathname}?${query}`, { scroll: false });
  }

  return (
    <div>
      <PageHeader
        title="Vòng đời khách hàng"
        subtitle="Khách đang ở giai đoạn nào, đã được chăm sóc thế nào và quy tắc nào tạo việc"
      />
      <Tabs
        label="Vòng đời khách hàng"
        idPrefix={ID_PREFIX}
        items={TABS}
        value={tab}
        onChange={select}
      />
      <TabPanel idPrefix={ID_PREFIX} id="segments" value={tab}>
        <SegmentsPanel />
      </TabPanel>
      <TabPanel idPrefix={ID_PREFIX} id="activities" value={tab}>
        <ActivitiesPanel />
      </TabPanel>
      <TabPanel idPrefix={ID_PREFIX} id="rules" value={tab}>
        <RulesPanel />
      </TabPanel>
      <TabPanel idPrefix={ID_PREFIX} id="pemahub" value={tab}>
        <PemahubCrmPanel />
      </TabPanel>
    </div>
  );
}

export const Route = createFileRoute("/_admin/crm/")({ component: CrmPage });
