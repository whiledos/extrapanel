import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { ArrowLeft, ArrowRight, ExternalLink, Plus, X } from "lucide-react";
import clsx from "clsx";
import { useEffect, useState, type ReactNode } from "react";
import { Link, useNavigate, useParams, useSearchParams } from "react-router";
import { api, ApiError, type Accepted, type ConfigVersion, type Drift, type Redirect, type SiteView, type SslMode, type WebServerInfo, type WwwMode } from "../lib/api";
import { formatTime } from "../lib/format";
import { useI18n, type TKey } from "../lib/i18n";
import { can, useMe } from "../lib/session";
import { Badge, Button, Card, Field, Input, Mono, PageHeader, Skeleton, Stat, useToast } from "../ui/kit";
import { SecretBanner } from "../ui/host";
import { SiteStatusBadge, daysLeft } from "../ui/site";

type Tab = "overview" | "https" | "settings" | "config";
const TABS: Tab[] = ["overview", "https", "settings", "config"];
const WWW: WwwMode[] = ["off", "serve", "to_apex", "to_www"];
const PHP_VERSIONS = ["7.4", "8.0", "8.1", "8.2", "8.3", "8.4"];

/** Runs a site-changing request, then refreshes everything that depends on it. */
function useSiteAction(fn: () => Promise<Accepted | void>, onDone?: () => void) {
  const qc = useQueryClient();
  const toast = useToast();
  const { t } = useI18n();
  return useMutation({
    mutationFn: fn,
    onSuccess: () => {
      void qc.invalidateQueries({ queryKey: ["sites"] });
      void qc.invalidateQueries({ queryKey: ["site"] });
      void qc.invalidateQueries({ queryKey: ["jobs"] });
      onDone?.();
    },
    onError: (e) => toast("danger", e instanceof ApiError ? e.message : t("err.generic")),
  });
}

export function SitePage() {
  const { id = "" } = useParams();
  const { t } = useI18n();
  const { data: me } = useMe();
  // the open tab lives in the URL: reload, back and shared links keep it
  const [params, setParams] = useSearchParams();
  const asked = params.get("tab") as Tab | null;
  const tab: Tab = asked && TABS.includes(asked) ? asked : "overview";
  const setTab = (k: Tab) => setParams(k === "overview" ? {} : { tab: k }, { replace: true });
  const { data, error, isLoading } = useQuery({
    queryKey: ["site", id],
    queryFn: () => api.get<SiteView>(`/sites/${id}`),
    retry: (n, e) => !(e instanceof ApiError && e.status === 404) && n < 2,
    refetchInterval: (q) => (q.state.data && ["creating", "updating", "deleting"].includes(q.state.data.status) ? 3000 : false),
  });

  if (error instanceof ApiError && error.status === 404) {
    return (
      <div>
        <Back />
        <p className="text-[13px] text-muted">{t("site.not_found")}</p>
      </div>
    );
  }
  if (isLoading || !data) {
    return (
      <div>
        <Back />
        <Skeleton className="h-8 w-64" />
        <Skeleton className="mt-6 h-48" />
      </div>
    );
  }

  const s = data.site;
  const busy = ["creating", "updating", "deleting"].includes(data.status);
  const writable = can(me, "sites", "write") && !busy;

  return (
    <div>
      <Back />
      <PageHeader
        title={s.domains.primary}
        actions={
          <div className="flex items-center gap-2">
            <SiteStatusBadge status={data.status} />
            <a href={`${s.ssl.mode === "none" ? "http" : "https"}://${s.domains.primary}`} target="_blank" rel="noreferrer">
              <Button size="sm">
                <ExternalLink className="size-3.5" />
                {t("site.open")}
              </Button>
            </a>
          </div>
        }
      />
      {busy && (
        <p className="mb-4 flex items-center gap-2 rounded-md border border-line bg-surface px-3 py-2 text-[13px]">
          {t("site.busy")}
          <Link to="/tasks" className="text-accent-ink hover:underline">
            {t("site.view_task")}
          </Link>
        </p>
      )}
      {data.error && <p className="mb-4 text-[13px] text-danger">{data.error}</p>}

      <div className="mb-5 flex gap-1 border-b border-line" role="tablist">
        {TABS.map((k) => (
          <button
            key={k}
            role="tab"
            aria-selected={tab === k}
            onClick={() => setTab(k)}
            className={clsx("-mb-px border-b-2 px-3 py-2 text-[13px]", tab === k ? "border-fg font-medium text-fg" : "border-transparent text-muted hover:text-fg")}
          >
            {t(`site.tab.${k}` as TKey)}
          </button>
        ))}
      </div>

      {tab === "overview" && <Overview view={data} />}
      {tab === "https" && <Https view={data} writable={writable && can(me, "ssl", "write")} />}
      {tab === "settings" && <SettingsTab view={data} writable={writable} canDelete={can(me, "sites", "manage") && !busy} />}
      {tab === "config" && <ConfigTab id={id} />}
    </div>
  );
}

