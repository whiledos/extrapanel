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

type Tab = "profile" | "appearance" | "tokens" | "software" | "services" | "webservers" | "address" | "updates" | "branding" | "ai" | "activity";

const GROUPS: { id: string; label: TKey; tabs: Tab[] }[] = [
  { id: "account", label: "settings.group.account", tabs: ["profile", "appearance", "tokens"] },
  { id: "server", label: "settings.group.server", tabs: ["software", "services", "webservers", "address", "updates"] },
  { id: "panel", label: "settings.group.panel", tabs: ["branding", "ai", "activity"] },
];

/** Links from the time when everything below "About" was one long page. */
const RENAMED: Record<string, Tab> = { about: "updates" };

export function Settings() {
  const { t } = useI18n();
  const { data: me } = useMe();
  const [params, setParams] = useSearchParams();
  const server = can(me, "settings");
  const manage = can(me, "settings", "manage");
  const allowed = (id: Tab) =>
    id === "profile" || id === "appearance" || id === "tokens"
      ? true
      : id === "activity"
        ? can(me, "audit")
        : id === "software" || id === "services" || id === "webservers"
          ? server
          : manage;
  const groups = GROUPS.map((g) => ({ ...g, tabs: g.tabs.filter(allowed) })).filter((g) => g.tabs.length > 0);
  const asked = params.get("tab") ?? "";
  const wanted = (RENAMED[asked] ?? asked) as Tab;
  const tab: Tab = groups.some((g) => g.tabs.includes(wanted)) ? wanted : "profile";
  const setTab = (k: Tab) => setParams(k === "profile" ? {} : { tab: k }, { replace: true });

  return (
    <div>
      <PageHeader title={t("settings.title")} />
      <div className="grid gap-x-12 gap-y-6 lg:grid-cols-[13rem_minmax(0,1fr)]">
        <nav aria-label={t("settings.title")} className="flex gap-1 overflow-x-auto lg:sticky lg:top-32 lg:flex-col lg:self-start lg:overflow-visible">
          {groups.map((g) => (
            <div key={g.id} className="flex gap-1 lg:flex-col">
              <p className="hidden px-3 pb-1 pt-5 text-[13px] font-semibold text-muted first:pt-0 lg:block">{t(g.label)}</p>
              {g.tabs.map((id) => (
                <button
                  key={id}
                  type="button"
                  aria-current={tab === id ? "page" : undefined}
                  onClick={() => setTab(id)}
                  className={clsx(
                    "shrink-0 rounded-lg px-3 py-2 text-left text-[15px] font-medium",
                    tab === id ? "bg-accent text-accent-fg" : "text-muted hover:bg-hover hover:text-fg",
                  )}
                >
                  {t(`settings.${id}` as TKey)}
                </button>
              ))}
            </div>
          ))}
        </nav>
        <div className="min-w-0 max-w-4xl">
          {tab === "profile" && <Profile />}
          {tab === "appearance" && <Appearance />}
          {tab === "tokens" && <TokensTab />}
          {tab === "software" && <SoftwareTab />}
          {tab === "services" && <ServicesTab />}
          {tab === "webservers" && <WebServers />}
          {tab === "address" && <PanelDomainCard />}
          {tab === "updates" && <Updates />}
          {tab === "branding" && <BrandingCard />}
          {tab === "ai" && <AiCard />}
          {tab === "activity" && <Activity />}
        </div>
      </div>
    </div>
  );
}
function Profile() {
  const { t } = useI18n();
  const { data: me } = useMe();
  if (!me) return <Skeleton className="h-40" />;
  return (
    <Card title={t("settings.profile")}>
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
    <div className="space-y-10">
      <Card title={t("settings.language")}>
        <div className="grid gap-2 sm:grid-cols-3" role="radiogroup" aria-label={t("settings.language")}>
          {LOCALES.map((l) => (
            <ChoiceCard
              key={l.id}
              selected={locale === l.id}
              title={l.label}
              onClick={() => {
                setLocale(l.id as Locale);
                void api.put("/auth/locale", { locale: l.id }).catch(() => undefined);
              }}
            />
          ))}
        </div>
      </Card>
      <Card title={t("settings.theme")}>
        <div className="grid gap-2 sm:grid-cols-3" role="radiogroup" aria-label={t("settings.theme")}>
          {(["dark", "light", "system"] as ThemePref[]).map((p) => (
            <ChoiceCard key={p} selected={theme === p} title={t(`settings.theme.${p}` as TKey)} onClick={() => setTheme(p)} />
          ))}
        </div>
      </Card>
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

function Updates() {
  const { t } = useI18n();
  const health = useQuery({ queryKey: ["health"], queryFn: () => api.get<{ version: string }>("/health") });
  return (
    <div className="space-y-10">
      <Card title={t("settings.version")}>
        <Mono className="text-[22px] font-semibold">{health.data?.version ?? "…"}</Mono>
      </Card>
      <UpdatesCard />
    </div>
  );
}

function WebServers() {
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
  return (
    <Card title={t("settings.webservers")}>
      {servers.isLoading ? (
        <Skeleton className="h-24" />
      ) : (
        <ul className="divide-y divide-line">
          {servers.data?.map((s) => (
            <li key={s.kind} className="flex flex-wrap items-center gap-x-3 gap-y-1.5 py-3">
              <Mono className="w-32 shrink-0 text-[14px] font-semibold">{s.kind}</Mono>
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
  );
}