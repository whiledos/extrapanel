import { useQuery, useQueryClient } from "@tanstack/react-query";
import { api, ApiError, type Me } from "./api";

export const qk = {
  setup: ["setup-status"] as const,
  me: ["me"] as const,
};

export function useSetupStatus() {
  return useQuery({ queryKey: qk.setup, queryFn: () => api.get<{ setup_required: boolean }>("/setup/status"), retry: false });
}

/** The signed-in user, or `null` when there is no valid session. */
export function useMe() {
  return useQuery({
    queryKey: qk.me,
    queryFn: async (): Promise<Me | null> => {
      try {
        return await api.get<Me>("/auth/me");
      } catch (e) {
        if (e instanceof ApiError && e.status === 401) return null;
        throw e;
      }
    },
    retry: false,
    staleTime: 60_000,
  });
}

export function useSignOut() {
  const qc = useQueryClient();
  return async () => {
    try {
      await api.post("/auth/logout");
    } finally {
      // Drop everything that belonged to the old session, then flip `me` to
      // "signed out" so the router shows the login page immediately.
      qc.removeQueries({ predicate: (q) => q.queryKey[0] !== qk.me[0] && q.queryKey[0] !== qk.setup[0] });
      qc.setQueryData(qk.me, null);
    }
  };
}

/** Does the current user have at least `level` on `section`? */
export function can(me: Me | null | undefined, section: string, level: "read" | "write" | "manage" = "read"): boolean {
  const order = { read: 0, write: 1, manage: 2 } as const;
  const have = me?.sections[section];
  return have !== undefined && order[have] >= order[level];
}