function Back() {
  const { t } = useI18n();
  return (
    <Link to="/sites" className="mb-3 inline-flex items-center gap-1.5 text-xs text-muted hover:text-fg">
      <ArrowLeft className="size-3.5" />
      {t("sites.title")}
    </Link>
  );
}

// ---- overview ---------------------------------------------------------------

function Overview({ view }: { view: SiteView }) {
  const { t, locale } = useI18n();
  const s = view.site;
  const [drift, setDrift] = useState<Drift | null>(null);
  const check = useMutation({ mutationFn: () => api.get<Drift>(`/sites/${s.id}/drift`), onSuccess: setDrift });

  return (
    <div className="grid gap-4 lg:grid-cols-2">
      <Card>
        <dl className="divide-y divide-line">
          <Stat label={t("sites.col.type")}>
            <Badge>{t(`sites.kind.${s.kind}` as TKey)}</Badge>
          </Stat>
          <Stat label={t("site.template")}>{view.template ?? "—"}</Stat>
          <Stat label={t("site.owner")}>
            <Mono>{s.owner}</Mono>
          </Stat>
          <Stat label={t("site.docroot")}>
            <Mono>{s.docroot}</Mono>
          </Stat>
          <Stat label={t("site.webserver")}>
            <MoveServer view={view} />
          </Stat>
          {view.app_port && (
            <Stat label={t("site.port")}>
              <Mono>{view.app_port}</Mono>
            </Stat>
          )}
          <Stat label={t("site.created")}>{formatTime(view.created_at, locale)}</Stat>
        </dl>
        {view.app_port && <p className="mt-3 text-xs text-muted">{t("site.app_note")}</p>}
      </Card>

      {(s.kind === "node" || s.kind === "python") && <ProcessCard view={view} />}
      {view.template === "wordpress" && <WordPressCard view={view} />}

      <Card title={t("site.tab.config")} action={<Button size="sm" onClick={() => check.mutate()} loading={check.isPending}>{t("site.drift_check")}</Button>}>
        {drift === null ? (
          <p className="text-[13px] text-muted">{t("site.drift_check")}…</p>
        ) : drift.clean ? (
          <p className="text-[13px] text-ok">{t("site.drift_clean")}</p>
        ) : (
          <div className="text-[13px]">
            <p className="mb-2 text-warn">{t("site.drift_found")}</p>
            <ul className="space-y-1">
              {[...drift.modified, ...drift.missing, ...drift.unexpected].map((f) => (
                <li key={f}>
                  <Mono>{f}</Mono>
                </li>
              ))}
            </ul>
          </div>
        )}
      </Card>
    </div>
  );
}

/** The web server of the site, and a way to serve it from another installed one. */
function MoveServer({ view }: { view: SiteView }) {
  const { t } = useI18n();
  const { data: me } = useMe();
  const toast = useToast();
  const servers = useQuery({ queryKey: ["webservers"], queryFn: () => api.get<WebServerInfo[]>("/webservers") });
  const others = (servers.data ?? []).filter((s) => s.installed && s.kind !== view.driver);
  const [target, setTarget] = useState("");
  const busy = ["creating", "updating", "deleting"].includes(view.status);
  const move = useSiteAction(
    () => api.post<Accepted>(`/sites/${view.site.id}/webserver`, { kind: target }),
    () => toast("ok", t("host.started")),
  );
  if (!can(me, "sites", "manage") || others.length === 0) return <Mono>{view.driver}</Mono>;
  return (
    <span className="flex flex-wrap items-center justify-end gap-2">
      <Mono>{view.driver}</Mono>
      <select
        aria-label={t("site.move_to")}
        value={target}
        onChange={(e) => setTarget(e.target.value)}
        className="h-7 rounded-md border border-line bg-raised px-2 text-xs text-fg focus:border-fg focus:outline-none focus:ring-2 focus:ring-accent"
      >
        <option value="">{t("site.move_to")}…</option>
        {others.map((s) => (
          <option key={s.kind} value={s.kind}>{s.kind}</option>
        ))}
      </select>
      <Button size="sm" disabled={!target || busy} loading={move.isPending} onClick={() => move.mutate()}>
        {t("site.move")}
      </Button>
    </span>
  );
}

