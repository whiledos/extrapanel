import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import clsx from "clsx";
import { useSearchParams } from "react-router";
import { api, ApiError, type AuditRow, type WebServerInfo } from "../lib/api";
import { formatTime } from "../lib/format";
import { LOCALES, useI18n, type Locale, type TKey } from "../lib/i18n";
import { can, useMe } from "../lib/session";
import type { ThemePref } from "../lib/theme";
import { useThemePref } from "../lib/theme";
import { AiCard, BrandingCard, PanelDomainCard, ServicesTab, SoftwareTab, TokensTab, UpdatesCard } from "./SettingsExtras";
import { Badge, Button, Card, ChoiceCard, Mono, PageHeader, Skeleton, Stat, useToast } from "../ui/kit";

type Tab = "profile" | "appearance" | "tokens" | "services" | "software" | "activity" | "about";

export function Settings() {
  const { t } = useI18n();
  const { data: me } = useMe();
  const [params, setParams] = useSearchParams();
  const tabs: Tab[] = ["profile", "appearance", "tokens", ...(can(me, "settings") ? (["services", "software"] as const) : []), ...(can(me, "audit") ? (["activity"] as const) : []), "about"];
  const asked = params.get("tab") as Tab | null;
  const tab: Tab = asked && tabs.includes(asked) ? asked : "profile";
  const setTab = (k: Tab) => setParams(k === "profile" ? {} : { tab: k }, { replace: true });

  return (
    <div>
      <PageHeader title={t("settings.title")} />
      <div className="mb-5 flex gap-1 border-b border-line" role="tablist">
        {tabs.map((id) => (
          <button
            key={id}
            role="tab"
            aria-selected={tab === id}
            onClick={() => setTab(id)}
            className={clsx("-mb-px border-b-2 px-3 py-2 text-[13px]", tab === id ? "border-fg font-medium text-fg" : "border-transparent text-muted hover:text-fg")}
          >
            {t(`settings.${id}` as TKey)}
          </button>
        ))}
      </div>
      {tab === "profile" && <Profile />}
      {tab === "appearance" && <Appearance />}
      {tab === "tokens" && <TokensTab />}
      {tab === "services" && <ServicesTab />}
      {tab === "software" && <SoftwareTab />}
      {tab === "activity" && <Activity />}
      {tab === "about" && <About />}
    </div>
  );
}

function Profile() {
  const { t } = useI18n();
  const { data: me } = useMe();
  if (!me) return <Skeleton className="h-40 max-w-xl" />;
  return (
    <Card className="max-w-xl">
      <dl className="divide-y divide-line">
        <Stat label={t("settings.username")}><Mono>{me.user.username}</Mono></Stat>
        <Stat label={t("settings.email")}>{me.user.email ?? "—"}</Stat>
        <Stat label={t("settings.role")}>{t(`role.${me.user.role}` as TKey)}</Stat>
        <Stat label={t("settings.mode")}>{t(`mode.${me.user_mode}`)}</Stat>
        <Stat label={t("settings.2fa")}>
          <Badge tone={me.user.totp_enabled ? "ok" : "neutral"}>{me.user.totp_enabled ? t("setup.on") : t("setup.off")}</Badge>
        </Stat>
      </dl>
    </Card>
  );
}

function Appearance() {
  const { t, locale, setLocale } = useI18n();
  const [theme, setTheme] = useThemePref();
  return (
    <div className="grid max-w-xl gap-6">
      <div className="space-y-2">
        <h2 className="text-xs font-medium text-muted">{t("settings.language")}</h2>
        <div className="grid grid-cols-2 gap-2" role="radiogroup">
          {LOCALES.map((l) => (
            <ChoiceCard key={l.id} selected={locale === l.id} title={l.label} onClick={() => {
              setLocale(l.id as Locale);
              void api.put("/auth/locale", { locale: l.id }).catch(() => undefined);
            }} />
          ))}
        </div>
      </div>
      <div className="space-y-2">
        <h2 className="text-xs font-medium text-muted">{t("settings.theme")}</h2>
        <div className="grid grid-cols-3 gap-2" role="radiogroup">
          {(["dark", "light", "system"] as ThemePref[]).map((p) => (
            <ChoiceCard key={p} selected={theme === p} title={t(`settings.theme.${p}` as TKey)} onClick={() => setTheme(p)} />
          ))}
        </div>
      </div>
    </div>
  );
}

