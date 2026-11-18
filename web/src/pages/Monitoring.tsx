import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import clsx from "clsx";
import { useEffect, useState } from "react";
import { api, ApiError } from "../lib/api";
import { formatRate, formatTime } from "../lib/format";
import { useI18n } from "../lib/i18n";
import { can, useMe } from "../lib/session";
import { Badge, Button, Card, Field, Input, PageHeader, useToast } from "../ui/kit";
import { LineChart } from "../ui/chart";
import { Empty, ListSkeleton } from "../ui/host";

interface Sample {
  ts: number;
  cpu: number;
  mem: number;
  disk: number;
  load1: number;
  rx: number;
  tx: number;
}
interface Alert {
  id: string;
  kind: string;
  message: string;
  opened_at: number;
  resolved_at: number | null;
}
interface Config {
  enabled: boolean;
  cpu: number;
  mem: number;
  disk: number;
  webhook: string | null;
}

const RANGES = [
  { h: 1, key: "mon.1h" },
  { h: 6, key: "mon.6h" },
  { h: 24, key: "mon.24h" },
  { h: 168, key: "mon.7d" },
  { h: 336, key: "mon.14d" },
] as const;

export function Monitoring() {
  const { t, locale } = useI18n();
  const { data: me } = useMe();
  const qc = useQueryClient();
  const toast = useToast();
  const manage = can(me, "monitoring", "manage");
  const [hours, setHours] = useState(24);
  const history = useQuery({ queryKey: ["mon-history", hours], queryFn: () => api.get<Sample[]>(`/monitoring/history?hours=${hours}`), refetchInterval: 60_000 });
  const alerts = useQuery({ queryKey: ["mon-alerts"], queryFn: () => api.get<Alert[]>("/monitoring/alerts"), refetchInterval: 60_000 });
  const config = useQuery({ queryKey: ["mon-config"], queryFn: () => api.get<Config>("/monitoring/config") });
  const [form, setForm] = useState<Config>({ enabled: true, cpu: 90, mem: 90, disk: 90, webhook: "" });
  useEffect(() => {
    if (config.data) setForm({ ...config.data, webhook: config.data.webhook ?? "" });
  }, [config.data]);

  const fail = (e: unknown) => toast("danger", e instanceof ApiError ? e.message : t("err.generic"));
  const save = useMutation({
    mutationFn: () => api.put("/monitoring/config", form),
    onSuccess: () => {
      toast("ok", t("host.saved"));
      void qc.invalidateQueries({ queryKey: ["mon-config"] });
    },
    onError: fail,
  });
  const test = useMutation({ mutationFn: () => api.post("/monitoring/test"), onSuccess: () => toast("ok", t("mon.sent")), onError: fail });

  const pts = history.data ?? [];
  const series = (pick: (s: Sample) => number) => pts.map((s) => ({ ts: s.ts, v: pick(s) }));
  const pct = (v: number) => `${v.toFixed(0)}%`;
  const open = (alerts.data ?? []).filter((a) => a.resolved_at === null);

  return (
    <div>
      <PageHeader title={t("nav.monitoring")} description={t("mon.desc")} />

      {open.length > 0 && (
        <div className="mb-8 border-2 border-danger bg-danger/10 p-4" role="alert">
          {open.map((a) => (
            <p key={a.id} className="text-[14px] font-medium">
              {a.message}
            </p>
          ))}
        </div>
      )}

      <div className="mb-6 flex gap-1" role="tablist" aria-label={t("mon.range")}>
        {RANGES.map((r) => (
          <button
            key={r.h}
            role="tab"
            aria-selected={hours === r.h}
            onClick={() => setHours(r.h)}
            className={clsx("rounded-md px-3 py-1.5 text-[13px] font-medium", hours === r.h ? "bg-fg text-bg" : "text-muted hover:bg-hover hover:text-fg")}
          >
            {t(r.key)}
          </button>
        ))}
      </div>

      {history.isLoading ? (
        <ListSkeleton />
      ) : pts.length < 2 ? (
        <Empty>{t("mon.collecting")}</Empty>
      ) : (
        <div className="grid gap-x-12 gap-y-9 lg:grid-cols-2">
          <Chart title={t("dash.cpu")} value={pct(pts[pts.length - 1]!.cpu)}>
            <LineChart points={series((s) => s.cpu)} max={100} format={pct} label={t("dash.cpu")} />
          </Chart>
          <Chart title={t("dash.memory")} value={pct(pts[pts.length - 1]!.mem)}>
            <LineChart points={series((s) => s.mem)} max={100} format={pct} label={t("dash.memory")} />
          </Chart>
          <Chart title={t("mon.disk")} value={pct(pts[pts.length - 1]!.disk)}>
            <LineChart points={series((s) => s.disk)} max={100} format={pct} label={t("mon.disk")} />
          </Chart>
          <Chart title={t("dash.load")} value={pts[pts.length - 1]!.load1.toFixed(2)}>
            <LineChart points={series((s) => s.load1)} format={(v) => v.toFixed(2)} label={t("dash.load")} />
          </Chart>
          <Chart title={`${t("dash.network")} · ${t("dash.down")}`} value={formatRate(pts[pts.length - 1]!.rx)}>
            <LineChart points={series((s) => s.rx)} format={formatRate} label={t("dash.down")} />
          </Chart>
          <Chart title={`${t("dash.network")} · ${t("dash.up")}`} value={formatRate(pts[pts.length - 1]!.tx)}>
            <LineChart points={series((s) => s.tx)} format={formatRate} label={t("dash.up")} />
          </Chart>
        </div>
      )}

      <div className="mt-14 grid gap-x-12 gap-y-10 lg:grid-cols-2">
        <Card title={t("mon.alerts")}>
          {(alerts.data ?? []).length === 0 ? (
            <Empty>{t("mon.no_alerts")}</Empty>
          ) : (
            <ul className="divide-y divide-line">
              {(alerts.data ?? []).map((a) => (
                <li key={a.id} className="flex items-start gap-3 py-2.5">
                  <Badge tone={a.resolved_at ? "ok" : "danger"}>{a.resolved_at ? t("mon.resolved") : t("mon.open")}</Badge>
                  <div className="min-w-0 flex-1">
                    <div className="text-[13px]">{a.message}</div>
                    <div className="text-[12px] text-muted tabular-nums">{formatTime(a.opened_at, locale)}</div>
                  </div>
                </li>
              ))}
            </ul>
          )}
        </Card>

        <Card title={t("mon.rules")}>
          <div className="space-y-4">
            <label className="flex items-center gap-2.5 text-[14px]">
              <input type="checkbox" checked={form.enabled} onChange={(e) => setForm({ ...form, enabled: e.target.checked })} disabled={!manage} className="size-4 accent-[var(--accent)]" />
              {t("mon.enabled")}
            </label>
            <div className="grid grid-cols-3 gap-3">
              {(["cpu", "mem", "disk"] as const).map((k) => (
                <Field key={k} label={`${t(k === "cpu" ? "dash.cpu" : k === "mem" ? "dash.memory" : "mon.disk")}, %`}>
                  {(id) => <Input id={id} value={String(form[k])} inputMode="numeric" disabled={!manage} onChange={(e) => setForm({ ...form, [k]: Number(e.target.value.replace(/\D/g, "")) || 0 })} />}
                </Field>
              ))}
            </div>
            <Field label={t("mon.webhook")} hint={t("mon.webhook_hint")}>
              {(id) => <Input id={id} value={form.webhook ?? ""} onChange={(e) => setForm({ ...form, webhook: e.target.value })} className="font-mono" placeholder="https://hooks.slack.com/services/…" disabled={!manage} />}
            </Field>
            {manage && (
              <div className="flex gap-2">
                <Button variant="primary" loading={save.isPending} onClick={() => save.mutate()}>
                  {t("host.save")}
                </Button>
                <Button variant="ghost" loading={test.isPending} disabled={!config.data?.webhook} onClick={() => test.mutate()}>
                  {t("mon.test")}
                </Button>
              </div>
            )}
          </div>
        </Card>
      </div>
    </div>
  );
}

function Chart({ title, value, children }: { title: string; value: string; children: React.ReactNode }) {
  return (
    <section>
      <div className="mb-2 flex items-baseline justify-between border-t-2 border-line-strong pt-2">
        <h2 className="text-[15px] font-semibold tracking-tight">{title}</h2>
        <span className="text-[22px] font-semibold tabular-nums tracking-[-0.03em]">{value}</span>
      </div>
      {children}
    </section>
  );
}