/** The command that runs a Node.js or Python site, as a hardened systemd unit. */
function ProcessCard({ view }: { view: SiteView }) {
  const { t } = useI18n();
  const { data: me } = useMe();
  const s = view.site;
  const info = useQuery({ queryKey: ["process", s.id], queryFn: () => api.get<{ exec: string[]; workdir: string; suggested: string[] }>(`/sites/${s.id}/process`) });
  const [command, setCommand] = useState("");
  useEffect(() => {
    if (info.data) setCommand((info.data.exec.length ? info.data.exec : info.data.suggested).join(" "));
  }, [info.data]);
  const toast = useToast();
  const apply = useSiteAction(
    () => api.put<Accepted>(`/sites/${s.id}/process`, { command }),
    () => toast("ok", t("host.started")),
  );
  const manage = can(me, "sites", "manage");

  return (
    <Card title={t("proc.title")}>
      <Field label={t("proc.command")} hint={t("proc.hint")}>{(id) => <Input id={id} value={command} onChange={(e) => setCommand(e.target.value)} className="font-mono" disabled={!manage} />}</Field>
      {manage && (
        <div className="mt-4 flex justify-end">
          <Button variant="primary" loading={apply.isPending} disabled={!command.trim()} onClick={() => apply.mutate()}>
            {t("proc.apply")}
          </Button>
        </div>
      )}
    </Card>
  );
}

/** WordPress tools: install, update everything, reset an administrator password. */
function WordPressCard({ view }: { view: SiteView }) {
  const { t } = useI18n();
  const { data: me } = useMe();
  const s = view.site;
  const toast = useToast();
  const qc = useQueryClient();
  const manage = can(me, "sites", "manage");
  const info = useQuery({
    queryKey: ["wp", s.id],
    queryFn: () => api.get<{ installed: boolean; version: string | null; core_update: string | null; plugins: { name: string; status: string; version: string; update: string }[] }>(`/sites/${s.id}/wordpress`),
    retry: false,
  });
  const [title, setTitle] = useState(s.domains.primary);
  const [user, setUser] = useState("editor");
  const [email, setEmail] = useState(me?.user.email ?? "");
  const [secret, setSecret] = useState<string | null>(null);
  const fail = (e: unknown) => toast("danger", e instanceof ApiError ? e.message : t("err.generic"));
  const done = () => {
    void qc.invalidateQueries({ queryKey: ["jobs"] });
    void qc.invalidateQueries({ queryKey: ["wp", s.id] });
    void qc.invalidateQueries({ queryKey: ["databases"] });
  };
  const install = useMutation({
    mutationFn: () => api.post<{ admin_password: string }>(`/sites/${s.id}/wordpress/install`, { title, admin_user: user, admin_email: email }),
    onSuccess: (r) => {
      setSecret(r.admin_password);
      toast("ok", t("host.started"));
      done();
    },
    onError: fail,
  });
  const update = useMutation({ mutationFn: () => api.post(`/sites/${s.id}/wordpress/update`), onSuccess: () => { toast("ok", t("host.started")); done(); }, onError: fail });
  const reset = useMutation({ mutationFn: () => api.post<{ password: string }>(`/sites/${s.id}/wordpress/password`, { user }), onSuccess: (r) => setSecret(r.password), onError: fail });
  const plugins = info.data?.plugins ?? [];
  const outdated = plugins.filter((p) => p.update === "available").length;

  return (
    <Card title="WordPress">
      {secret && <SecretBanner label={t("wp.secret", { user })} secret={secret} onClose={() => setSecret(null)} />}
      {info.isLoading ? (
        <Skeleton className="h-16" />
      ) : info.error ? (
        <p className="text-[13px] text-muted">{info.error instanceof ApiError ? info.error.message : t("err.generic")}</p>
      ) : info.data?.installed ? (
        <div className="space-y-3">
          <dl className="divide-y divide-line">
            <Stat label={t("wp.version")}>
              <Mono>{info.data.version ?? "—"}</Mono> {info.data.core_update && <Badge tone="warn">{t("wp.update_to", { v: info.data.core_update })}</Badge>}
            </Stat>
            <Stat label={t("wp.plugins")}>
              {plugins.length} {outdated > 0 && <Badge tone="warn">{t("wp.outdated", { n: outdated })}</Badge>}
            </Stat>
          </dl>
          {manage && (
            <div className="flex flex-wrap items-end gap-2">
              <Button variant="primary" loading={update.isPending} onClick={() => update.mutate()}>
                {t("wp.update_all")}
              </Button>
              <Input value={user} onChange={(e) => setUser(e.target.value)} className="w-36 font-mono" aria-label={t("wp.admin_user")} />
              <Button variant="ghost" loading={reset.isPending} onClick={() => reset.mutate()}>
                {t("wp.reset")}
              </Button>
            </div>
          )}
        </div>
      ) : manage ? (
        <div className="space-y-3">
          <p className="text-[13px] text-muted">{t("wp.install_hint")}</p>
          <Field label={t("wp.site_title")}>{(id) => <Input id={id} value={title} onChange={(e) => setTitle(e.target.value)} />}</Field>
          <div className="grid gap-3 sm:grid-cols-2">
            <Field label={t("wp.admin_user")}>{(id) => <Input id={id} value={user} onChange={(e) => setUser(e.target.value)} className="font-mono" />}</Field>
            <Field label={t("https.le_email")}>{(id) => <Input id={id} type="email" value={email} onChange={(e) => setEmail(e.target.value)} />}</Field>
          </div>
          <Button variant="primary" loading={install.isPending} disabled={!title.trim() || !email.trim()} onClick={() => install.mutate()}>
            {t("wp.install")}
          </Button>
        </div>
      ) : (
        <p className="text-[13px] text-muted">{t("wp.not_installed")}</p>
      )}
    </Card>
  );
}
// ---- HTTPS ------------------------------------------------------------------

