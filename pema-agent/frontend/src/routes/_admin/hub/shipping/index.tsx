import { createFileRoute } from "@tanstack/react-router";

import { HubShippingView } from "@/components/pemahub/hub-shipping-view";

export const Route = createFileRoute("/_admin/hub/shipping/")({ component: HubShippingView });
