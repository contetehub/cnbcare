"use client";

import { useQuery } from "@tanstack/react-query";

import { api, unwrap } from "./api/client";
import type { Permission } from "./api";

export const ME_KEY = ["me"] as const;

/** Current session user + permission codes. Permissions only drive what the UI shows; the BE decides. */
export function useMe() {
  return useQuery({
    queryKey: ME_KEY,
    queryFn: () => unwrap(api.GET("/api/v1/me")),
    staleTime: 5 * 60_000,
    retry: false,
  });
}

export function useCan(permission: Permission): boolean {
  const { data } = useMe();
  return data ? data.permissions.includes(permission) : false;
}

export function hasAny(permissions: readonly Permission[] | undefined, wanted: readonly Permission[]) {
  if (!permissions) return false;
  return wanted.some((permission) => permissions.includes(permission));
}
