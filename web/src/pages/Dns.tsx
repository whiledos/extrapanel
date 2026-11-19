import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect, useState, type FormEvent } from "react";
import { api, ApiError } from "../lib/api";
import { useI18n } from "../lib/i18n";
import { can, useMe } from "../lib/session";
import { Badge, Button, Card, ConfirmButton, Dialog, Field, Input, Mono, PageHeader, useToast } from "../ui/kit";
import { InstallButton } from "../ui/install";
import { Empty, ListSkeleton } from "../ui/host";

interface Zone {
  id: string;
  name: string;
  kind: "local" | "cloudflare";
  records: number;
}

interface Overview {
  installed: boolean;
  server?: "powerdns" | "bind" | null;
  unsynced?: number;
  running: boolean;
  zones: Zone[];
  ipv4: string | null;
  ipv6: string | null;
  name_servers: string[];
  cloudflare: boolean;
}

interface RecordRow {
  id: string;
  name: string;
  rtype: string;
  content: string;
  ttl: number;
  priority: number | null;
  auto_site?: string | null;
  proxied?: boolean;
}

const TYPES = ["A", "AAAA", "CNAME", "MX", "TXT", "NS", "SRV", "CAA"] as const;

export function Dns() {
  const { t } = useI18n();
  const { data: me } = useMe();

  const manage = can(me, "dns", "manage");
  const toast = useToast();
  const qc = useQueryClient();
  const fail = (e: unknown) => toast("danger", e instanceof ApiError ? e.message : t("err.generic"));
  const sync = useMutation({
    mutationFn: () => api.post("/dns/sync"),
    onSuccess: () => {
      toast("ok", t("dns.synced"));
      void qc.invalidateQueries({ queryKey: ["dns"] });
    },
    onError: fail,
  });
  const removeServer = useMutation({
    mutationFn: () => api.request("DELETE", "/dns/server"),
    onSuccess: () => {
      toast("ok", t("dns.removed"));
      void qc.invalidateQueries({ queryKey: ["dns"] });
      void qc.invalidateQueries({ queryKey: ["stack"] });
    },
    onError: fail,
  });
  const [zoneId, setZoneId] = useState<string | null>(null);
  const [dialog, setDialog] = useState<"zone" | "server" | "cloudflare" | null>(null);
  const { data, isLoading } = useQuery({ queryKey: ["dns"], queryFn: () => api.get<Overview>("/dns") });

  const zones = data?.zones ?? [];
  const current = zones.find((z) => z.id === zoneId) ?? zones[0] ?? null;

  return (
    <div>
      <PageHeader
        title={t("nav.dns")}
        actions={
          manage && (
            <div className="flex flex-wrap gap-2">
              <Button onClick={() => setDialog("cloudflare")}>Cloudflare</Button>
              <Button onClick={() => setDialog("server")}>{t("dns.server")}</Button>
              <Button variant="primary" onClick={() => setDialog("zone")}>+ {t("dns.add_zone")}</Button>
            </div>
          )
        }
      />
      {data && !data.installed && (
        <div className="mb-8 flex flex-wrap items-center justify-between gap-3 border border-line-strong p-4">
          <p className="text-[13px]">{t("dns.not_installed")}</p>
          {manage && (
            <div className="flex flex-wrap gap-2">
              <InstallButton id="bind" title="BIND" label={t("dns.install_bind")} />
              <InstallButton id="powerdns" title="PowerDNS" variant="secondary" label={t("dns.install")} />
            </div>
          )}
        </div>
      )}

      {data?.installed && manage && (
        <div className="mb-6 flex flex-wrap items-center gap-3">
          <Badge tone={data.running ? "ok" : "warn"}>{data.server === "bind" ? "BIND" : "PowerDNS"}</Badge>
          {(data.unsynced ?? 0) > 0 && (
            <Button variant="primary" loading={sync.isPending} onClick={() => sync.mutate()}>
              {t("dns.sync", { n: data.unsynced ?? 0 })}
            </Button>
          )}
          <ConfirmButton variant="ghost" armedLabel={` — ${t("dns.remove_sure")}`} loading={removeServer.isPending} onConfirm={() => removeServer.mutate()}>
            {t("dns.remove", { name: data.server === "bind" ? "BIND" : "PowerDNS" })}
          </ConfirmButton>
        </div>
      )}
      <div className="grid items-start gap-5 lg:grid-cols-[22rem_minmax(0,1fr)]">
          <Card title={t("dns.zones")}>
            {isLoading ? (
              <ListSkeleton />
            ) : zones.length === 0 ? (
              <Empty>{t("dns.no_zones")}</Empty>
            ) : (
              <ul className="divide-y divide-line">
                {zones.map((z) => (
                  <li key={z.id}>
                    <button
                      type="button"
                      onClick={() => setZoneId(z.id)}
                      aria-current={current?.id === z.id}
                      className="flex w-full items-center justify-between gap-3 py-3 text-left hover:bg-hover sm:px-2"
                    >
                      <span className="flex items-center gap-2">
                        <span className="font-mono text-[15px] font-semibold">{z.name}</span>
                        {z.kind === "cloudflare" && <Badge>Cloudflare</Badge>}
                        {current?.id === z.id && <Badge tone="accent">●</Badge>}
                      </span>
                      <span className="text-[12px] text-muted">{t("dns.records", { n: z.records })}</span>
                    </button>
                  </li>
                ))}
              </ul>
            )}
          </Card>
          {current ? <Records zone={current} /> : <Card>{isLoading ? <ListSkeleton /> : <Empty>{t("dns.pick")}</Empty>}</Card>}
      </div>

      <Dialog open={dialog === "zone"} onClose={() => setDialog(null)} title={t("dns.add_zone")}>
        <AddZone bare disabled={!data?.installed} onDone={() => setDialog(null)} />
      </Dialog>
      <Dialog open={dialog === "server"} onClose={() => setDialog(null)} title={t("dns.server")}>
        {data && <ServerCard bare overview={data} />}
      </Dialog>
      <Dialog open={dialog === "cloudflare"} onClose={() => setDialog(null)} title="Cloudflare">
        {data && <CloudflareCard bare connected={data.cloudflare} />}
      </Dialog>
    </div>
  );
}

