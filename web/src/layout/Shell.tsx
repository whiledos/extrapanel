import {
  Activity, Archive, Clock, Container, Database, Folder, Globe, LayoutDashboard, ListChecks, LogOut, Mail, Monitor, Moon, Network, Rocket, ScrollText,
  Search, Settings, Shield, ShieldCheck, Sun, Users, type LucideIcon,
} from "lucide-react";
import clsx from "clsx";
import { useBranding } from "../lib/brand";
import { useCallback, useState } from "react";
import { NavLink, Outlet, useLocation } from "react-router";
import { LOCALES, useI18n, type TKey } from "../lib/i18n";
import { LiveProvider, useLive } from "../lib/live";
import { can, useMe, useSignOut } from "../lib/session";
import { useThemePref, type ThemePref } from "../lib/theme";
import { Kbd, Mark } from "../ui/kit";
import { CommandPalette, useHotkeys } from "./CommandPalette";
import { JobsTray } from "./JobsTray";
import { Ledger } from "./Ledger";

type Group = "overview" | "sites" | "network" | "protect" | "admin";

interface NavItem {
  key: string;
  path: string;
  icon: LucideIcon;
  label: TKey;
  group: Group;
  /** false: the section exists in the navigation but its page is not built yet */
  built: boolean;
}

export const NAV: NavItem[] = [
  { key: "dashboard", path: "/", icon: LayoutDashboard, label: "nav.dashboard", group: "overview", built: true },
  { key: "sites", path: "/sites", icon: Globe, label: "nav.sites", group: "sites", built: true },
  { key: "databases", path: "/databases", icon: Database, label: "nav.databases", group: "sites", built: true },
  { key: "files", path: "/files", icon: Folder, label: "nav.files", group: "sites", built: true },
  { key: "deployments", path: "/deployments", icon: Rocket, label: "nav.deployments", group: "sites", built: true },
  { key: "cron", path: "/cron", icon: Clock, label: "nav.cron", group: "sites", built: true },
  { key: "docker", path: "/docker", icon: Container, label: "nav.docker", group: "sites", built: true },
  { key: "ssl", path: "/ssl", icon: ShieldCheck, label: "nav.ssl", group: "network", built: true },
  { key: "dns", path: "/dns", icon: Network, label: "nav.dns", group: "network", built: true },
  { key: "mail", path: "/mail", icon: Mail, label: "nav.mail", group: "network", built: false },
  { key: "backups", path: "/backups", icon: Archive, label: "nav.backups", group: "protect", built: true },
  { key: "monitoring", path: "/monitoring", icon: Activity, label: "nav.monitoring", group: "protect", built: true },
  { key: "logs", path: "/logs", icon: ScrollText, label: "nav.logs", group: "protect", built: true },
  { key: "security", path: "/security", icon: Shield, label: "nav.security", group: "protect", built: true },
  { key: "users", path: "/users", icon: Users, label: "nav.users", group: "admin", built: true },
  { key: "jobs", path: "/tasks", icon: ListChecks, label: "nav.jobs", group: "admin", built: true },
  { key: "settings", path: "/settings", icon: Settings, label: "nav.settings", group: "admin", built: true },
];

const WIDTH = "mx-auto w-full max-w-[2400px]";

export function Shell() {
  const [palette, setPalette] = useState(false);
  const openPalette = useCallback(() => setPalette(true), []);
  useHotkeys(openPalette);
  const location = useLocation();
  return (
    <LiveProvider>
      <CommandPalette open={palette} onClose={() => setPalette(false)} />
      <a href="#main" className="sr-only focus:not-sr-only focus:fixed focus:left-3 focus:top-3 focus:z-50 focus:rounded-md focus:bg-fg focus:px-3 focus:py-1.5 focus:text-[13px] focus:text-bg">
        Skip to content
      </a>
      <Header onOpenPalette={openPalette} />
      <div className={clsx(WIDTH, "flex")}>
        <main id="main" tabIndex={-1} className="min-w-0 flex-1 px-5 py-8 outline-none sm:px-8 sm:py-9 xl:px-12">
          {/* keyed by the page so every page fades in when you open it */}
          <div key={location.pathname} className="xp-page">
            <Outlet />
          </div>
        </main>
        <Ledger />
      </div>
      <JobsTray />
    </LiveProvider>
  );
}

const GROUPS: Group[] = ["overview", "sites", "network", "protect", "admin"];

function Meter({ label, value }: { label: string; value: number | null }) {
  const pct = value === null ? 0 : Math.max(0, Math.min(100, value));
  const hot = pct >= 90 ? "bg-danger" : pct >= 75 ? "bg-warn" : "bg-accent";
  return (
    <div className="w-20" title={`${label} ${value === null ? "—" : `${pct.toFixed(0)}%`}`}>
      <div className="mb-1 flex items-baseline justify-between">
        <span className="xp-label !text-[10px]">{label}</span>
        <span className="font-mono text-[12px] font-semibold tabular-nums">{value === null ? "—" : `${pct.toFixed(0)}%`}</span>
      </div>
      <div className="h-1.5 rounded-full bg-hover">
        <div className={clsx("h-full rounded-full transition-[width] duration-700", hot)} style={{ width: `${pct}%` }} />
      </div>
    </div>
  );
}