function Https({ view, writable }: { view: SiteView; writable: boolean }) {
  const { t, locale } = useI18n();
  const { data: me } = useMe();
  const s = view.site;
  const [mode, setMode] = useState<SslMode>(s.ssl.mode);
  const [cert, setCert] = useState("");
  const [key, setKey] = useState("");
  const [chain, setChain] = useState("");
  const [opts, setOpts] = useState({ redirect: s.ssl.redirect_http, hsts: s.ssl.hsts !== null, http3: s.ssl.http3, ocsp: s.ssl.ocsp_stapling });
  const [cf, setCf] = useState(s.cloudflare);
  const [email, setEmail] = useState(me?.user.email ?? "");
  const [staging, setStaging] = useState(false);
  const [dnsChallenge, setDnsChallenge] = useState(false);
  // the one-click Origin CA certificate and the DNS challenge both need a connected Cloudflare account
  const dns = useQuery({ queryKey: ["dns"], queryFn: () => api.get<{ cloudflare: boolean }>("/dns"), enabled: can(me, "dns"), retry: false });
  const cloudflareReady = dns.data?.cloudflare === true;
  useEffect(() => {
    setMode(s.ssl.mode);
    setOpts({ redirect: s.ssl.redirect_http, hsts: s.ssl.hsts !== null, http3: s.ssl.http3, ocsp: s.ssl.ocsp_stapling });
    setCf(s.cloudflare);
  }, [s.ssl, s.cloudflare]);
  const toast = useToast();

  const apply = useSiteAction(
    () => api.post<Accepted>(`/sites/${s.id}/ssl`, { mode, certificate: cert || undefined, private_key: key || undefined, chain: chain || undefined, email: mode === "lets_encrypt" ? email : undefined, staging: mode === "lets_encrypt" ? staging : undefined, dns: mode === "lets_encrypt" && dnsChallenge ? true : undefined }),
    () => {
      setCert("");
      setKey("");
      setChain("");
      toast("ok", t("https.apply"));
    },
  );
  const origin = useSiteAction(
    () => api.post<Accepted>(`/sites/${s.id}/ssl`, { mode: "cloudflare_origin" }),
    () => toast("ok", t("https.apply")),
  );
  const saveOpts = useSiteAction(() =>
    api.request<Accepted>("PATCH", `/sites/${s.id}`, {
      ssl: { ...s.ssl, redirect_http: opts.redirect, hsts: opts.hsts ? { max_age: 31536000, include_subdomains: false, preload: false } : null, http3: opts.http3, ocsp_stapling: opts.ocsp },
      cloudflare: s.ssl.mode === "cloudflare" ? cf : { ...s.cloudflare, authenticated_origin_pulls: false },
    }),
  );

  const needsPem = mode === "custom" || mode === "cloudflare";
  const modes: SslMode[] = ["none", "lets_encrypt", "self_signed", "custom", "cloudflare"];
  const left = view.cert ? daysLeft(view.cert.info.not_after) : null;

  return (
    <div className="grid gap-4 lg:grid-cols-2">
      <div className="space-y-4">
        {view.cert && (
          <Card title={t("https.cert_current")}>
            <dl className="divide-y divide-line">
              <Stat label={t("https.names")}>
                <Mono className="break-all">{view.cert.info.san.join(", ")}</Mono>
              </Stat>
              <Stat label={t("https.issuer")}>{view.cert.info.self_signed ? t("https.mode.self_signed") : view.cert.info.issuer}</Stat>
              <Stat label={t("https.expires")}>
                {formatTime(view.cert.info.not_after, locale)} {left !== null && <Badge tone={left < 14 ? "warn" : "ok"}>{t("sites.https.days", { n: left })}</Badge>}
              </Stat>
            </dl>
          </Card>
        )}
        <Card title={t("site.tab.https")}>
          <div className="space-y-2" role="radiogroup">
            {modes.map((m) => (
              <label key={m} className={clsx("flex cursor-pointer items-center gap-2.5 rounded-md border px-3 py-2 text-[13px]", mode === m ? "border-fg bg-accent/30" : "border-line hover:bg-hover")}>
                <input type="radio" name="mode" checked={mode === m} onChange={() => setMode(m)} className="accent-[var(--accent)]" disabled={!writable} />
                {t(`https.mode.${m}` as TKey)}
              </label>
            ))}

          </div>
          {mode === "self_signed" && <p className="mt-3 text-xs text-muted">{t("https.self_signed_note")}</p>}
          {mode === "lets_encrypt" && (
            <div className="mt-4 space-y-3">
              <p className="text-xs text-muted">{t("https.le_note")}</p>
              <Field label={t("https.le_email")}>{(id) => <Input id={id} type="email" value={email} onChange={(e) => setEmail(e.target.value)} disabled={!writable} />}</Field>
              <Check label={t("https.le_staging")} checked={staging} onChange={setStaging} disabled={!writable} />
              {cloudflareReady && <Check label={t("https.le_dns")} checked={dnsChallenge} onChange={setDnsChallenge} disabled={!writable} />}
            </div>
          )}
          {mode === "cloudflare" && (
            <div className="mt-3 space-y-3">
              <p className="text-xs text-muted">{t("https.cf_hint")}</p>
              {cloudflareReady && (
                <Button size="sm" disabled={!writable} loading={origin.isPending} onClick={() => origin.mutate()}>
                  {t("https.cf_origin")}
                </Button>
              )}
            </div>
          )}
          {needsPem && (
            <div className="mt-4 space-y-3">
              <Field label={t("https.cert")}>{(id) => <Pem id={id} value={cert} onChange={setCert} placeholder="-----BEGIN CERTIFICATE-----" />}</Field>
              <Field label={t("https.key")}>{(id) => <Pem id={id} value={key} onChange={setKey} placeholder="-----BEGIN PRIVATE KEY-----" />}</Field>
              <Field label={t("https.chain")} optional={t("common.optional")}>{(id) => <Pem id={id} value={chain} onChange={setChain} placeholder="-----BEGIN CERTIFICATE-----" />}</Field>
            </div>
          )}
          <div className="mt-4 flex justify-end">
            <Button variant="primary" disabled={!writable || (mode === s.ssl.mode && !needsPem && mode !== "lets_encrypt") || (needsPem && (!cert.trim() || !key.trim())) || (mode === "lets_encrypt" && !email.trim())} loading={apply.isPending} onClick={() => apply.mutate()}>
              {t("https.apply")}
            </Button>
          </div>
        </Card>
      </div>

      {s.ssl.mode !== "none" && (
        <Card title={t("https.options")}>
          <div className="space-y-2.5 text-[13px]">
            <Check label={t("https.redirect")} checked={opts.redirect} onChange={(v) => setOpts({ ...opts, redirect: v })} disabled={!writable} />
            <Check label={t("https.hsts")} checked={opts.hsts} onChange={(v) => setOpts({ ...opts, hsts: v })} disabled={!writable} />
            <Check label={t("https.http3")} checked={opts.http3} onChange={(v) => setOpts({ ...opts, http3: v })} disabled={!writable} />
            <Check label={t("https.ocsp")} checked={opts.ocsp} onChange={(v) => setOpts({ ...opts, ocsp: v })} disabled={!writable} />
            {s.ssl.mode === "cloudflare" && (
              <div className="space-y-2.5 border-t border-line pt-3">
                <Check label={t("https.cf_only")} checked={cf.only_cloudflare_ips} onChange={(v) => setCf({ ...cf, only_cloudflare_ips: v })} disabled={!writable} />
                <Check label={t("https.cf_realip")} checked={cf.restore_real_ip} onChange={(v) => setCf({ ...cf, restore_real_ip: v })} disabled={!writable} />
                <Check label={t("https.cf_aop")} checked={cf.authenticated_origin_pulls} onChange={(v) => setCf({ ...cf, authenticated_origin_pulls: v })} disabled={!writable} />
              </div>
            )}
          </div>
          <div className="mt-4 flex justify-end">
            <Button variant="primary" disabled={!writable} loading={saveOpts.isPending} onClick={() => saveOpts.mutate()}>
              {t("common.save")}
            </Button>
          </div>
        </Card>
      )}
    </div>
  );
}