function AddZone({ disabled, bare, onDone }: { disabled: boolean; bare?: boolean; onDone?: () => void }) {
  const { t } = useI18n();
  const [name, setName] = useState("");
  const [error, setError] = useState<string | null>(null);
  const qc = useQueryClient();
  const create = useMutation({
    mutationFn: () => api.post("/dns/zones", { name }),
    onSuccess: () => {
      setName("");
      setError(null);
      onDone?.();
      void qc.invalidateQueries({ queryKey: ["dns"] });
    },
    onError: (e) => setError(e instanceof ApiError ? e.message : t("err.generic")),
  });
  function submit(e: FormEvent) {
    e.preventDefault();
    create.mutate();
  }
  return (
    <Card bare={bare} title={bare ? undefined : t("dns.add_zone")}>
      <form onSubmit={submit} className="space-y-4">
        <Field label={t("dns.zone_name")} hint={t("dns.zone_hint")} error={error}>
          {(id) => <Input id={id} value={name} onChange={(e) => setName(e.target.value)} className="font-mono" placeholder="example.com" required invalid={!!error} />}
        </Field>
        <Button type="submit" variant="primary" loading={create.isPending} disabled={disabled || !name.trim()}>
          {t("dns.add_zone")}
        </Button>
      </form>
    </Card>
  );
}

/** The addresses new records point at, and the name servers new zones announce. */
function ServerCard({ overview, bare }: { overview: Overview; bare?: boolean }) {
  const { t } = useI18n();
  const toast = useToast();
  const qc = useQueryClient();
  const fail = (e: unknown) => toast("danger", e instanceof ApiError ? e.message : t("err.generic"));
  const [v4, setV4] = useState("");
  const [v6, setV6] = useState("");
  const [ns, setNs] = useState("");
  useEffect(() => {
    setV4(overview.ipv4 ?? "");
    setV6(overview.ipv6 ?? "");
    setNs(overview.name_servers.join(", "));
  }, [overview]);
  const save = useMutation({
    mutationFn: () => api.put("/dns/settings", { ipv4: v4, ipv6: v6, name_servers: ns }),
    onSuccess: () => {
      toast("ok", t("dns.saved"));
      void qc.invalidateQueries({ queryKey: ["dns"] });
    },
    onError: fail,
  });
  const detect = useMutation({
    mutationFn: () => api.post<{ ipv4: string | null; ipv6: string | null }>("/dns/detect"),
    onSuccess: (r) => {
      if (r.ipv4) setV4(r.ipv4);
      if (r.ipv6) setV6(r.ipv6);
    },
    onError: fail,
  });
  return (
    <Card bare={bare} title={bare ? undefined : t("dns.server")} action={<Button size="sm" variant="ghost" loading={detect.isPending} onClick={() => detect.mutate()}>{t("dns.detect")}</Button>}>
      <div className="space-y-4">
        <Field label={t("dns.ipv4")}>{(id) => <Input id={id} value={v4} onChange={(e) => setV4(e.target.value)} className="font-mono" placeholder="203.0.113.7" />}</Field>
        <Field label={t("dns.ipv6")}>{(id) => <Input id={id} value={v6} onChange={(e) => setV6(e.target.value)} className="font-mono" placeholder="2001:db8::7" />}</Field>
        <Field label={t("dns.ns")} hint={t("dns.ns_hint")}>{(id) => <Input id={id} value={ns} onChange={(e) => setNs(e.target.value)} className="font-mono" placeholder="ns1.example.com" />}</Field>
        <Button variant="primary" loading={save.isPending} onClick={() => save.mutate()}>
          {t("common.save")}
        </Button>
        <p className="text-[12px] text-muted">{t("dns.server_hint")}</p>
      </div>
    </Card>
  );
}

