import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect, useState, type ReactNode } from "react";
import { api, ApiError, type Accepted } from "../lib/api";
import { useI18n } from "../lib/i18n";
import { Button, Mono, Skeleton, useToast } from "./kit";

interface Plan {
  packages: { name: string; version: string; main: boolean }[];
  note: string | null;
}

/**
 * Installs a stack component, but first shows exactly what will be installed:
 * the packages and the versions apt would pick, taken from a dry run.
 */
export function InstallButton({
  id,
  label,
  variant = "primary",
  size = "md",
  title,
}: {
  id: string;
  label: ReactNode;
  variant?: "primary" | "secondary";
  size?: "sm" | "md";
  /** Name shown in the dialog heading. */
  title: string;
}) {
  const { t } = useI18n();
  const qc = useQueryClient();
  const toast = useToast();
  const [open, setOpen] = useState(false);
  const plan = useQuery({ queryKey: ["stack-plan", id], queryFn: () => api.get<Plan>(`/stack/${id}/plan`), enabled: open, retry: false, staleTime: 0 });
  const install = useMutation({
    mutationFn: () => api.post<Accepted>(`/stack/${id}/install`),
    onSuccess: () => {
      toast("ok", t("host.started"));
      void qc.invalidateQueries({ queryKey: ["jobs"] });
      void qc.invalidateQueries({ queryKey: ["stack"] });
      setOpen(false);
    },
    onError: (e) => toast("danger", e instanceof ApiError ? e.message : t("err.generic")),
  });

  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && setOpen(false);
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [open]);

  const main = plan.data?.packages.filter((p) => p.main) ?? [];
  const deps = plan.data?.packages.filter((p) => !p.main) ?? [];

  return (
    <>
      <Button size={size} variant={variant} onClick={() => setOpen(true)}>
        {label}
      </Button>
      {open && (
        <div className="fixed inset-0 z-50 grid place-items-center bg-black/60 px-4" onMouseDown={() => setOpen(false)}>
          <div
            role="dialog"
            aria-modal="true"
            aria-label={title}
            onMouseDown={(e) => e.stopPropagation()}
            className="xp-rise w-full max-w-md rounded-lg border-2 border-line-strong bg-raised p-5"
          >
            <h2 className="text-[18px] font-semibold tracking-tight">{t("plan.title", { name: title })}</h2>
            <div className="mt-4 min-h-24">
              {plan.isLoading ? (
                <Skeleton className="h-24" />
              ) : plan.error ? (
                <p className="text-[13px] text-danger">{plan.error instanceof ApiError ? plan.error.message : t("err.generic")}</p>
              ) : main.length === 0 && deps.length === 0 ? (
                <p className="text-[13px] text-muted">{plan.data?.note ?? t("plan.none")}</p>
              ) : (
                <>
                  <p className="mb-2 text-[12px] font-semibold uppercase tracking-wide text-muted">{t("plan.will")}</p>
                  <ul className="divide-y divide-line border-y border-line">
                    {main.map((p) => (
                      <li key={p.name} className="flex items-baseline justify-between gap-3 py-1.5">
                        <Mono className="text-[13px] font-semibold">{p.name}</Mono>
                        <Mono className="text-[12px] text-muted">{p.version}</Mono>
                      </li>
                    ))}
                  </ul>
                  {deps.length > 0 && (
                    <details className="mt-2 text-[13px]">
                      <summary className="cursor-pointer text-muted">{t("plan.deps", { n: deps.length })}</summary>
                      <ul className="mt-1 max-h-40 overflow-auto">
                        {deps.map((p) => (
                          <li key={p.name} className="flex items-baseline justify-between gap-3 py-0.5">
                            <Mono className="text-[12px]">{p.name}</Mono>
                            <Mono className="text-[11px] text-muted">{p.version}</Mono>
                          </li>
                        ))}
                      </ul>
                    </details>
                  )}
                  {plan.data?.note && <p className="mt-2 text-[12px] text-muted">{plan.data.note}</p>}
                </>
              )}
            </div>
            <div className="mt-5 flex justify-end gap-2">
              <Button variant="ghost" onClick={() => setOpen(false)}>
                {t("plan.cancel")}
              </Button>
              <Button variant="primary" loading={install.isPending} disabled={plan.isLoading} onClick={() => install.mutate()}>
                {t("plan.confirm")}
              </Button>
            </div>
          </div>
        </div>
      )}
    </>
  );
}
