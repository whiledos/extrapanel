import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { PlayCircle } from "lucide-react";
import clsx from "clsx";
import { Link } from "react-router";
import { SiteStatusBadge, httpsBadge } from "../ui/site";
import { api, type SiteView, type SystemInfo } from "../lib/api";
import { formatBytes, formatDuration, formatRate, percent } from "../lib/format";
import { useI18n } from "../lib/i18n";
import { useLive } from "../lib/live";
import { can, useMe } from "../lib/session";
import { Badge, Button, Card, Mono, PageHeader, Progress, Skeleton, Spark, useToast } from "../ui/kit";

interface ServiceRow {
  unit: string;
  active: boolean;
  state: string;
  enabled: boolean;
}

export function Dashboard() {
  const { t } = useI18n();
  const toast = useToast();
  const qc = useQueryClient();
  const { data: me } = useMe();
  const live = useLive();

  const info = useQuery({ queryKey: ["system"], queryFn: () => api.get<SystemInfo>("/system/info"), refetchInterval: 30_000 });
  const services = useQuery({ queryKey: ["services"], queryFn: () => api.get<ServiceRow[]>("/system/services"), refetchInterval: 20_000 });
  const sites = useQuery({ queryKey: ["sites"], queryFn: () => api.get<SiteView[]>("/sites") });
  const selfcheck = useMutation({
    mutationFn: () => api.post("/jobs/selfcheck"),
    onSuccess: () => void qc.invalidateQueries({ queryKey: ["jobs"] }),
    onError: (e) => toast("danger", e instanceof Error ? e.message : t("err.generic")),
  });

  const m = live.metrics ?? info.data?.metrics ?? null;
  const ready = m !== null && m.mem_total > 0;
  const memPct = m ? percent(m.mem_used, m.mem_total) : 0;
  const host = info.data?.host;
  const agent = info.data?.agent;

  const failed = (services.data ?? []).filter((s) => s.state === "failed").length + (sites.data ?? []).filter((s) => s.status === "error").length;
  const agentDown = agent !== undefined && !agent.reachable;
  const headline = agentDown ? t("dash.agent_offline") : failed > 0 ? t("dash.attention", { n: failed }) : t("dash.ok");

  return (
    <div>
      <PageHeader
        title={headline}
        description={[host?.hostname, host?.os, sites.data ? t("dash.sites_count", { n: sites.data.length }) : null, m ? `${t("dash.uptime")} ${formatDuration(m.uptime_secs)}` : null].filter(Boolean).join("  ·  ")}
        actions={
          can(me, "jobs", "write") && (
            <Button variant="secondary" onClick={() => selfcheck.mutate()} loading={selfcheck.isPending}>
              <PlayCircle className="size-4" />
              {t("dash.selfcheck")}
            </Button>
          )
        }
      />

      <section className="grid gap-5 sm:grid-cols-2 xl:grid-cols-4" aria-label="Live load">
        <Reading label={t("dash.cpu")} value={ready ? `${m.cpu_percent.toFixed(0)}%` : null} note={ready ? t("dash.cores", { n: m.cpu_count }) : ""}>
          <Spark data={live.history.cpu} max={100} />
        </Reading>
        <Reading label={t("dash.memory")} value={ready ? `${memPct.toFixed(0)}%` : null} note={ready ? `${formatBytes(m.mem_used)} / ${formatBytes(m.mem_total)}` : ""}>
          <Spark data={live.history.mem} max={100} />
        </Reading>
        <Reading label={t("dash.network")} value={ready ? formatRate(m.net_rx_bps) : null} note={ready ? `${t("dash.up")} ${formatRate(m.net_tx_bps)}` : ""} small>
          <Spark data={live.history.rx} />
        </Reading>
        <Reading label={t("dash.load")} value={ready ? m.load[0].toFixed(2) : null} note={ready ? `${m.load[1].toFixed(2)}  ${m.load[2].toFixed(2)}` : ""}>
          <div className="flex h-8 items-end gap-1" aria-hidden>
            {(ready ? m.load : [0, 0, 0]).map((l, i) => (
              <div key={i} className="flex-1 rounded-sm bg-fg" style={{ height: `${Math.max(8, Math.min(100, (l / Math.max(1, m?.cpu_count ?? 1)) * 100))}%`, opacity: 1 - i * 0.3 }} />
            ))}
          </div>
        </Reading>
      </section>

      <div className="mt-5 grid gap-5 lg:grid-cols-2 2xl:grid-cols-3">
        <Card title={t("nav.sites")} action={<Link to="/sites" className="text-[13px] font-medium text-muted underline-offset-4 hover:text-fg hover:underline">{t("ledger.all")}</Link>}>
          {sites.isLoading ? (
            <Skeleton className="h-24" />
          ) : !sites.data || sites.data.length === 0 ? (
            <div>
              <p className="text-[14px] text-muted">{t("sites.empty_hint")}</p>
              {can(me, "sites", "write") && (
                <Link to="/sites/new" className="mt-3 inline-block">
                  <Button variant="primary">{t("sites.new")}</Button>
                </Link>
              )}
            </div>
          ) : (
            <ul className="divide-y divide-line">
              {sites.data.slice(0, 8).map((s) => (
                <li key={s.site.id}>
                  <Link to={`/sites/${s.site.id}`} className="flex items-center gap-3 py-2.5 hover:bg-hover">
                    <span className="min-w-0 flex-1 truncate text-[15px] font-medium">{s.site.domains.primary}</span>
                    {httpsBadge(s, t)}
                    <SiteStatusBadge status={s.status} />
                  </Link>
                </li>
              ))}
            </ul>
          )}
        </Card>

        <Card title={t("dash.services")}>
          {services.isLoading ? (
            <Skeleton className="h-24" />
          ) : !services.data || services.data.length === 0 ? (
            <p className="text-[13px] text-muted">{t("dash.no_services")}</p>
          ) : (
            <ul className="divide-y divide-line">
              {services.data.map((s) => (
                <li key={s.unit} className="flex items-center gap-3 py-2.5">
                  <span className={clsx("size-2.5 shrink-0 rounded-full", s.state === "failed" ? "bg-danger" : s.active ? "bg-ok" : "bg-warn")} />
                  <Mono className="flex-1 text-[13px]">{s.unit}</Mono>
                  <Badge tone={s.state === "failed" ? "danger" : s.active ? "ok" : s.state === "dry-run" ? "warn" : "neutral"}>{s.state}</Badge>
                </li>
              ))}
            </ul>
          )}
        </Card>

        <Card title={t("dash.disk")}>
          {!ready ? (
            <Skeleton className="h-24" />
          ) : m.disks.length === 0 ? (
            <p className="text-[13px] text-muted">—</p>
          ) : (
            <ul className="space-y-4">
              {m.disks.map((d) => (
                <li key={d.mount}>
                  <div className="mb-1.5 flex items-baseline justify-between gap-3">
                    <Mono>{d.mount}</Mono>
                    <span className="text-[12px] text-muted tabular-nums">
                      {formatBytes(d.used)} / {formatBytes(d.total)} · <span className="font-semibold text-fg">{percent(d.used, d.total).toFixed(0)}%</span>
                    </span>
                  </div>
                  <Progress value={percent(d.used, d.total)} />
                </li>
              ))}
            </ul>
          )}
        </Card>
      </div>

      <dl className="mt-5 flex flex-wrap gap-x-10 gap-y-3 rounded-xl border border-line bg-surface px-5 py-4 text-[13px]">
        {[
          [t("dash.kernel"), host?.kernel],
          [t("dash.arch"), host?.arch],
          [t("dash.panel"), info.data?.panel_version],
        ].map(([k, v]) => (
          <div key={k}>
            <dt className="xp-label">{k}</dt>
            <dd className="mt-0.5 font-mono text-[12px]">{v ?? "—"}</dd>
          </div>
        ))}
        <div>
          <dt className="xp-label">{t("dash.agent")}</dt>
          <dd className="mt-0.5 flex items-center gap-2">
            {agent?.reachable ? <Badge tone="ok">{t("dash.agent_ok")}</Badge> : <Badge tone="danger">{t("dash.agent_down")}</Badge>}
            {host?.dry_run && <Badge tone="warn">dry-run</Badge>}
          </dd>
        </div>
      </dl>
      {agent && !agent.reachable && <p className="mt-3 text-[13px] text-muted">{t("dash.agent_help")}</p>}
      {host?.dry_run && <p className="mt-3 text-[13px] text-muted">{t("dash.agent_dry")}</p>}
    </div>
  );
}

function Reading({ label, value, note, small, children }: { label: string; value: string | null; note: string; small?: boolean; children: React.ReactNode }) {
  return (
    <div className="xp-card min-w-0 rounded-xl border border-line bg-surface p-5 shadow-[var(--shadow)]">
      <div className="xp-label">{label}</div>
      {value === null ? <Skeleton className="mt-2 h-14 w-32" /> : <div className={clsx("xp-figure mt-2 truncate", small && "!text-[clamp(1.75rem,3vw,2.5rem)] !leading-[1.4]")}>{value}</div>}
      <div className="mt-1 h-5 truncate text-[12px] text-muted tabular-nums">{note}</div>
      <div className="mt-3">{children}</div>
    </div>
  );
}