function Records({ zone }: { zone: Zone }) {
  const { t } = useI18n();
  const { data: me } = useMe();
  const toast = useToast();
  const qc = useQueryClient();
  const fail = (e: unknown) => toast("danger", e instanceof ApiError ? e.message : t("err.generic"));
  const write = can(me, "dns", "write");
  const { data, isLoading } = useQuery({ queryKey: ["dns", "records", zone.id], queryFn: () => api.get<RecordRow[]>(`/dns/zones/${zone.id}/records`) });
  const [form, setForm] = useState({ name: "", type: "A", content: "", priority: "", ttl: "", proxied: false });
  const cf = zone.kind === "cloudflare";
  const [error, setError] = useState<string | null>(null);
  const refresh = () => {
    void qc.invalidateQueries({ queryKey: ["dns"] });
  };
  const needsPriority = form.type === "MX" || form.type === "SRV";

  const add = useMutation({
    mutationFn: () =>
      api.post(`/dns/zones/${zone.id}/records`, {
        name: form.name.trim() || "@",
        type: form.type,
        content: form.content,
        priority: needsPriority && form.priority ? Number(form.priority) : undefined,
        ttl: form.ttl ? Number(form.ttl) : undefined,
        proxied: cf && form.proxied ? true : undefined,
      }),
    onSuccess: () => {
      setForm({ ...form, name: "", content: "", priority: "" });
      setError(null);
      refresh();
    },
    onError: (e) => setError(e instanceof ApiError ? e.message : t("err.generic")),
  });
  const remove = useMutation({ mutationFn: (id: string) => api.request("DELETE", `/dns/zones/${zone.id}/records/${id}`), onSuccess: refresh, onError: fail });
  const purge = useMutation({ mutationFn: () => api.post(`/dns/zones/${zone.id}/purge`), onSuccess: () => toast("ok", t("dns.purged")), onError: fail });
  const dropZone = useMutation({ mutationFn: () => api.request("DELETE", `/dns/zones/${zone.id}`), onSuccess: refresh, onError: fail });

  function submit(e: FormEvent) {
    e.preventDefault();
    add.mutate();
  }
  const select = "h-8 rounded-md border border-line bg-raised px-2 text-[13px]";

  return (
    <Card
      title={<span className="font-mono">{zone.name}</span>}
      action={
        <span className="flex gap-1">
          {cf && write && (
            <Button size="sm" variant="ghost" loading={purge.isPending} onClick={() => purge.mutate()}>
              {t("dns.purge")}
            </Button>
          )}
          {can(me, "dns", "manage") && (
            <ConfirmButton size="sm" variant="ghost" armedLabel={` — ${t("host.sure")}`} onConfirm={() => dropZone.mutate()}>
              {cf ? t("dns.forget_zone") : t("dns.delete_zone")}
            </ConfirmButton>
          )}
        </span>
      }
    >
      {isLoading ? (
        <ListSkeleton />
      ) : !data || data.length === 0 ? (
        <Empty>{t("dns.no_records")}</Empty>
      ) : (
        <div className="overflow-x-auto">
          <table className="w-full min-w-[34rem] text-left text-[13px]">
            <thead>
              <tr className="text-[12px] text-muted">
                <th className="py-2 pr-3 font-medium">{t("dns.name")}</th>
                <th className="py-2 pr-3 font-medium">{t("dns.type")}</th>
                <th className="py-2 pr-3 font-medium">{t("dns.content")}</th>
                <th className="py-2 pr-3 font-medium">{t("dns.ttl")}</th>
                <th />
              </tr>
            </thead>
            <tbody className="divide-y divide-line">
              {data.map((r) => (
                <tr key={r.id}>
                  <td className="py-2 pr-3"><Mono>{r.name}</Mono></td>
                  <td className="py-2 pr-3">
                    <Badge>{r.rtype}</Badge>
                    {r.proxied && <Badge tone="accent" className="ml-1">{t("dns.proxied")}</Badge>}
                  </td>
                  <td className="max-w-[20rem] truncate py-2 pr-3">
                    <Mono>{r.priority !== null ? `${r.priority} ` : ""}{r.content}</Mono>
                    {r.auto_site && <span className="ml-2 text-[12px] text-muted">{t("dns.auto")}</span>}
                  </td>
                  <td className="py-2 pr-3 text-muted">{r.ttl === 1 ? t("dns.auto_ttl") : r.ttl}</td>
                  <td className="py-2 text-right">
                    {write && (
                      <ConfirmButton size="sm" variant="ghost" armedLabel={` — ${t("host.sure")}`} onConfirm={() => remove.mutate(r.id)}>
                        {t("host.delete")}
                      </ConfirmButton>
                    )}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}

      {write && (
        <form onSubmit={submit} className="mt-6 grid gap-3 border-t border-line pt-4 sm:grid-cols-[9rem_6rem_minmax(0,1fr)]">
          <Field label={t("dns.name")} hint={t("dns.name_hint")}>
            {(id) => <Input id={id} value={form.name} onChange={(e) => setForm({ ...form, name: e.target.value })} className="font-mono" placeholder="@" />}
          </Field>
          <Field label={t("dns.type")}>
            {(id) => (
              <select id={id} value={form.type} onChange={(e) => setForm({ ...form, type: e.target.value })} className={select}>
                {TYPES.map((x) => (
                  <option key={x}>{x}</option>
                ))}
              </select>
            )}
          </Field>
          <Field label={t("dns.content")} error={error}>
            {(id) => <Input id={id} value={form.content} onChange={(e) => setForm({ ...form, content: e.target.value })} className="font-mono" required invalid={!!error} />}
          </Field>
          {needsPriority && (
            <Field label={t("dns.priority")}>
              {(id) => <Input id={id} type="number" min={0} max={65535} value={form.priority} onChange={(e) => setForm({ ...form, priority: e.target.value })} required />}
            </Field>
          )}
          <Field label={t("dns.ttl")} optional={t("common.optional")}>
            {(id) => <Input id={id} type="number" min={60} max={86400} value={form.ttl} onChange={(e) => setForm({ ...form, ttl: e.target.value })} placeholder="3600" />}
          </Field>
          {cf && (
            <label className="flex items-center gap-2 self-end pb-2 text-[13px]">
              <input type="checkbox" checked={form.proxied} onChange={(e) => setForm({ ...form, proxied: e.target.checked })} className="accent-[var(--accent)]" />
              {t("dns.proxy")}
            </label>
          )}
          <div className="flex items-end">
            <Button type="submit" variant="primary" loading={add.isPending}>
              {t("dns.add_record")}
            </Button>
          </div>
        </form>
      )}
    </Card>
  );
}

/** Connects a Cloudflare account and brings its zones under the panel's DNS section. */
function CloudflareCard({ connected, bare }: { connected: boolean; bare?: boolean }) {
  const { t } = useI18n();
  const toast = useToast();
  const qc = useQueryClient();
  const fail = (e: unknown) => toast("danger", e instanceof ApiError ? e.message : t("err.generic"));
  const [token, setToken] = useState("");
  const refresh = () => void qc.invalidateQueries({ queryKey: ["dns"] });
  const zones = useQuery({ queryKey: ["dns", "cloudflare", "zones"], queryFn: () => api.get<{ id: string; name: string; imported: boolean }[]>("/dns/cloudflare/zones"), enabled: connected, retry: false });
  const connect = useMutation({
    mutationFn: () => api.put("/dns/cloudflare", { token: token.trim() }),
    onSuccess: () => {
      setToken("");
      refresh();
    },
    onError: fail,
  });
  const disconnect = useMutation({ mutationFn: () => api.request("DELETE", "/dns/cloudflare"), onSuccess: refresh, onError: fail });
  const importZone = useMutation({ mutationFn: (id: string) => api.post("/dns/cloudflare/zones", { id }), onSuccess: refresh, onError: fail });

  return (
    <Card bare={bare} title={bare ? undefined : "Cloudflare"} action={connected && <Badge tone="ok">{t("dns.connected")}</Badge>}>
      {connected ? (
        <div className="space-y-3">
          {(zones.data ?? []).filter((z) => !z.imported).map((z) => (
            <div key={z.id} className="flex items-center justify-between gap-3 text-[13px]">
              <Mono>{z.name}</Mono>
              <Button size="sm" loading={importZone.isPending && importZone.variables === z.id} onClick={() => importZone.mutate(z.id)}>
                {t("dns.import")}
              </Button>
            </div>
          ))}
          <ConfirmButton size="sm" variant="ghost" armedLabel={` — ${t("host.sure")}`} onConfirm={() => disconnect.mutate()}>
            {t("dns.disconnect")}
          </ConfirmButton>
        </div>
      ) : (
        <div className="space-y-3">
          <Field label={t("dns.cf_token")} hint={t("dns.cf_token_hint")}>
            {(id) => <Input id={id} type="password" autoComplete="off" value={token} onChange={(e) => setToken(e.target.value)} className="font-mono" />}
          </Field>
          <Button variant="primary" disabled={token.trim().length < 20} loading={connect.isPending} onClick={() => connect.mutate()}>
            {t("dns.connect")}
          </Button>
        </div>
      )}
    </Card>
  );
}
