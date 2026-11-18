import {
  Activity, Archive, Clock, Container, Database, Folder, Globe, LayoutDashboard, ListChecks, LogOut, Mail, Monitor, Moon, Network, Rocket, ScrollText,
  Search, Settings, Shield, ShieldCheck, Sun, Users, type LucideIcon,
} from "lucide-react";
import clsx from "clsx";
import { useBranding } from "../lib/brand";
import { useCallback, useState } from "react";
import { NavLink, Outlet } from "react-router";
import { LOCALES, useI18n, type TKey } from "../lib/i18n";
import { LiveProvider, useLive } from "../lib/live";
import { can, useMe, useSignOut } from "../lib/session";
import { useThemePref, type ThemePref } from "../lib/theme";
import { Kbd, Mark } from "../ui/kit";
import { CommandPalette, useHotkeys } from "./CommandPalette";
import { JobsTray } from "./JobsTray";
import { Ledger } from "./Ledger";

interface NavItem {
  key: string;
  path: string;
  icon: LucideIcon;
  label: TKey;
  /** false: the section exists in the navigation but its page is not built yet */
  built: boolean;
}

export const NAV: NavItem[] = [
  { key: "dashboard", path: "/", icon: LayoutDashboard, label: "nav.dashboard", built: true },
  { key: "sites", path: "/sites", icon: Globe, label: "nav.sites", built: true },
  { key: "databases", path: "/databases", icon: Database, label: "nav.databases", built: true },
  { key: "ssl", path: "/ssl", icon: ShieldCheck, label: "nav.ssl", built: true },
  { key: "files", path: "/files", icon: Folder, label: "nav.files", built: true },
  { key: "deployments", path: "/deployments", icon: Rocket, label: "nav.deployments", built: true },
  { key: "backups", path: "/backups", icon: Archive, label: "nav.backups", built: true },
  { key: "cron", path: "/cron", icon: Clock, label: "nav.cron", built: true },
  { key: "docker", path: "/docker", icon: Container, label: "nav.docker", built: true },
  { key: "mail", path: "/mail", icon: Mail, label: "nav.mail", built: false },
  { key: "dns", path: "/dns", icon: Network, label: "nav.dns", built: true },
  { key: "monitoring", path: "/monitoring", icon: Activity, label: "nav.monitoring", built: true },
  { key: "logs", path: "/logs", icon: ScrollText, label: "nav.logs", built: true },
  { key: "security", path: "/security", icon: Shield, label: "nav.security", built: true },
  { key: "users", path: "/users", icon: Users, label: "nav.users", built: true },
  { key: "jobs", path: "/tasks", icon: ListChecks, label: "nav.jobs", built: true },
  { key: "settings", path: "/settings", icon: Settings, label: "nav.settings", built: true },
];

export function Shell() {
  const [palette, setPalette] = useState(false);
  const openPalette = useCallback(() => setPalette(true), []);
  useHotkeys(openPalette);
  return (
    <LiveProvider>
      <CommandPalette open={palette} onClose={() => setPalette(false)} />
      <a href="#main" className="sr-only focus:not-sr-only focus:fixed focus:left-3 focus:top-3 focus:z-50 focus:rounded-md focus:bg-fg focus:px-3 focus:py-1.5 focus:text-[13px] focus:text-bg">
        Skip to content
      </a>
      <Header onOpenPalette={openPalette} />
      <div className="mx-auto flex w-full max-w-[1600px]">
        <main id="main" tabIndex={-1} className="min-w-0 flex-1 px-4 py-8 outline-none sm:px-8 sm:py-10">
          <Outlet />
        </main>
        <Ledger />
      </div>
      <JobsTray />
    </LiveProvider>
  );
}

/** Built sections are tabs; the roadmap sections live under "More". */
function useTabs() {
  const { data: me } = useMe();
  // everyone has a dashboard and their own settings (profile, language, theme)
  const allowed = NAV.filter((n) => n.key === "dashboard" || n.key === "settings" || can(me, n.key));
  return { tabs: allowed.filter((n) => n.built), more: allowed.filter((n) => !n.built) };
}

function Meter({ label, value }: { label: string; value: number | null }) {
  const pct = value === null ? 0 : Math.max(0, Math.min(100, value));
  const hot = pct >= 90 ? "bg-danger" : pct >= 75 ? "bg-warn" : "bg-fg";
  return (
    <div className="flex w-14 flex-col gap-1" title={`${label} ${value === null ? "—" : `${pct.toFixed(0)}%`}`}>
      <div className="flex items-baseline justify-between">
        <span className="xp-label !text-[10px]">{label}</span>
        <span className="font-mono text-[11px] font-medium tabular-nums">{value === null ? "—" : pct.toFixed(0)}</span>
      </div>
      <div className="h-1 rounded-full bg-line">
        <div className={clsx("h-full rounded-full transition-[width] duration-500", hot)} style={{ width: `${pct}%` }} />
      </div>
    </div>
  );
}