/** Two rows: the brand, search and personal tools on top; below, every section as a tab, grouped by what it is for. */
function Header({ onOpenPalette }: { onOpenPalette: () => void }) {
  const { t, locale, setLocale } = useI18n();
  const { data: me } = useMe();
  const { connected, metrics } = useLive();
  const signOut = useSignOut();
  const brand = useBranding();
  const [pref, setPref] = useThemePref();
  const next: Record<ThemePref, ThemePref> = { system: "light", light: "dark", dark: "system" };
  const ThemeIcon = pref === "dark" ? Moon : pref === "light" ? Sun : Monitor;
  const mem = metrics && metrics.mem_total > 0 ? (metrics.mem_used / metrics.mem_total) * 100 : null;
  const disk = metrics?.disks[0] && metrics.disks[0].total > 0 ? (metrics.disks[0].used / metrics.disks[0].total) * 100 : null;
  // everyone has a dashboard and their own settings (profile, language, theme)
  const allowed = NAV.filter((n) => n.key === "dashboard" || n.key === "settings" || can(me, n.key));
  const tool = "grid size-9 place-items-center rounded-lg text-muted hover:bg-hover hover:text-fg";

  return (
    <header className="sticky top-0 z-30 border-b border-line bg-bg/85 backdrop-blur-md">
      <div className={clsx(WIDTH, "flex h-16 items-center gap-4 px-5 sm:px-8 xl:px-12")}>
        <NavLink to="/" className="flex shrink-0 items-center gap-2.5" aria-label={brand.name}>
          <Mark className="size-8" />
          <span className="hidden text-[19px] font-semibold tracking-[-0.03em] sm:inline">{brand.name}</span>
        </NavLink>

        <button
          type="button"
          onClick={onOpenPalette}
          aria-label={t("pal.open")}
          className="ml-2 flex h-10 w-full max-w-md items-center gap-2.5 rounded-lg border border-line-strong bg-raised px-3 text-[14px] text-muted hover:border-muted/50 hover:text-fg"
        >
          <Search className="size-4" aria-hidden />
          <span className="flex-1 truncate text-left">{t("pal.open")}</span>
          <Kbd>Ctrl K</Kbd>
        </button>

        <div className="ml-auto flex items-center gap-2">
          <div className="mr-3 hidden items-center gap-4 xl:flex" aria-label="Server load">
            <Meter label="CPU" value={metrics ? metrics.cpu_percent : null} />
            <Meter label="RAM" value={mem} />
            <Meter label="DSK" value={disk} />
          </div>
          <span className={clsx("mr-1 size-2.5 rounded-full", connected ? "bg-ok" : "xp-pulse bg-warn")} title={connected ? t("dash.live") : t("dash.offline")} />
          <select
            aria-label={t("settings.language")}
            value={locale}
            onChange={(e) => setLocale(e.target.value as typeof locale)}
            className="h-9 rounded-lg border border-line bg-transparent px-2 text-[13px] text-muted hover:text-fg"
          >
            {LOCALES.map((l) => (
              <option key={l.id} value={l.id}>
                {l.label}
              </option>
            ))}
          </select>
          <button type="button" onClick={() => setPref(next[pref])} className={tool} aria-label={`${t("settings.theme")}: ${t(`settings.theme.${pref}`)}`} title={`${t("settings.theme")}: ${t(`settings.theme.${pref}`)}`}>
            <ThemeIcon className="size-[18px]" />
          </button>
          <span className="hidden max-w-32 truncate pl-1 text-[14px] font-medium md:block">{me?.user.username}</span>
          <button type="button" onClick={() => void signOut()} className={tool} aria-label={t("auth.signout")} title={t("auth.signout")}>
            <LogOut className="size-[18px]" />
          </button>
        </div>
      </div>

      <nav className="border-t border-line" aria-label="Main">
        <div className={clsx(WIDTH, "xp-noscroll flex items-stretch gap-1 overflow-x-auto px-5 sm:px-8 xl:px-12")}>
          {GROUPS.map((g) => {
            const items = allowed.filter((n) => n.group === g);
            if (items.length === 0) return null;
            return (
              <div key={g} className={clsx("flex shrink-0 items-stretch gap-0.5 border-l border-line pl-1 first:border-l-0 first:pl-0", g === "admin" ? "ml-auto" : "[&:not(:first-child)]:ml-2")} role="group" aria-label={t(`nav.group.${g}` as TKey)}>
                {items.map(({ key, path, icon: Icon, label, built }) => (
                  <NavLink
                    key={key}
                    to={path}
                    end={path === "/"}
                    title={t(label)}
                    className={({ isActive }) =>
                      clsx(
                        "relative flex h-11 shrink-0 items-center gap-2 px-2.5 text-[14px] font-medium",
                        "after:absolute after:inset-x-2 after:bottom-0 after:h-0.5 after:origin-center after:scale-x-0 after:rounded-full after:bg-accent after:transition-transform after:duration-200",
                        isActive ? "text-accent-ink after:scale-x-100" : "text-muted hover:text-fg hover:after:scale-x-50",
                      )
                    }
                  >
                    <Icon className={g === "admin" ? "size-[18px]" : "size-4"} strokeWidth={1.75} aria-hidden />
                    {/* the administration group sits at the right as icons, so the rest keeps its room */}
                    <span className={g === "admin" ? "sr-only" : undefined}>{t(label)}</span>
                    {!built && <span className="rounded-full bg-hover px-1.5 text-[10px] font-semibold uppercase tracking-wide text-muted">{t("common.soon")}</span>}
                  </NavLink>
                ))}
              </div>
            );
          })}
        </div>
      </nav>
    </header>
  );
}