function Activity() {
  const { t, locale } = useI18n();
  const { data, isLoading } = useQuery({ queryKey: ["audit"], queryFn: () => api.get<AuditRow[]>("/audit?limit=100") });
  if (isLoading) return <Skeleton className="h-40" />;
  if (!data || data.length === 0) return <p className="text-[13px] text-muted">{t("settings.audit_empty")}</p>;
  return (
    <Card className="overflow-x-auto p-0">
      <table className="w-full text-[13px]">
        <thead>
          <tr className="border-b border-line text-left text-xs text-muted">
            <th className="px-4 py-2 font-medium">{t("audit.time")}</th>
            <th className="px-3 py-2 font-medium">{t("audit.actor")}</th>
            <th className="px-3 py-2 font-medium">{t("audit.action")}</th>
            <th className="px-4 py-2 font-medium">{t("audit.ip")}</th>
          </tr>
        </thead>
        <tbody className="divide-y divide-line">
          {data.map((r) => (
            <tr key={r.id}>
              <td className="whitespace-nowrap px-4 py-2 text-xs text-muted">{formatTime(r.ts, locale)}</td>
              <td className="px-3 py-2">{r.actor_name}</td>
              <td className="px-3 py-2">
                <Mono className={clsx(!r.success && "text-danger")}>{r.action}</Mono>
              </td>
              <td className="px-4 py-2"><Mono className="text-muted">{r.ip ?? "—"}</Mono></td>
            </tr>
          ))}
        </tbody>
      </table>
    </Card>
  );
}

function About() {
  const { t } = useI18n();
  const { data: me } = useMe();
  const toast = useToast();
  const qc = useQueryClient();
  const servers = useQuery({ queryKey: ["webservers"], queryFn: () => api.get<WebServerInfo[]>("/webservers") });
  const makeDefault = useMutation({
    mutationFn: (kind: string) => api.put("/webservers/default", { kind }),
    onSuccess: () => {
      void qc.invalidateQueries({ queryKey: ["webservers"] });
      toast("ok", t("settings.default_saved"));
    },
    onError: (e) => toast("danger", e instanceof ApiError ? e.message : t("err.generic")),
  });
  const health = useQuery({ queryKey: ["health"], queryFn: () => api.get<{ version: string }>("/health") });
  return (
    <div className="grid max-w-3xl gap-4">
      <Card>
        <dl>
          <Stat label={t("settings.version")}><Mono>{health.data?.version ?? "…"}</Mono></Stat>
        </dl>
      </Card>
      {can(me, "settings", "manage") && <PanelDomainCard />}
      {can(me, "settings", "manage") && <UpdatesCard />}
      {can(me, "settings", "manage") && <AiCard />}
      {can(me, "settings", "manage") && <BrandingCard />}
      <Card title={t("settings.webservers")}>
        <p className="mb-3 text-xs text-muted">{t("settings.webservers_hint")}</p>
        {servers.isLoading ? (
          <Skeleton className="h-24" />
        ) : (
          <ul className="divide-y divide-line">
            {servers.data?.map((s) => (
              <li key={s.kind} className="flex flex-wrap items-center gap-x-3 gap-y-1.5 py-2.5">
                <Mono className="w-32 shrink-0">{s.kind}</Mono>
                <Badge tone={s.installed ? "ok" : "neutral"}>{s.installed ? t("settings.installed") : t("settings.not_installed")}</Badge>
                {s.default && <Badge tone="accent">{t("settings.default")}</Badge>}
                {s.installed && !s.default && can(me, "settings", "manage") && (
                  <Button size="sm" loading={makeDefault.isPending && makeDefault.variables === s.kind} onClick={() => makeDefault.mutate(s.kind)}>
                    {t("settings.make_default")}
                  </Button>
                )}
                <span className="flex flex-wrap gap-1">
                  {s.capabilities.map((c) => (
                    <span key={c} className="rounded bg-hover px-1.5 py-0.5 font-mono text-[12px] text-muted">{c}</span>
                  ))}
                </span>
              </li>
            ))}
          </ul>
        )}
      </Card>
    </div>
  );
}
