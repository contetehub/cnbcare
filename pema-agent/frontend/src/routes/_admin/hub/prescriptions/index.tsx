import { createFileRoute } from "@tanstack/react-router";

import { HubPrescriptionsView } from "@/components/pemahub/hub-prescriptions-view";

export const Route = createFileRoute("/_admin/hub/prescriptions/")({ component: HubPrescriptionsView });
