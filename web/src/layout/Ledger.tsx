import { useQuery } from "@tanstack/react-query";
import clsx from "clsx";
import { Link } from "react-router";
import { api, JOB_ACTIVE, type Job } from "../lib/api";
import { formatTime } from "../lib/format";
import { jobTitle, useI18n } from "../lib/i18n";
import { Badge } from "../ui/kit";

/** Everything the panel did, newest first. Always on screen on wide displays: the panel shows its own work. */
export function Ledger() {
  const { t, locale } = useI18n();
  const { data } = useQuery({ queryKey: ["jobs", "ledger"], queryFn: () => api.get<Job[]>("/jobs?limit=14"), refetchInterval: 5_000 });
  const jobs = data ?? [];

  return (
    <aside className="sticky top-28 hidden h-[calc(100vh-7rem)] w-80 shrink-0 flex-col overflow-y-auto border-l border-line px-5 py-8 xl:flex" aria-label={t("ledger.title")}>
      <div className="mb-4 flex items-baseline justify-between">
        <h2 className="text-[15px] font-semibold tracking-tight">{t("ledger.title")}</h2>
        <Link to="/tasks" className="text-[12px] font-medium text-muted underline-offset-4 hover:text-fg hover:underline">
          {t("ledger.all")}
        </Link>
      </div>
      {jobs.length === 0 ? (
        <p className="text-[13px] text-muted">{t("dash.no_tasks")}</p>
      ) : (
        <ol className="relative space-y-0.5 before:absolute before:bottom-2 before:left-[5px] before:top-2 before:w-px before:bg-line">
          {jobs.map((j) => (
            <li key={j.id}>
              <Link to={`/tasks/${j.id}`} className="group relative flex gap-3 rounded-md py-2 pl-5 pr-2 hover:bg-hover">
                <span
                  className={clsx(
                    "absolute left-0 top-[13px] size-[11px] rounded-full border-2 border-bg",
                    JOB_ACTIVE.includes(j.state) ? "xp-pulse bg-accent ring-1 ring-fg" : j.state === "succeeded" ? "bg-ok" : j.state === "rolled_back" ? "bg-warn" : "bg-danger",
                  )}
                />
                <span className="min-w-0 flex-1">
                  <span className="block truncate text-[13px] font-medium">{jobTitle(t, j)}</span>
                  <span className="mt-0.5 flex items-center gap-2 text-[12px] text-muted">
                    <span className="font-mono tabular-nums">{formatTime(j.created_at, locale)}</span>
                    {j.state !== "succeeded" && <Badge tone={JOB_ACTIVE.includes(j.state) ? "accent" : j.state === "rolled_back" ? "warn" : "danger"}>{t(`jobs.state.${j.state}`)}</Badge>}
                  </span>
                </span>
              </Link>
            </li>
          ))}
        </ol>
      )}
    </aside>
  );
}
