import { useQuery } from "@tanstack/react-query";
import { X } from "lucide-react";
import { useEffect, useState } from "react";
import { Link } from "react-router";
import { api, JOB_ACTIVE, type Job, type JobDetail } from "../lib/api";
import { jobTitle, useI18n } from "../lib/i18n";
import { Progress } from "../ui/kit";
import { StepIcon } from "../ui/job";

/** Live progress of running tasks in the corner; finished ones linger briefly. */
export function JobsTray() {
  const { t } = useI18n();
  const { data: jobs } = useQuery({ queryKey: ["jobs", "tray"], queryFn: () => api.get<Job[]>("/jobs?limit=6"), refetchInterval: 15_000 });
  const [now, setNow] = useState(() => Date.now() / 1000);
  const [dismissed, setDismissed] = useState<Set<string>>(new Set());

  useEffect(() => {
    const id = window.setInterval(() => setNow(Date.now() / 1000), 1000);
    return () => window.clearInterval(id);
  }, []);

  const visible = (jobs ?? [])
    .filter((j) => !dismissed.has(j.id))
    .filter((j) => JOB_ACTIVE.includes(j.state) || (j.finished_at != null && now - j.finished_at < 8))
    .slice(0, 3);
  if (visible.length === 0) return null;

  return (
    <aside className="fixed bottom-4 right-4 z-40 w-80 space-y-2 xl:hidden" aria-label={t("tray.title")}>
      {visible.map((job) => (
        <TrayJob key={job.id} job={job} onDismiss={() => setDismissed((d) => new Set(d).add(job.id))} />
      ))}
    </aside>
  );
}

function TrayJob({ job, onDismiss }: { job: Job; onDismiss: () => void }) {
  const { t } = useI18n();
  const { data } = useQuery({ queryKey: ["job", job.id], queryFn: () => api.get<JobDetail>(`/jobs/${job.id}`) });
  const steps = data?.steps ?? [];
  const done = steps.filter((s) => s.state === "succeeded" || s.state === "rolled_back" || s.state === "skipped").length;
  const finished = !JOB_ACTIVE.includes(job.state);
  const current = steps.find((s) => s.state === "running") ?? steps.find((s) => s.state === "failed");
  const pct = job.state === "succeeded" ? 100 : steps.length ? (done / steps.length) * 100 : 0;

  return (
    <div className="xp-rise rounded-lg border-2 border-line-strong bg-raised p-3">
      <div className="flex items-start justify-between gap-2">
        <Link to={`/tasks/${job.id}`} className="min-w-0 flex-1">
          <div className="flex items-center gap-2">
            <StepIcon state={job.state === "running" || job.state === "queued" ? "running" : job.state === "succeeded" ? "succeeded" : job.state === "rolled_back" ? "rolled_back" : "failed"} />
            <span className="truncate text-[13px] font-medium">{jobTitle(t, job)}</span>
          </div>
          <p className="mt-0.5 truncate pl-6 text-xs text-muted">{current?.name ?? (finished ? t(`jobs.state.${job.state}`) : t("common.loading"))}</p>
        </Link>
        {finished && (
          <button type="button" onClick={onDismiss} className="rounded p-0.5 text-muted hover:bg-hover hover:text-fg" aria-label="Dismiss">
            <X className="size-3.5" />
          </button>
        )}
      </div>
      <div className="mt-2.5">
        <Progress value={pct} tone={job.state === "failed" || job.state === "interrupted" ? "danger" : job.state === "rolled_back" ? "warn" : job.state === "succeeded" ? "ok" : "accent"} />
      </div>
    </div>
  );
}
