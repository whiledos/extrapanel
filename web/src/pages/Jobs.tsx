import { useQuery } from "@tanstack/react-query";
import { ArrowLeft } from "lucide-react";
import clsx from "clsx";
import { useEffect, useRef } from "react";
import { Link, useParams } from "react-router";
import { api, ApiError, JOB_ACTIVE, type Job, type JobDetail } from "../lib/api";
import { formatClock, formatTime, jobDuration } from "../lib/format";
import { jobTitle, useI18n } from "../lib/i18n";
import { Card, Mono, PageHeader, Skeleton } from "../ui/kit";
import { JobStateBadge, StepIcon } from "../ui/job";

export function JobList() {
  const { t, locale } = useI18n();
  const { data, isLoading } = useQuery({ queryKey: ["jobs", "all"], queryFn: () => api.get<Job[]>("/jobs?limit=100") });

  return (
    <div>
      <PageHeader title={t("jobs.title")} />
      <Card className="p-0">
        {isLoading ? (
          <div className="space-y-2 p-4">
            {[0, 1, 2].map((i) => <Skeleton key={i} className="h-8" />)}
          </div>
        ) : !data || data.length === 0 ? (
          <p className="p-4 text-[13px] text-muted">{t("jobs.empty")}</p>
        ) : (
          <table className="w-full text-[13px]">
            <tbody className="divide-y divide-line">
              {data.map((j) => (
                <tr key={j.id} className="hover:bg-hover">
                  <td className="py-0 pl-4">
                    <Link to={`/tasks/${j.id}`} className="block py-2.5 font-medium">{jobTitle(t, j)}</Link>
                  </td>
                  <td className="hidden px-3 text-xs text-muted sm:table-cell">{formatTime(j.created_at, locale)}</td>
                  <td className="px-3 text-right text-xs text-muted tabular-nums">{jobDuration(j.started_at, j.finished_at, Date.now() / 1000)}</td>
                  <td className="py-2 pr-4 text-right"><JobStateBadge state={j.state} /></td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
      </Card>
    </div>
  );
}

export function JobPage() {
  const { id = "" } = useParams();
  const { t, locale } = useI18n();
  const { data, error, isLoading } = useQuery({
    queryKey: ["job", id],
    queryFn: () => api.get<JobDetail>(`/jobs/${id}`),
    retry: (count, e) => !(e instanceof ApiError && e.status === 404) && count < 2,
    refetchInterval: (q) => (q.state.data && JOB_ACTIVE.includes(q.state.data.job.state) ? 5000 : false),
  });

  const logEnd = useRef<HTMLDivElement>(null);
  const logCount = data?.logs.length ?? 0;
  useEffect(() => {
    logEnd.current?.scrollIntoView({ block: "nearest" });
  }, [logCount]);

  if (error instanceof ApiError && error.status === 404) {
    return (
      <div>
        <BackLink />
        <p className="text-[13px] text-muted">{t("jobs.not_found")}</p>
      </div>
    );
  }
  if (isLoading || !data) {
    return (
      <div>
        <BackLink />
        <Skeleton className="h-8 w-64" />
        <Skeleton className="mt-6 h-40" />
      </div>
    );
  }

  const { job, steps, logs } = data;
  return (
    <div>
      <BackLink />
      <PageHeader title={jobTitle(t, job)} description={job.error ?? undefined} actions={<JobStateBadge state={job.state} />} />

      <div className="grid gap-4 lg:grid-cols-3">
        <Card title={t("jobs.steps")}>
          <ol className="space-y-2.5">
            {steps.map((s) => (
              <li key={s.idx} className="flex items-start gap-2.5 text-[13px]">
                <span className="mt-0.5"><StepIcon state={s.state} /></span>
                <div className="min-w-0 flex-1">
                  <div className={clsx(s.state === "pending" && "text-muted")}>{s.name}</div>
                  {s.error && <div className="mt-0.5 break-words text-xs text-danger">{s.error}</div>}
                </div>
                <span className="text-[11px] text-muted">{t(`jobs.state.${s.state}`)}</span>
              </li>
            ))}
          </ol>
          <dl className="mt-4 space-y-1 border-t border-line pt-3 text-xs text-muted">
            <div className="flex justify-between"><dt>{t("jobs.started")}</dt><dd>{formatTime(job.created_at, locale)}</dd></div>
            <div className="flex justify-between"><dt>{t("jobs.duration")}</dt><dd className="tabular-nums">{jobDuration(job.started_at, job.finished_at, Date.now() / 1000)}</dd></div>
          </dl>
        </Card>

        <Card title={t("jobs.log")} className="lg:col-span-2">
          <div className="max-h-96 min-h-32 overflow-auto rounded-md border border-line bg-bg p-3">
            {logs.length === 0 ? (
              <p className="text-xs text-muted">{t("jobs.log_empty")}</p>
            ) : (
              logs.map((l) => (
                <div key={l.id} className="flex gap-3 font-mono text-[12px] leading-5">
                  <span className="shrink-0 text-muted/70">{formatClock(l.ts, locale)}</span>
                  <span className={clsx("min-w-0 whitespace-pre-wrap break-words", l.level === "error" && "text-danger", l.level === "warn" && "text-warn")}>{l.line}</span>
                </div>
              ))
            )}
            <div ref={logEnd} />
          </div>
          <Mono className="mt-3 block text-muted">{job.kind} · {job.id}</Mono>
        </Card>
      </div>
    </div>
  );
}

function BackLink() {
  const { t } = useI18n();
  return (
    <Link to="/tasks" className="mb-3 inline-flex items-center gap-1.5 text-xs text-muted hover:text-fg">
      <ArrowLeft className="size-3.5" />
      {t("jobs.back")}
    </Link>
  );
}
