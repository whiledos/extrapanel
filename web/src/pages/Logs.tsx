import { useMutation, useQuery } from "@tanstack/react-query";
import { RotateCw, Sparkles } from "lucide-react";
import { useState } from "react";
import { api, ApiError, type ServiceRow } from "../lib/api";
import { useI18n } from "../lib/i18n";
import { Button, PageHeader, Skeleton, useToast } from "../ui/kit";
import { formatSize, useSites } from "../ui/host";

export function Logs() {
  const { t } = useI18n();
  const sites = useSites();
  const services = useQuery({ queryKey: ["services"], queryFn: () => api.get<ServiceRow[]>("/system/services") });
  const [source, setSource] = useState("");
  const [auto, setAuto] = useState(false);

  const first = sites.data?.[0] ? `site:${sites.data[0].site.id}:error` : (services.data?.[0] ? `svc:${services.data[0].unit}` : "");
  const current = source || first;
  const path = current.startsWith("svc:")
    ? `/logs/service/${current.slice(4)}?lines=300`
    : current
      ? `/sites/${current.split(":")[1]}/logs?kind=${current.split(":")[2]}&lines=300`
      : null;

  const log = useQuery({
    queryKey: ["log", path],
    queryFn: () => api.get<{ text: string }>(path as string),
    enabled: path !== null,
    refetchInterval: auto ? 5_000 : false,
  });

  const ai = useQuery({ queryKey: ["ai"], queryFn: () => api.get<{ configured: boolean }>("/ai"), retry: false });
  const [answer, setAnswer] = useState<string | null>(null);
  const toast = useToast();
  const { locale } = useI18n();
  const explain = useMutation({
    mutationFn: () => api.post<{ answer: string }>("/ai/explain", { text: log.data?.text ?? "", context: current, locale }),
    onSuccess: (r) => setAnswer(r.answer),
    onError: (e) => toast("danger", e instanceof ApiError ? e.message : t("err.generic")),
  });

  return (
    <div>
      <PageHeader title={t("nav.logs")} description={t("logs.desc")} />
      {answer && (
        <div className="mb-6 border-2 border-line-strong p-4" role="status">
          <div className="mb-1 flex items-center justify-between gap-3">
            <h2 className="text-[13px] font-semibold">{t("ai.answer")}</h2>
            <button type="button" className="text-[12px] text-muted hover:text-fg" onClick={() => setAnswer(null)}>
              {t("host.done")}
            </button>
          </div>
          <p className="whitespace-pre-wrap text-[13px] leading-6">{answer}</p>
          <p className="mt-2 text-[11px] text-muted">{t("ai.sent_note")}</p>
        </div>
      )}
      <div className="mb-4 flex flex-wrap items-center gap-3">
        <select
          aria-label={t("logs.source")}
          value={current}
          onChange={(e) => setSource(e.target.value)}
          className="h-9 min-w-64 rounded-md border border-line-strong bg-raised px-2.5 font-mono text-[13px]"
        >
          {(sites.data ?? []).flatMap((s) => [
            <option key={`${s.site.id}e`} value={`site:${s.site.id}:error`}>
              {s.site.domains.primary} · {t("logs.error")}
            </option>,
            <option key={`${s.site.id}a`} value={`site:${s.site.id}:access`}>
              {s.site.domains.primary} · {t("logs.access")}
            </option>,
          ])}
          {(services.data ?? []).map((s) => (
            <option key={s.unit} value={`svc:${s.unit}`}>
              {s.unit}
            </option>
          ))}
        </select>
        <Button variant="secondary" onClick={() => void log.refetch()} loading={log.isFetching}>
          <RotateCw className="size-4" />
          {t("logs.refresh")}
        </Button>
        {ai.data?.configured && log.data?.text.trim() && (
          <Button variant="secondary" loading={explain.isPending} onClick={() => explain.mutate()}>
            <Sparkles className="size-4" />
            {t("ai.explain")}
          </Button>
        )}
        <label className="flex items-center gap-2 text-[13px]">
          <input type="checkbox" checked={auto} onChange={(e) => setAuto(e.target.checked)} className="size-4 accent-[var(--accent)]" />
          {t("logs.auto")}
        </label>
      </div>
      {current.startsWith("site:") && current.endsWith(":access") && <Traffic siteId={current.split(":")[1] ?? ""} />}
      {log.isLoading ? (
        <Skeleton className="h-96" />
      ) : log.error ? (
        <p className="text-[14px] text-danger">{log.error instanceof ApiError ? log.error.message : t("err.generic")}</p>
      ) : (
        <pre className="max-h-[70vh] min-h-48 overflow-auto border-2 border-line-strong bg-surface p-4 font-mono text-[12px] leading-5">
          {log.data?.text.trim() ? log.data.text : t("logs.empty")}
        </pre>
      )}
    </div>
  );
}

