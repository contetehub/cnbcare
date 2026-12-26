// The seven tabs of Patient 360 (the sixth, Dịch vụ & tài chính, is step U9; the seventh, Kênh chat & Liên thông,
// shows the PemaHub conversations) and which role sees which (package U, step U3). A hidden tab is a convenience; the
// BE refuses the request behind it anyway. Labels are the ones of the old Clinic Web; `shortLabel` is for the
// segmented control of a phone.
import type { TabItem } from "@/ui/tabs";
import type { Permission } from "@/lib/session/session-context";

export type PatientTabKey =
  "overview" | "consult" | "plan" | "session" | "photos" | "finance" | "channels";

/** `needs` is any-of: the tab shows when the caller holds at least one of the permissions. */
export type PatientTab = TabItem & { id: PatientTabKey; needs: readonly Permission[] };

export const PATIENT_TABS: readonly PatientTab[] = [
  { id: "overview", label: "Tổng quan", shortLabel: "Tổng quan", needs: ["patient.read_360"] },
  { id: "consult", label: "Tư vấn", shortLabel: "Tư vấn", needs: ["session.read"] },
  { id: "plan", label: "Kế hoạch", shortLabel: "Kế hoạch", needs: ["patient.read_360"] },
  { id: "session", label: "Buổi điều trị", shortLabel: "Buổi", needs: ["session.read"] },
  { id: "photos", label: "Ảnh trước / sau", shortLabel: "Ảnh", needs: ["media.read"] },
  {
    id: "finance",
    label: "Dịch vụ & tài chính",
    shortLabel: "Tài chính",
    needs: ["patient.read_360", "finance.read"],
  },
  {
    id: "channels",
    label: "Kênh chat & Liên thông",
    shortLabel: "Kênh",
    needs: ["patient.read_360", "crm.task.read"],
  },
];

/** The tabs the caller may open, in order. `can` is `useSession().can`. */
export function visiblePatientTabs(can: (permission: Permission) => boolean): PatientTab[] {
  return PATIENT_TABS.filter((tab) => tab.needs.some((permission) => can(permission)));
}
