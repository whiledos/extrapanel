import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Check, CornerDownLeft, Globe, Languages, LogOut, Moon, PlayCircle, Plus, Search, Sun, SunMoon } from "lucide-react";
import clsx from "clsx";
import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { useNavigate } from "react-router";
import { api, type SiteView } from "../lib/api";
import { LOCALES, useI18n, type TKey } from "../lib/i18n";
import { score } from "../lib/search";
import { can, useMe, useSignOut } from "../lib/session";
import { setTheme, useThemePref, type ThemePref } from "../lib/theme";
import { Kbd } from "../ui/kit";
import { NAV } from "./Shell";

interface Command {
  id: string;
  group: "go" | "sites" | "actions";
  label: string;
  hint?: string;
  /** The option that is on right now (language, theme). */
  current?: boolean;
  icon: ReactNode;
  run: () => void;
}

const GROUP_ORDER: Command["group"][] = ["go", "sites", "actions"];

/** Hotkeys: Ctrl/Cmd+K or "/" opens the palette; `g` then a letter navigates; `c` creates a site. */
export function useHotkeys(open: () => void) {
  const navigate = useNavigate();
  const { data: me } = useMe();
  useEffect(() => {
    let chord = false;
    let timer: number | undefined;
    const go: Record<string, string> = { d: "/", s: "/sites", t: "/tasks", u: "/users", ",": "/settings" };
    const onKey = (e: KeyboardEvent) => {
      const el = e.target as HTMLElement | null;
      const typing = el && (el.isContentEditable || ["INPUT", "TEXTAREA", "SELECT"].includes(el.tagName));
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "k") {
        e.preventDefault();
        open();
        return;
      }
      if (typing || e.ctrlKey || e.metaKey || e.altKey) return;
      if (chord) {
        chord = false;
        window.clearTimeout(timer);
        const to = go[e.key.toLowerCase()];
        if (to) {
          e.preventDefault();
          navigate(to);
        }
        return;
      }
      if (e.key === "/") {
        e.preventDefault();
        open();
      } else if (e.key === "g") {
        chord = true;
        timer = window.setTimeout(() => (chord = false), 1000);
      } else if (e.key === "c" && can(me, "sites", "write")) {
        navigate("/sites/new");
      }
    };
    window.addEventListener("keydown", onKey);
    return () => {
      window.removeEventListener("keydown", onKey);
      window.clearTimeout(timer);
    };
  }, [open, navigate, me]);
}

