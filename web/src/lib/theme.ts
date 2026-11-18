import { useSyncExternalStore } from "react";

export type ThemePref = "dark" | "light" | "system";

const KEY = "xp.theme";
const listeners = new Set<() => void>();

function read(): ThemePref {
  try {
    const v = localStorage.getItem(KEY);
    if (v === "dark" || v === "light" || v === "system") return v;
  } catch {
    /* storage unavailable */
  }
  return "dark";
}

let current: ThemePref = read();

export function resolveTheme(pref: ThemePref): "dark" | "light" {
  if (pref === "system") return matchMedia("(prefers-color-scheme: light)").matches ? "light" : "dark";
  return pref;
}

export function applyTheme(pref: ThemePref = current): void {
  const theme = resolveTheme(pref);
  document.documentElement.dataset.theme = theme;
  // browser chrome follows the page background
  document.querySelector('meta[name="theme-color"]')?.setAttribute("content", theme === "light" ? "#ffffff" : "#15171a");
}

export function setTheme(pref: ThemePref): void {
  current = pref;
  try {
    localStorage.setItem(KEY, pref);
  } catch {
    /* ignore */
  }
  applyTheme(pref);
  listeners.forEach((l) => l());
}

/** Follow OS changes while the preference is "system". Call once at startup. */
export function watchSystemTheme(): void {
  matchMedia("(prefers-color-scheme: light)").addEventListener("change", () => {
    if (current === "system") applyTheme("system");
  });
}

export function useThemePref(): [ThemePref, (p: ThemePref) => void] {
  const pref = useSyncExternalStore(
    (cb) => {
      listeners.add(cb);
      return () => listeners.delete(cb);
    },
    () => current,
  );
  return [pref, setTheme];
}
