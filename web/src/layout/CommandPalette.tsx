import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { CornerDownLeft, Globe, Languages, LogOut, Moon, PlayCircle, Plus, Search } from "lucide-react";
import clsx from "clsx";
import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { useNavigate } from "react-router";
import { api, type SiteView } from "../lib/api";
import { useI18n, type TKey } from "../lib/i18n";
import { score } from "../lib/search";
import { can, useMe, useSignOut } from "../lib/session";
import { setTheme, useThemePref } from "../lib/theme";
import { Kbd } from "../ui/kit";
import { NAV } from "./Shell";

interface Command {
  id: string;
  group: "go" | "sites" | "actions";
  label: string;
  hint?: string;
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
      out.push({ id: `go:${n.key}`, group: "go", label: t(n.label), hint: hotkeys[n.key], icon: <n.icon className="size-4" />, run: () => navigate(n.path) });
    }
    for (const s of sites.data ?? []) {
      out.push({ id: `site:${s.site.id}`, group: "sites", label: s.site.domains.primary, icon: <Globe className="size-4" />, run: () => navigate(`/sites/${s.site.id}`) });
    }
    if (can(me, "sites", "write")) out.push({ id: "new-site", group: "actions", label: t("sites.new"), hint: "C", icon: <Plus className="size-4" />, run: () => navigate("/sites/new") });
    if (can(me, "jobs", "write")) out.push({ id: "selfcheck", group: "actions", label: t("dash.selfcheck"), icon: <PlayCircle className="size-4" />, run: () => selfcheck.mutate() });
    out.push({ id: "theme", group: "actions", label: `${t("settings.theme")}: ${t(`settings.theme.${theme === "dark" ? "light" : "dark"}` as TKey)}`, icon: <Moon className="size-4" />, run: () => setTheme(theme === "dark" ? "light" : "dark") });
    out.push({ id: "lang", group: "actions", label: `${t("settings.language")}: ${locale === "en" ? "Русский" : locale === "ru" ? "Українська" : "English"}`, icon: <Languages className="size-4" />, run: () => setLocale(locale === "en" ? "ru" : locale === "ru" ? "uk" : "en") });
    out.push({ id: "signout", group: "actions", label: t("auth.signout"), icon: <LogOut className="size-4" />, run: () => void signOut() });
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
    <div className="fixed inset-0 z-50 grid place-items-start justify-center bg-black/50 px-4 pt-[14vh]" onMouseDown={onClose}>
      <div role="dialog" aria-modal="true" aria-label={t("pal.title")} onMouseDown={(e) => e.stopPropagation()} onKeyDown={onKeyDown} className="w-full max-w-lg overflow-hidden rounded-xl border border-line bg-raised shadow-2xl">
        <div className="flex items-center gap-2.5 border-b border-line px-3.5">
          <Search className="size-4 shrink-0 text-muted" aria-hidden />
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
            className="h-12 flex-1 bg-transparent text-[14px] text-fg outline-none placeholder:text-muted/70"
          />
          <Kbd>Esc</Kbd>
        </div>
        <ul ref={list} id="palette-list" role="listbox" className="max-h-80 overflow-y-auto p-1.5">
          {results.length === 0 && <li className="px-3 py-6 text-center text-[13px] text-muted">{t("pal.empty")}</li>}
          {results.map((c, i) => {
            const heading = c.group !== lastGroup ? t(`pal.group.${c.group}` as TKey) : null;
            lastGroup = c.group;
            return (
              <li key={c.id} role="presentation">
                {heading && <div className="px-2.5 pb-1 pt-2 text-[11px] font-medium text-muted">{heading}</div>}
                <div
                  id={`palette-${c.id}`}
                  role="option"
                  aria-selected={i === active}
                  data-index={i}
                  onMouseMove={() => setActive(i)}
                  onClick={() => choose(c)}
                  className={clsx("flex h-9 cursor-pointer items-center gap-2.5 rounded-md px-2.5 text-[13px]", i === active ? "bg-accent/15 text-fg" : "text-fg/90")}
                >
                  <span className={i === active ? "text-accent-ink" : "text-muted"}>{c.icon}</span>
                  <span className="min-w-0 flex-1 truncate">{c.label}</span>
                  {c.hint && <Kbd>{c.hint}</Kbd>}
                  {i === active && <CornerDownLeft className="size-3.5 text-muted" aria-hidden />}
                </div>
              </li>
            );
          })}
        </ul>
      </div>
    </div>
  );
}