export function CommandPalette({ open, onClose }: { open: boolean; onClose: () => void }) {
  const { t, locale, setLocale } = useI18n();
  const { data: me } = useMe();
  const navigate = useNavigate();
  const qc = useQueryClient();
  const signOut = useSignOut();
  const [theme] = useThemePref();
  const [query, setQuery] = useState("");
  const [active, setActive] = useState(0);
  const input = useRef<HTMLInputElement>(null);
  const list = useRef<HTMLUListElement>(null);
  const previous = useRef<HTMLElement | null>(null);

  const sites = useQuery({ queryKey: ["sites"], queryFn: () => api.get<SiteView[]>("/sites"), enabled: open && can(me, "sites") });
  const selfcheck = useMutation({ mutationFn: () => api.post("/jobs/selfcheck"), onSuccess: () => void qc.invalidateQueries({ queryKey: ["jobs"] }) });

  const commands = useMemo<Command[]>(() => {
    const out: Command[] = [];
    const hotkeys: Record<string, string> = { dashboard: "G D", sites: "G S", jobs: "G T", users: "G U", settings: "G ," };
    for (const n of NAV) {
      if (!(n.key === "dashboard" || n.key === "settings" || can(me, n.key))) continue;
      out.push({ id: `go:${n.key}`, group: "go", label: t(n.label), hint: hotkeys[n.key], icon: <n.icon className="size-5" />, run: () => navigate(n.path) });
    }
    for (const s of sites.data ?? []) {
      out.push({ id: `site:${s.site.id}`, group: "sites", label: s.site.domains.primary, icon: <Globe className="size-5" />, run: () => navigate(`/sites/${s.site.id}`) });
    }
    if (can(me, "sites", "write")) out.push({ id: "new-site", group: "actions", label: t("sites.new"), hint: "C", icon: <Plus className="size-5" />, run: () => navigate("/sites/new") });
    if (can(me, "jobs", "write")) out.push({ id: "selfcheck", group: "actions", label: t("dash.selfcheck"), icon: <PlayCircle className="size-5" />, run: () => selfcheck.mutate() });
    const themes: [ThemePref, ReactNode][] = [["light", <Sun key="l" className="size-5" />], ["dark", <Moon key="d" className="size-5" />], ["system", <SunMoon key="s" className="size-5" />]];
    for (const [pref, icon] of themes) {
      out.push({ id: `theme:${pref}`, group: "actions", label: `${t("settings.theme")}: ${t(`settings.theme.${pref}` as TKey)}`, current: theme === pref, icon, run: () => setTheme(pref) });
    }
    for (const l of LOCALES) {
      out.push({ id: `lang:${l.id}`, group: "actions", label: `${t("settings.language")}: ${l.label}`, current: locale === l.id, icon: <Languages className="size-5" />, run: () => setLocale(l.id) });
    }    out.push({ id: "signout", group: "actions", label: t("auth.signout"), icon: <LogOut className="size-5" />, run: () => void signOut() });
    return out;
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [me, sites.data, t, theme, locale]);

  const results = useMemo(
    () =>
      commands
        .map((c) => ({ c, s: score(query, c.label) }))
        .filter((x) => x.s > 0)
        // groups stay together (each heading appears once); best match first inside a group
        .sort((a, b) => GROUP_ORDER.indexOf(a.c.group) - GROUP_ORDER.indexOf(b.c.group) || b.s - a.s)
        .map((x) => x.c),
    [commands, query],
  );

  useEffect(() => {
    if (open) {
      previous.current = document.activeElement as HTMLElement | null;
      setQuery("");
      setActive(0);
      input.current?.focus();
    } else {
      previous.current?.focus?.();
    }
  }, [open]);
  useEffect(() => setActive(0), [query]);
  useEffect(() => {
    list.current?.querySelector(`[data-index="${active}"]`)?.scrollIntoView({ block: "nearest" });
  }, [active]);

  if (!open) return null;

  const choose = (c: Command | undefined) => {
    if (!c) return;
    onClose();
    c.run();
  };
  const onKeyDown = (e: React.KeyboardEvent) => {
    if (e.key === "Escape") {
      e.preventDefault();
      onClose();
    } else if (e.key === "ArrowDown") {
      e.preventDefault();
      setActive((a) => Math.min(results.length - 1, a + 1));
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      setActive((a) => Math.max(0, a - 1));
    } else if (e.key === "Enter") {
      e.preventDefault();
      choose(results[active]);
    } else if (e.key === "Tab") {
      e.preventDefault(); // focus stays inside the dialog
    }
  };

  let lastGroup = "";
  return (
    // opening is instant by design: this is used dozens of times a day
    <div className="fixed inset-0 z-50 flex items-start justify-center bg-black/60 px-4 pt-[10vh]" onMouseDown={onClose}>
      <div
        role="dialog"
        aria-modal="true"
        aria-label={t("pal.title")}
        onMouseDown={(e) => e.stopPropagation()}
        onKeyDown={onKeyDown}
        className="w-full max-w-3xl overflow-hidden rounded-xl border-2 border-line-strong bg-raised"
      >
        <div className="flex items-center gap-3 border-b border-line px-5">
          <Search className="size-6 shrink-0 text-muted" aria-hidden />
          <input
            ref={input}
            role="combobox"
            aria-expanded
            aria-controls="palette-list"
            aria-activedescendant={results[active] ? `palette-${results[active].id}` : undefined}
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder={t("pal.placeholder")}
            autoComplete="off"
            spellCheck={false}
            className="h-16 flex-1 bg-transparent text-[20px] font-medium text-fg outline-none placeholder:text-muted/70"
          />
        </div>
        <ul ref={list} id="palette-list" role="listbox" className="max-h-[60vh] overflow-y-auto p-2">
          {results.length === 0 && <li className="px-4 py-10 text-center text-[15px] text-muted">{t("pal.empty")}</li>}
          {results.map((c, i) => {
            const heading = c.group !== lastGroup ? t(`pal.group.${c.group}` as TKey) : null;
            lastGroup = c.group;
            return (
              <li key={c.id} role="presentation">
                {heading && <div className="px-3 pb-1.5 pt-4 text-[13px] font-semibold text-muted first:pt-2">{heading}</div>}
                <div
                  id={`palette-${c.id}`}
                  role="option"
                  aria-selected={i === active}
                  data-index={i}
                  onMouseMove={() => setActive(i)}
                  onClick={() => choose(c)}
                  className={clsx("flex h-12 cursor-pointer items-center gap-3.5 rounded-lg px-3 text-[16px]", i === active ? "bg-accent text-accent-fg" : "text-fg")}
                >
                  <span className={i === active ? "text-accent-fg" : "text-muted"}>{c.icon}</span>
                  <span className="min-w-0 flex-1 truncate font-medium">{c.label}</span>
                  {c.current && <Check className="size-5" aria-label={t("pal.current")} />}
                  {c.hint && <Kbd>{c.hint}</Kbd>}
                  {i === active && !c.current && <CornerDownLeft className="size-4 opacity-70" aria-hidden />}
                </div>
              </li>
            );
          })}
        </ul>
      </div>
    </div>
  );
}