// `/connect/v1/**`: isolated Quick Connect proxy for external channels. The strict 5-endpoint allowlist and
// cookie-isolation rules live in `@/lib/server/connect-proxy`.
import { createFileRoute } from "@tanstack/react-router";

import { forwardToConnect } from "@/lib/server/connect-proxy";

const handle = ({ request }: { request: Request }) => forwardToConnect(request);

export const Route = createFileRoute("/connect/$")({
  server: {
    handlers: {
      GET: handle,
      POST: handle,
      PUT: handle,
      PATCH: handle,
      DELETE: handle,
      HEAD: handle,
      OPTIONS: handle,
    },
  },
});
