import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Check, Copy, RotateCw, Trash2 } from "lucide-react";
import { useEffect, useState, type FormEvent } from "react";
import { useBranding } from "../lib/brand";
import { api, ApiError, type Accepted, type ApiTokenRow, type Level, type PanelDomain, type ServiceRow } from "../lib/api";
import { formatTime } from "../lib/format";
import { useI18n, type TKey } from "../lib/i18n";
import { can, useMe } from "../lib/session";
import { Badge, Button, Card, ConfirmButton, Dot, Field, Input, Mono, Skeleton, Spinner, Stat, useToast } from "../ui/kit";

export function TokensTab() {
  const { t, locale } = useI18n();
  const { data: me } = useMe();
  const qc = useQueryClient();
  const toast = useToast();
  const { data, isLoading } = useQuery({ queryKey: ["tokens"], queryFn: () => api.get<ApiTokenRow[]>("/tokens") });
  const [name, setName] = useState("");
  const [scope, setScope] = useState<Level>("read");
  const [days, setDays] = useState("");
  const [secret, setSecret] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const create = useMutation({
    mutationFn: () => api.post<{ secret: string }>("/tokens", { name, scope, expires_in_days: days ? Number(days) : undefined }),
    onSuccess: (r) => {
      setSecret(r.secret);
      setCopied(false);
      setName("");
      setError(null);
      void qc.invalidateQueries({ queryKey: ["tokens"] });
    },
    onError: (e) => setError(e instanceof ApiError ? e.message : t("err.generic")),
  });
  const revoke = useMutation({
    mutationFn: (id: string) => api.request("DELETE", `/tokens/${id}`),
    onSuccess: () => void qc.invalidateQueries({ queryKey: ["tokens"] }),
    onError: (e) => toast("danger", e instanceof ApiError ? e.message : t("err.generic")),
  });

  // the server refuses scopes above the role; offer only what can work
  const scopes: Level[] = (["read", "write", "manage"] as const).filter((l) => me && Object.values(me.sections).some((have) => ["read", "write", "manage"].indexOf(have) >= ["read", "write", "manage"].indexOf(l)));

  function submit(e: FormEvent) {
    e.preventDefault();
    create.mutate();
  }

  return (
    <div className="max-w-2xl space-y-4">
      <p className="text-[13px] text-muted">{t("tok.hint")}</p>
      <p className="text-[13px] text-muted">
        {t("tok.mcp")} <Mono>{`${location.origin}/api/v1/mcp`}</Mono>
      </p>
      <Card>
        <form onSubmit={submit} className="grid gap-4 sm:grid-cols-[1fr_auto_auto_auto] sm:items-end">
          <Field label={t("tok.name")}>{(id) => <Input id={id} value={name} onChange={(e) => setName(e.target.value)} required maxLength={60} autoComplete="off" />}</Field>
          <Field label={t("tok.scope")}>
            {(id) => (
              <select id={id} value={scope} onChange={(e) => setScope(e.target.value as Level)} className="h-8 rounded-md border border-line bg-surface px-2 text-[13px]">
                {scopes.map((l) => (
                  <option key={l} value={l}>
                    {t(`tok.scope.${l}` as TKey)}
                  </option>
                ))}
              </select>
            )}
          </Field>
          <Field label={t("tok.expires")} optional={t("common.optional")}>{(id) => <Input id={id} value={days} onChange={(e) => setDays(e.target.value.replace(/\D/g, ""))} inputMode="numeric" className="w-24" />}</Field>
          <Button type="submit" variant="primary" loading={create.isPending} disabled={!name.trim()}>
            {t("tok.create")}
          </Button>
        </form>
        {error && (
          <p role="alert" className="mt-3 text-xs text-danger">
            {error}
          </p>
        )}
      </Card>

      {secret && (
        <div className="xp-rise rounded-lg border border-ok/40 bg-ok/10 p-4" role="status">
          <p className="mb-2 text-[13px] font-medium">{t("tok.secret")}</p>
          <div className="flex items-center gap-2">
            <Mono className="min-w-0 flex-1 select-all break-all rounded-md border border-line bg-bg px-2.5 py-1.5">{secret}</Mono>
            <Button
              size="sm"
              onClick={() => {
                void navigator.clipboard?.writeText(secret).then(() => setCopied(true));
              }}
            >
              {copied ? <Check className="size-3.5" /> : <Copy className="size-3.5" />}
              {copied ? t("common.copied") : t("common.copy")}
            </Button>
          </div>
        </div>
      )}

      {isLoading ? (
        <Skeleton className="h-24" />
      ) : !data || data.length === 0 ? (
        <p className="text-[13px] text-muted">{t("tok.empty")}</p>
      ) : (
        <div className="overflow-x-auto rounded-lg border border-line bg-surface">
          <table className="w-full text-[13px]">
            <tbody className="divide-y divide-line">
              {data.map((k) => (
                <tr key={k.id}>
                  <td className="px-4 py-2.5">
                    <div className="font-medium">{k.name}</div>
                    <Mono className="text-muted">{k.prefix}…</Mono>
                  </td>
                  <td className="px-3">
                    <Badge>{t(`tok.scope.${k.scope}` as TKey)}</Badge>
                  </td>
                  <td className="hidden px-3 text-xs text-muted sm:table-cell">
                    {k.last_used_at ? `${t("tok.last_used")}: ${formatTime(k.last_used_at, locale)}` : t("tok.never_used")}
                    <br />
                    {k.expires_at ? formatTime(k.expires_at, locale) : t("tok.no_expiry")}
                  </td>
                  <td className="px-4 text-right">
                    <ConfirmButton size="sm" onConfirm={() => revoke.mutate(k.id)} armedLabel={t("tok.revoke")} aria-label={`${t("tok.revoke")}: ${k.name}`} title={t("tok.revoke")}>
                      <Trash2 className="size-3.5" />
                    </ConfirmButton>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
    </div>
  );
}

export function ServicesTab() {
  const { t } = useI18n();
  const { data: me } = useMe();
  const qc = useQueryClient();
  const toast = useToast();
  const { data, isLoading, error } = useQuery({ queryKey: ["services"], queryFn: () => api.get<ServiceRow[]>("/system/services"), refetchInterval: 15_000 });
  const control = useMutation({
    mutationFn: ({ unit, action }: { unit: string; action: string }) => api.post(`/system/services/${unit}/${action}`),
    onSuccess: () => void qc.invalidateQueries({ queryKey: ["services"] }),
    onError: (e) => toast("danger", e instanceof ApiError ? e.message : t("err.generic")),
  });
  const manage = can(me, "settings", "manage");

  if (isLoading) return <Skeleton className="h-32 max-w-2xl" />;
  if (error) return <p className="text-[13px] text-danger">{error instanceof ApiError ? error.message : t("err.generic")}</p>;
  return (
    <div className="max-w-2xl space-y-3">
      <p className="text-[13px] text-muted">{t("svc.hint")}</p>
      {!data || data.length === 0 ? (
        <p className="text-[13px] text-muted">{t("svc.empty")}</p>
      ) : (
        <ul className="divide-y divide-line rounded-lg border border-line bg-surface">
          {data.map((s) => {
            const tone = s.state === "failed" ? "danger" : s.active ? "ok" : s.state === "dry-run" ? "warn" : "neutral";
            const label = s.state === "failed" ? t("svc.failed") : s.active ? t("svc.running") : s.state === "dry-run" ? t("svc.dry_run") : t("svc.stopped");
            return (
              <li key={s.unit} className="flex flex-wrap items-center gap-3 px-4 py-2.5">
                <Dot tone={tone} />
                <Mono className="w-32 shrink-0 text-[13px]">{s.unit}</Mono>
                <span className="text-xs text-muted">{label}</span>
                {s.enabled && <Badge>{t("svc.boot")}</Badge>}
                {manage && (
                  <span className="ml-auto flex gap-1">
                    {(["start", "stop", "restart", "reload"] as const).map((a) => (
                      <ConfirmButton
                        key={a}
                        size="sm"
                        armedLabel="?"
                        disabled={control.isPending || (a === "start" && s.active) || (a === "stop" && !s.active && s.state !== "dry-run")}
                        onConfirm={() => control.mutate({ unit: s.unit, action: a })}
                        aria-label={`${t(`svc.${a}` as TKey)}: ${s.unit}`}
                      >
                        {a === "restart" && <RotateCw className="size-3.5" />}
                        {t(`svc.${a}` as TKey)}
                      </ConfirmButton>
                    ))}
                  </span>
                )}
              </li>
            );
          })}
          </ul>
        )}
    </div>
  );
}

interface ComponentRow {
  id: string;
  label: string;
  group: "web" | "php" | "data" | "runtime" | "dns" | "security";
  installed: boolean;
  version: string | null;
}

/** Installable software. Each install is a task with live progress. */
export function SoftwareTab() {
  const { t } = useI18n();
  const { data: me } = useMe();
  const qc = useQueryClient();
  const toast = useToast();
  const { data, isLoading, error } = useQuery({ queryKey: ["stack"], queryFn: () => api.get<ComponentRow[]>("/stack"), refetchInterval: 15_000, retry: false });
  const install = useMutation({
    mutationFn: (id: string) => api.post(`/stack/${id}/install`),
    onSuccess: () => {
      toast("ok", t("host.started"));
      void qc.invalidateQueries({ queryKey: ["jobs"] });
    },
    onError: (e) => toast("danger", e instanceof ApiError ? e.message : t("err.generic")),
  });
  const manage = can(me, "settings", "manage");
  const groups = ["web", "php", "data", "runtime", "dns", "security"] as const;

  if (isLoading) return <Skeleton className="h-48" />;
  if (error) return <p className="text-[13px] text-muted">{error instanceof ApiError ? error.message : t("err.generic")}</p>;
  return (
    <div className="space-y-8">
      <p className="max-w-2xl text-[13px] text-muted">{t("stack.hint")}</p>
      {groups.map((g) => (
        <Card key={g} title={t(`stack.group.${g}` as TKey)}>
          <ul className="divide-y divide-line">
            {(data ?? []).filter((c) => c.group === g).map((c) => (
              <li key={c.id} className="flex items-center gap-3 py-3">
                <span className="flex-1 text-[15px] font-medium">{c.label}</span>
                {c.installed ? (
                  <>
                    {c.version && <Mono className="text-[11px] text-muted">{c.version}</Mono>}
                    <Badge tone="ok">{t("stack.installed")}</Badge>
                  </>
                ) : (
                  manage && (
                    <Button size="sm" variant="primary" loading={install.isPending && install.variables === c.id} onClick={() => install.mutate(c.id)}>
                      {t("stack.install")}
                    </Button>
                  )
                )}
              </li>
            ))}
          </ul>
        </Card>
      ))}
    </div>
  );
}
/** White-label: the name and accent colour the panel shows. */
export function BrandingCard() {
  const { t } = useI18n();
  const qc = useQueryClient();
  const toast = useToast();
  const brand = useBranding();
  const [name, setName] = useState(brand.name);
  const [accent, setAccent] = useState(brand.accent ?? "");
  useEffect(() => {
    setName(brand.name);
    setAccent(brand.accent ?? "");
  }, [brand.name, brand.accent]);
  const valid = accent === "" || /^#[0-9a-fA-F]{6}$/.test(accent);
  const save = useMutation({
    mutationFn: () => api.put("/branding", { name, accent: accent || undefined }),
    onSuccess: () => {
      toast("ok", t("brand.saved"));
      void qc.invalidateQueries({ queryKey: ["branding"] });
    },
    onError: (e) => toast("danger", e instanceof ApiError ? e.message : t("err.generic")),
  });
  return (
    <Card title={t("brand.title")}>
      <div className="grid gap-4 sm:grid-cols-[1fr_12rem]">
        <Field label={t("brand.name")}>{(id) => <Input id={id} value={name} maxLength={40} onChange={(e) => setName(e.target.value)} />}</Field>
        <Field label={t("brand.accent")} hint={t("brand.accent_hint")} error={valid ? null : t("brand.accent_bad")}>
          {(id) => (
            <div className="flex items-center gap-2">
              <input
                type="color"
                aria-label={t("brand.accent")}
                value={valid && accent ? accent : "#78abdd"}
                onChange={(e) => setAccent(e.target.value)}
                className="h-8 w-10 cursor-pointer rounded-md border border-line bg-raised p-0.5"
              />
              <Input id={id} value={accent} placeholder="#78abdd" onChange={(e) => setAccent(e.target.value)} className="font-mono" invalid={!valid} />
            </div>
          )}
        </Field>
      </div>
      <div className="mt-4 flex gap-2">
        <Button variant="primary" disabled={!valid || !name.trim()} loading={save.isPending} onClick={() => save.mutate()}>
          {t("common.save")}
        </Button>
        <Button variant="ghost" onClick={() => { setName("ExtraPanel"); setAccent(""); }}>
          {t("brand.reset")}
        </Button>
      </div>
    </Card>
  );
}
/** The panel's own domain: a proxy site in front of the panel plus a Let's Encrypt certificate that renews itself. */
export function PanelDomainCard() {
  const { t, locale } = useI18n();
  const { data: me } = useMe();
  const qc = useQueryClient();
  const toast = useToast();
  const [domain, setDomain] = useState("");
  const [email, setEmail] = useState(me?.user.email ?? "");
  const q = useQuery({
    queryKey: ["panel-domain"],
    queryFn: () => api.get<PanelDomain>("/system/panel-domain"),
    // the certificate arrives a few seconds after the site, so keep looking while it is not there yet
    refetchInterval: (query) => (query.state.data?.domain && query.state.data.https !== "lets_encrypt" && query.state.data.status !== "error" ? 3000 : false),
  });
  const set = useMutation({
    mutationFn: () => api.put<Accepted>("/system/panel-domain", { domain: domain.trim(), email: email.trim() || undefined }),
    onSuccess: () => {
      toast("ok", t("pdom.started"));
      void qc.invalidateQueries({ queryKey: ["panel-domain"] });
      void qc.invalidateQueries({ queryKey: ["jobs"] });
    },
    onError: (e) => toast("danger", e instanceof ApiError ? e.message : t("err.generic")),
  });
  const d = q.data;
  const ready = d?.domain && d.https === "lets_encrypt";
  const expires = d?.cert?.not_after;
  return (
    <Card title={t("pdom.title")}>
      <p className="mb-3 text-xs text-muted">{t("pdom.hint")}</p>
      {q.isLoading ? (
        <Skeleton className="h-16" />
      ) : d?.domain ? (
        <dl className="divide-y divide-line">
          <Stat label={t("pdom.domain")}>
            {ready ? (
              <a href={d.url ?? "#"} className="underline" target="_blank" rel="noreferrer"><Mono>{d.domain}</Mono></a>
            ) : (
              <Mono>{d.domain}</Mono>
            )}
          </Stat>
          <Stat label={t("pdom.state")}>
            {ready ? (
              <Badge tone="ok">{t("pdom.ready")}</Badge>
            ) : d.status === "error" ? (
              <Badge tone="danger">{t("pdom.failed")}</Badge>
            ) : (
              <Badge tone="accent"><Spinner className="size-3" /> {t("pdom.working")}</Badge>
            )}
          </Stat>
          {ready && expires !== undefined && <Stat label={t("pdom.expires")}>{formatTime(expires, locale)}</Stat>}
          <p className="pt-3 text-xs text-muted">{t(ready ? "pdom.renews" : "pdom.failed_hint")}</p>
        </dl>
      ) : (
        <form
          className="grid gap-4 sm:grid-cols-[1fr_1fr_auto] sm:items-end"
          onSubmit={(e: FormEvent) => {
            e.preventDefault();
            set.mutate();
          }}
        >
          <Field label={t("pdom.domain")} hint={t("pdom.domain_hint")}>
            {(id) => <Input id={id} value={domain} placeholder="panel.example.com" onChange={(e) => setDomain(e.target.value)} autoComplete="off" required />}
          </Field>
          <Field label={t("pdom.email")}>{(id) => <Input id={id} type="email" value={email} onChange={(e) => setEmail(e.target.value)} autoComplete="off" />}</Field>
          <Button type="submit" variant="primary" loading={set.isPending} disabled={!domain.trim()}>
            {t("pdom.set")}
          </Button>
        </form>
      )}
    </Card>
  );
}

/** Panel updates from signed releases: check, install, go back. */
export function UpdatesCard() {
  const { t } = useI18n();
  const toast = useToast();
  const qc = useQueryClient();
  const state = useQuery({ queryKey: ["update"], queryFn: () => api.get<{ current: string; channel: string; base_url: string }>("/system/update") });
  const [found, setFound] = useState<{ latest: string; newer: boolean } | null>(null);
  const [restarting, setRestarting] = useState(false);
  const fail = (e: unknown) => toast("danger", e instanceof ApiError ? e.message : t("err.generic"));

  /** The services restart a few seconds after the switch; reload once the panel answers again. */
  function reloadWhenBack() {
    setRestarting(true);
    const started = Date.now();
    const timer = window.setInterval(async () => {
      try {
        const r = await fetch("/api/v1/health", { cache: "no-store" });
        if (r.ok && Date.now() - started > 6000) {
          window.clearInterval(timer);
          location.reload();
        }
      } catch {
        // still restarting
      }
    }, 2000);
  }

  const channel = useMutation({
    mutationFn: (c: string) => api.put("/system/update/settings", { channel: c, base_url: state.data?.base_url }),
    onSuccess: () => {
      setFound(null);
      void qc.invalidateQueries({ queryKey: ["update"] });
    },
    onError: fail,
  });
  const check = useMutation({ mutationFn: () => api.post<{ latest: string; newer: boolean }>("/system/update/check"), onSuccess: setFound, onError: fail });
  const apply = useMutation({ mutationFn: (version: string) => api.post("/system/update/apply", { version }), onSuccess: reloadWhenBack, onError: fail });
  const rollback = useMutation({ mutationFn: () => api.post("/system/update/rollback"), onSuccess: reloadWhenBack, onError: fail });

  return (
    <Card title={t("upd.title")}>
      {restarting ? (
        <p className="flex items-center gap-2 text-[13px]">
          <Spinner className="size-4" />
          {t("upd.restarting")}
        </p>
      ) : (
        <div className="space-y-4">
          <dl>
            <Stat label={t("settings.version")}>
              <Mono>{state.data?.current ?? "…"}</Mono>
            </Stat>
            <Stat label={t("upd.channel")}>
              <select
                aria-label={t("upd.channel")}
                value={state.data?.channel ?? "stable"}
                onChange={(e) => channel.mutate(e.target.value)}
                className="h-7 rounded-md border border-line bg-raised px-2 text-xs"
              >
                <option value="stable">{t("upd.stable")}</option>
                <option value="beta">{t("upd.beta")}</option>
              </select>
            </Stat>
          </dl>
          <div className="flex flex-wrap items-center gap-2">
            <Button loading={check.isPending} onClick={() => check.mutate()}>
              {t("upd.check")}
            </Button>
            {found && !found.newer && <span className="text-[13px] text-ok">{t("upd.up_to_date")}</span>}
            {found?.newer && (
              <ConfirmButton variant="primary" armedLabel={` — ${t("upd.confirm")}`} loading={apply.isPending} onConfirm={() => apply.mutate(found.latest)}>
                {t("upd.install", { v: found.latest })}
              </ConfirmButton>
            )}
            <ConfirmButton variant="ghost" armedLabel={` — ${t("host.sure")}`} onConfirm={() => rollback.mutate()}>
              {t("upd.rollback")}
            </ConfirmButton>
          </div>
          <p className="text-[12px] text-muted">{t("upd.note")}</p>
        </div>
      )}
    </Card>
  );
}
interface AiStatus {
  configured: boolean;
  model: string;
  models: string[];
}

/** The optional AI helper: an Anthropic API key and model, for explaining log excerpts on request. */
export function AiCard() {
  const { t } = useI18n();
  const qc = useQueryClient();
  const toast = useToast();
  const { data } = useQuery({ queryKey: ["ai"], queryFn: () => api.get<AiStatus>("/ai") });
  const [key, setKey] = useState("");
  const [model, setModel] = useState("");
  const chosen = model || data?.model || "";
  const fail = (e: unknown) => toast("danger", e instanceof ApiError ? e.message : t("err.generic"));
  const refresh = () => void qc.invalidateQueries({ queryKey: ["ai"] });
  const save = useMutation({
    mutationFn: () => api.put("/ai", { api_key: key.trim() || undefined, model: chosen }),
    onSuccess: () => {
      setKey("");
      toast("ok", t("ai.saved"));
      refresh();
    },
    onError: fail,
  });
  const clear = useMutation({ mutationFn: () => api.request("DELETE", "/ai"), onSuccess: refresh, onError: fail });

  return (
    <Card title={t("ai.title")} action={data?.configured && <Badge tone="ok">{t("dns.connected")}</Badge>}>
      <p className="mb-4 max-w-2xl text-[13px] text-muted">{t("ai.desc")}</p>
      <div className="grid gap-4 sm:grid-cols-2">
        <Field label={t("ai.key")} hint={data?.configured ? t("ai.key_kept") : undefined}>
          {(id) => <Input id={id} type="password" autoComplete="off" value={key} onChange={(e) => setKey(e.target.value)} className="font-mono" placeholder={data?.configured ? "••••••••" : "sk-ant-…"} />}
        </Field>
        <Field label={t("ai.model")}>
          {(id) => (
            <select id={id} value={chosen} onChange={(e) => setModel(e.target.value)} className="h-8 w-full rounded-md border border-line bg-raised px-2 text-[13px]">
              {(data?.models ?? []).map((m) => (
                <option key={m}>{m}</option>
              ))}
            </select>
          )}
        </Field>
      </div>
      <div className="mt-4 flex gap-2">
        <Button variant="primary" loading={save.isPending} disabled={!data?.configured && key.trim().length < 20} onClick={() => save.mutate()}>
          {t("common.save")}
        </Button>
        {data?.configured && (
          <ConfirmButton variant="ghost" armedLabel={` — ${t("host.sure")}`} onConfirm={() => clear.mutate()}>
            {t("ai.remove")}
          </ConfirmButton>
        )}
      </div>
    </Card>
  );
}