interface Report {
  requests: number;
  bytes: number;
  statuses: Record<string, number>;
  top_paths: [string, number][];
  top_visitors: [string, number][];
  top_referrers: [string, number][];
  bot_requests: number;
  top_bots: [string, number][];
  errors: [string, number][];
}

/** What the access log says about the site's visitors, read from the log itself (nothing runs on the site). */
function Traffic({ siteId }: { siteId: string }) {
  const { t } = useI18n();
  const { data, isLoading } = useQuery({ queryKey: ["analytics", siteId], queryFn: () => api.get<Report>(`/sites/${siteId}/analytics`), enabled: siteId !== "", retry: false });
  if (isLoading) return <Skeleton className="mb-6 h-40" />;
  if (!data || data.requests === 0) return null;
  const share = (n: number) => `${Math.round((n / data.requests) * 100)}%`;
  const lists: [string, [string, number][]][] = [
    [t("traffic.pages"), data.top_paths],
    [t("traffic.visitors"), data.top_visitors],
    [t("traffic.referrers"), data.top_referrers],
    [t("traffic.bots"), data.top_bots],
    [t("traffic.errors"), data.errors],
  ];
  return (
    <section className="mb-8 border-t-2 border-line-strong pt-4">
      <h2 className="mb-3 text-[15px] font-semibold tracking-tight">{t("traffic.title")}</h2>
      <dl className="mb-5 flex flex-wrap gap-x-10 gap-y-3">
        <div>
          <dt className="text-[12px] text-muted">{t("traffic.requests")}</dt>
          <dd className="text-3xl font-semibold tracking-[-0.04em] tabular-nums">{data.requests}</dd>
        </div>
        <div>
          <dt className="text-[12px] text-muted">{t("traffic.sent")}</dt>
          <dd className="text-3xl font-semibold tracking-[-0.04em] tabular-nums">{formatSize(data.bytes)}</dd>
        </div>
        <div>
          <dt className="text-[12px] text-muted">{t("traffic.bot_share")}</dt>
          <dd className="text-3xl font-semibold tracking-[-0.04em] tabular-nums">{share(data.bot_requests)}</dd>
        </div>
        {Object.entries(data.statuses).map(([code, n]) => (
          <div key={code}>
            <dt className="text-[12px] text-muted">{code}</dt>
            <dd className={`text-3xl font-semibold tracking-[-0.04em] tabular-nums ${code === "5xx" && n > 0 ? "text-danger" : ""}`}>{n}</dd>
          </div>
        ))}
      </dl>
      <div className="grid gap-x-10 gap-y-5 md:grid-cols-2 xl:grid-cols-3">
        {lists
          .filter(([, rows]) => rows.length > 0)
          .map(([title, rows]) => (
            <div key={title}>
              <h3 className="mb-1 text-[12px] font-medium text-muted">{title}</h3>
              <ul className="divide-y divide-line text-[13px]">
                {rows.slice(0, 6).map(([name, n]) => (
                  <li key={name} className="flex justify-between gap-3 py-1">
                    <span className="min-w-0 truncate font-mono text-[12px]">{name}</span>
                    <span className="tabular-nums text-muted">{n}</span>
                  </li>
                ))}
              </ul>
            </div>
          ))}
      </div>
    </section>
  );
}