function Pem({ id, value, onChange, placeholder }: { id: string; value: string; onChange: (v: string) => void; placeholder: string }) {
  return (
    <textarea
      id={id}
      value={value}
      onChange={(e) => onChange(e.target.value)}
      placeholder={placeholder}
      rows={5}
      spellCheck={false}
      className="w-full rounded-md border border-line bg-raised p-2 font-mono text-[11px] focus:border-fg focus:outline-none focus:ring-2 focus:ring-accent"
    />
  );
}

function Check({ label, checked, onChange, disabled }: { label: string; checked: boolean; onChange: (v: boolean) => void; disabled?: boolean }) {
  return (
    <label className="flex cursor-pointer items-center gap-2.5">
      <input type="checkbox" checked={checked} onChange={(e) => onChange(e.target.checked)} disabled={disabled} className="size-4 accent-[var(--accent)]" />
      {label}
    </label>
  );
}

// ---- settings ---------------------------------------------------------------

function SettingsTab({ view, writable, canDelete }: { view: SiteView; writable: boolean; canDelete: boolean }) {
  const { t } = useI18n();
  const s = view.site;
  const toast = useToast();
  const [aliases, setAliases] = useState(s.domains.aliases.join(" "));
  const [www, setWww] = useState<WwwMode>(s.domains.www);
  const [maintenance, setMaintenance] = useState(s.maintenance);
  const [maxBody, setMaxBody] = useState(String(s.max_body_mb));
  const [php, setPhp] = useState(s.backend.version ?? "");
  const [limits, setLimits] = useState({ memory: String(s.php.memory_limit_mb), time: String(s.php.max_execution_time), children: String(s.php.max_children), errors: s.php.display_errors });
  const [redirects, setRedirects] = useState<Redirect[]>(s.redirects);
  const [waf, setWaf] = useState(s.protection?.waf ?? "off");
  const [rate, setRate] = useState(s.protection?.rate_limit_per_minute ? String(s.protection.rate_limit_per_minute) : "");
  // the firewall and the rate limit exist only on some web servers
  const servers = useQuery({ queryKey: ["webservers"], queryFn: () => api.get<WebServerInfo[]>("/webservers") });
  const caps = servers.data?.find((w) => w.kind === view.driver)?.capabilities ?? [];
  const hasWaf = caps.includes("waf");
  const hasRate = caps.includes("rate_limit");
  // raw directives exist only where nginx is in front, and only administrators may change them
  const hasAdvanced = view.driver === "nginx" || view.driver === "nginx_apache";
  const { data: me } = useMe();
  const [adv, setAdv] = useState({ server: s.advanced?.server ?? "", location: s.advanced?.location ?? "" });

  const save = useSiteAction(
    () =>
      api.request<Accepted>("PATCH", `/sites/${s.id}`, {
        aliases: aliases.split(/[\s,]+/).filter(Boolean),
        www,
        maintenance,
        max_body_mb: Number(maxBody) || 64,
        php_version: s.backend.type === "php" ? php : undefined,
        php: s.backend.type === "php" ? { memory_limit_mb: Number(limits.memory) || 256, max_execution_time: Number(limits.time) || 60, max_children: Number(limits.children) || 10, display_errors: limits.errors } : undefined,
        redirects: redirects.filter((r) => r.from && r.to),
        advanced: hasAdvanced && can(me, "sites", "manage") ? adv : undefined,
        protection: hasWaf || hasRate ? { waf: hasWaf ? waf : "off", rate_limit_per_minute: hasRate && rate ? Number(rate) : null } : undefined,
      }),
    () => toast("ok", t("common.save")),
  );

  return (
    <div className="space-y-4">
      <Card>
        <div className="grid gap-4 sm:grid-cols-2">
          <Field label={t("set.aliases")}>{(id) => <Input id={id} value={aliases} onChange={(e) => setAliases(e.target.value)} className="font-mono" disabled={!writable} spellCheck={false} />}</Field>
          <Field label={t("new.www")}>
            {(id) => (
              <select id={id} value={www} onChange={(e) => setWww(e.target.value as WwwMode)} disabled={!writable} className="h-8 w-full rounded-md border border-line bg-surface px-2 text-[13px]">
                {WWW.map((w) => (
                  <option key={w} value={w}>
                    {t(`www.${w}` as TKey)}
                  </option>
                ))}
              </select>
            )}
          </Field>
          <Field label={t("set.max_body")}>{(id) => <Input id={id} value={maxBody} onChange={(e) => setMaxBody(e.target.value.replace(/\D/g, ""))} inputMode="numeric" disabled={!writable} />}</Field>
          {s.backend.type === "php" && (
            <Field label={t("set.php")}>
              {(id) => (
                <select id={id} value={php} onChange={(e) => setPhp(e.target.value)} disabled={!writable} className="h-8 w-full rounded-md border border-line bg-surface px-2 text-[13px]">
                  {PHP_VERSIONS.map((v) => (
                    <option key={v}>{v}</option>
                  ))}
                </select>
              )}
            </Field>
          )}
        </div>
        <div className="mt-4">
          <Check label={t("set.maintenance")} checked={maintenance} onChange={setMaintenance} disabled={!writable} />
          <p className="mt-1 pl-6.5 text-xs text-muted">{t("set.maintenance_hint")}</p>
        </div>
      </Card>

      {s.backend.type === "php" && (
        <Card title={t("php.title")}>
          <div className="grid gap-4 sm:grid-cols-3">
            <Field label={t("php.memory")}>{(id) => <Input id={id} value={limits.memory} onChange={(e) => setLimits({ ...limits, memory: e.target.value.replace(/\D/g, "") })} inputMode="numeric" disabled={!writable} />}</Field>
            <Field label={t("php.time")}>{(id) => <Input id={id} value={limits.time} onChange={(e) => setLimits({ ...limits, time: e.target.value.replace(/\D/g, "") })} inputMode="numeric" disabled={!writable} />}</Field>
            <Field label={t("php.children")}>{(id) => <Input id={id} value={limits.children} onChange={(e) => setLimits({ ...limits, children: e.target.value.replace(/\D/g, "") })} inputMode="numeric" disabled={!writable} />}</Field>
          </div>
          <div className="mt-4">
            <Check label={t("php.errors")} checked={limits.errors} onChange={(v) => setLimits({ ...limits, errors: v })} disabled={!writable} />
            <p className="mt-1 pl-6.5 text-xs text-muted">{t("php.hint")}</p>
          </div>
        </Card>
      )}

      {(hasWaf || hasRate) && (
        <Card title={t("prot.title")}>
          <div className="grid gap-4 sm:grid-cols-2">
            {hasWaf && (
              <Field label={t("prot.waf")} hint={t("prot.waf_hint")}>
                {(id) => (
                  <select id={id} value={waf} onChange={(e) => setWaf(e.target.value as typeof waf)} disabled={!writable} className="h-8 w-full rounded-md border border-line bg-surface px-2 text-[13px]">
                    <option value="off">{t("prot.off")}</option>
                    <option value="detect">{t("prot.detect")}</option>
                    <option value="block">{t("prot.block")}</option>
                  </select>
                )}
              </Field>
            )}
            {hasRate && (
              <Field label={t("prot.rate")} hint={t("prot.rate_hint")} optional={t("common.optional")}>
                {(id) => <Input id={id} value={rate} onChange={(e) => setRate(e.target.value.replace(/\D/g, ""))} inputMode="numeric" placeholder="120" disabled={!writable} />}
              </Field>
            )}
          </div>
          {hasWaf && waf !== "off" && <p className="mt-3 text-xs text-muted">{t("prot.install_hint")}</p>}
        </Card>
      )}

      {hasAdvanced && (
        <Card title={t("adv.title")}>
          <p className="mb-3 max-w-3xl text-[13px] text-muted">{t("adv.desc")}</p>
          <div className="grid gap-4 xl:grid-cols-2">
            <Field label={t("adv.server")} hint={t("adv.server_hint")} optional={t("common.optional")}>
              {(id) => <textarea id={id} value={adv.server} onChange={(e) => setAdv({ ...adv, server: e.target.value })} rows={6} spellCheck={false} disabled={!writable || !can(me, "sites", "manage")} className="w-full rounded-md border border-line bg-surface p-2 font-mono text-[12px]" />}
            </Field>
            <Field label={t("adv.location")} hint={t("adv.location_hint")} optional={t("common.optional")}>
              {(id) => <textarea id={id} value={adv.location} onChange={(e) => setAdv({ ...adv, location: e.target.value })} rows={6} spellCheck={false} disabled={!writable || !can(me, "sites", "manage")} className="w-full rounded-md border border-line bg-surface p-2 font-mono text-[12px]" />}
            </Field>
          </div>
        </Card>
      )}

      <Card title={t("set.redirects")}>
        <div className="space-y-2">
          {redirects.map((r, i) => (
            <div key={i} className="flex flex-wrap items-center gap-2">
              <Input value={r.from} onChange={(e) => setRedirects(redirects.map((x, j) => (j === i ? { ...x, from: e.target.value } : x)))} placeholder={t("set.from")} className="w-48 font-mono" disabled={!writable} spellCheck={false} />
              <ArrowRight className="size-3.5 text-muted" aria-hidden />
              <Input value={r.to} onChange={(e) => setRedirects(redirects.map((x, j) => (j === i ? { ...x, to: e.target.value } : x)))} placeholder="https://… / /path" className="min-w-48 flex-1 font-mono" disabled={!writable} spellCheck={false} />
              <select value={r.code} onChange={(e) => setRedirects(redirects.map((x, j) => (j === i ? { ...x, code: Number(e.target.value) } : x)))} disabled={!writable} className="h-8 rounded-md border border-line bg-surface px-1.5 text-[13px]">
                {[301, 302, 307, 308].map((c) => (
                  <option key={c}>{c}</option>
                ))}
              </select>
              <label className="flex items-center gap-1.5 text-xs text-muted">
                <input type="checkbox" checked={r.match === "prefix"} onChange={(e) => setRedirects(redirects.map((x, j) => (j === i ? { ...x, match: e.target.checked ? "prefix" : "exact" } : x)))} disabled={!writable} />
                {t("set.prefix")}
              </label>
              <button type="button" onClick={() => setRedirects(redirects.filter((_, j) => j !== i))} disabled={!writable} className="rounded p-1 text-muted hover:bg-hover hover:text-fg" aria-label={t("common.delete")}>
                <X className="size-3.5" />
              </button>
            </div>
          ))}
          <Button size="sm" onClick={() => setRedirects([...redirects, { from: "", to: "", match: "exact", code: 301 }])} disabled={!writable}>
            <Plus className="size-3.5" />
            {t("set.add_redirect")}
          </Button>
        </div>
      </Card>

      <div className="flex justify-end">
        <Button variant="primary" disabled={!writable} loading={save.isPending} onClick={() => save.mutate()}>
          {t("common.save")}
        </Button>
      </div>

      {canDelete && <DeleteCard view={view} />}
    </div>
  );
}