function Header({ onOpenPalette }: { onOpenPalette: () => void }) {
  const { t, locale, setLocale } = useI18n();
  const { data: me } = useMe();
  const { connected, metrics } = useLive();
  const signOut = useSignOut();
  const brand = useBranding();
  const { tabs, more } = useTabs();
  const [pref, setPref] = useThemePref();
  const next: Record<ThemePref, ThemePref> = { system: "light", light: "dark", dark: "system" };
  const ThemeIcon = pref === "dark" ? Moon : pref === "light" ? Sun : Monitor;
  const mem = metrics && metrics.mem_total > 0 ? (metrics.mem_used / metrics.mem_total) * 100 : null;
  const disk = metrics?.disks[0] && metrics.disks[0].total > 0 ? (metrics.disks[0].used / metrics.disks[0].total) * 100 : null;
  const tool = "grid size-8 place-items-center rounded-md text-muted hover:bg-hover hover:text-fg";

  return (
    <header className="sticky top-0 z-30 border-b-2 border-line-strong bg-bg">
      <div className="mx-auto flex w-full max-w-[1600px] flex-wrap items-center gap-x-5 gap-y-1 px-4 py-2 sm:px-8 lg:h-16 lg:flex-nowrap lg:py-0">
        <NavLink to="/" className="flex items-center gap-2.5" aria-label={brand.name}>
          <Mark className="size-7" />
          <span className="text-[17px] font-semibold tracking-[-0.03em]">{brand.name}</span>
        </NavLink>

        <nav className="order-last -mx-1 flex w-full items-center gap-0.5 overflow-x-auto lg:order-none lg:mx-0 lg:w-auto lg:flex-1" aria-label="Main">
          {tabs.map(({ key, path, label }) => (
            <NavLink
              key={key}
              to={path}
              end={path === "/"}
              className={({ isActive }) =>
                clsx("shrink-0 rounded-md px-3 py-1.5 text-[14px] font-medium", isActive ? "bg-fg text-bg" : "text-muted hover:bg-hover hover:text-fg")
              }
            >
              {t(label)}
            </NavLink>
          ))}
          {more.length > 0 && (
            <details className="group relative shrink-0">
              <summary className="cursor-pointer list-none rounded-md px-3 py-1.5 text-[14px] font-medium text-muted hover:bg-hover hover:text-fg group-open:bg-hover [&::-webkit-details-marker]:hidden">
                {t("nav.more")}
              </summary>
              <ul className="absolute left-0 top-full z-40 mt-1 w-56 rounded-lg border-2 border-line-strong bg-raised p-1">
                {more.map(({ key, path, icon: Icon, label }) => (
                  <li key={key}>
                    <NavLink to={path} className="flex h-9 items-center gap-2.5 rounded-md px-2.5 text-[13px] text-muted hover:bg-hover hover:text-fg">
                      <Icon className="size-4" />
                      <span className="flex-1">{t(label)}</span>
                      <span className="text-[10px] font-semibold uppercase tracking-wider opacity-70">{t("common.soon")}</span>
                    </NavLink>
                  </li>
                ))}
              </ul>
            </details>
          )}
        </nav>

        <div className="ml-auto flex items-center gap-1.5">
          <div className="mr-3 hidden items-center gap-3 xl:flex" aria-label="Server load">
            <Meter label="CPU" value={metrics ? metrics.cpu_percent : null} />
            <Meter label="RAM" value={mem} />
            <Meter label="DSK" value={disk} />
          </div>
          <span className={clsx("mr-1 size-2 rounded-full", connected ? "bg-ok" : "xp-pulse bg-warn")} title={connected ? t("dash.live") : t("dash.offline")} />
          <button
            type="button"
            onClick={onOpenPalette}
            aria-label={t("pal.open")}
            className="hidden h-8 items-center gap-2 rounded-md border border-line-strong px-2.5 text-[13px] text-muted hover:bg-hover hover:text-fg sm:flex"
          >
            <Search className="size-3.5" aria-hidden />
            {t("pal.open")}
            <Kbd>Ctrl K</Kbd>
          </button>
          <select
            aria-label={t("settings.language")}
            value={locale}
            onChange={(e) => setLocale(e.target.value as typeof locale)}
            className="h-8 rounded-md border border-line bg-transparent px-1.5 text-[13px] text-muted hover:text-fg"
          >
            {LOCALES.map((l) => (
              <option key={l.id} value={l.id}>
                {l.label}
              </option>
            ))}
          </select>
          <button
            type="button"
            onClick={() => setPref(next[pref])}
            className={tool}
            aria-label={`${t("settings.theme")}: ${t(`settings.theme.${pref}`)}`}
            title={`${t("settings.theme")}: ${t(`settings.theme.${pref}`)}`}
          >
            <ThemeIcon className="size-4" />
          </button>
          <span className="hidden max-w-28 truncate pl-1 text-[13px] font-medium sm:block">{me?.user.username}</span>
          <button type="button" onClick={() => void signOut()} className={tool} aria-label={t("auth.signout")} title={t("auth.signout")}>
            <LogOut className="size-4" />
          </button>
        </div>
      </div>
    </header>
  );
}
