import type { NextConfig } from "next";

// The BE (or `pnpm mock`) is reached through a same-origin proxy so the HttpOnly session cookie
// issued by POST /auth/login is first-party and no CORS setup is needed.
const apiOrigin = process.env.PEMA_API_ORIGIN ?? "http://127.0.0.1:8787";

const nextConfig: NextConfig = {
  reactStrictMode: true,
  poweredByHeader: false,
  async rewrites() {
    return [{ source: "/api/:path*", destination: `${apiOrigin}/api/:path*` }];
  },
};

export default nextConfig;