function DeleteCard({ view }: { view: SiteView }) {
  const { t } = useI18n();
  const navigate = useNavigate();
  const [files, setFiles] = useState(false);
  const [typed, setTyped] = useState("");
  const del = useSiteAction(
    () => api.request<Accepted>("DELETE", `/sites/${view.site.id}${files ? "?delete_files=true" : ""}`),
    () => navigate("/sites"),
  );
  return (
    <Card title={t("del.title")} className="border-danger/30">
      <p className="text-[13px] text-muted">{t("del.body")}</p>
      <div className="mt-3 space-y-3">
        <Check label={t("del.files")} checked={files} onChange={setFiles} />
        <Field label={t("del.confirm")}>{(id) => <Input id={id} value={typed} onChange={(e) => setTyped(e.target.value)} placeholder={view.site.domains.primary} className="max-w-sm font-mono" spellCheck={false} />}</Field>
        <Button variant="danger" disabled={typed !== view.site.domains.primary} loading={del.isPending} onClick={() => del.mutate()}>
          {t("common.delete")}
        </Button>
      </div>
    </Card>
  );
}

// ---- configuration versions -------------------------------------------------

function ConfigTab({ id }: { id: string }) {
  const { t, locale } = useI18n();
  const { data, isLoading } = useQuery({ queryKey: ["site", id, "config"], queryFn: () => api.get<ConfigVersion[]>(`/sites/${id}/config`) });
  if (isLoading) return <Skeleton className="h-40" />;
  if (!data || data.length === 0) return <p className="text-[13px] text-muted">{t("cfg.empty")}</p>;
  return (
    <div className="space-y-3">
      <h2 className="text-xs font-medium text-muted">{t("cfg.versions")}</h2>
      {data.map((v, i) => (
        <Section key={v.version} open={i === 0} title={`v${v.version}`} meta={`${formatTime(v.created_at, locale)}${v.note ? ` · ${v.note}` : ""}`}>
          {v.files.map((f) => (
            <div key={f.path} className="mb-3 last:mb-0">
              <Mono className="text-muted">{f.path}</Mono>
              <pre className="mt-1 max-h-96 overflow-auto rounded-md border border-line bg-bg p-3 font-mono text-[11.5px] leading-5">{f.content}</pre>
            </div>
          ))}
        </Section>
      ))}
    </div>
  );
}

function Section({ title, meta, open, children }: { title: string; meta: string; open?: boolean; children: ReactNode }) {
  return (
    <details open={open} className="rounded-lg border border-line bg-surface">
      <summary className="flex cursor-pointer items-center gap-3 px-4 py-2.5 text-[13px]">
        <span className="font-medium">{title}</span>
        <span className="text-xs text-muted">{meta}</span>
      </summary>
      <div className="border-t border-line p-4">{children}</div>
    </details>
  );
}
