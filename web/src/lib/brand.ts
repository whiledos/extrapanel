// White-label: the product name and accent colour chosen by the administrator.
import { useQuery } from "@tanstack/react-query";
import { useEffect } from "react";
import { api } from "./api";

export interface Branding {
  name: string;
  accent: string | null;
}

export const DEFAULT_BRAND: Branding = { name: "ExtraPanel", accent: null };

export function useBranding(): Branding {
  const { data } = useQuery({ queryKey: ["branding"], queryFn: () => api.get<Branding>("/branding"), staleTime: 5 * 60_000, retry: false });
  return data ?? DEFAULT_BRAND;
}

function channels(hex: string): [number, number, number] {
  const n = parseInt(hex.slice(1), 16);
  return [(n >> 16) & 255, (n >> 8) & 255, n & 255];
}

/** Relative luminance, 0 (black) to 1 (white). */
export function luminance(hex: string): number {
  const lin = (c: number) => {
    const s = c / 255;
    return s <= 0.03928 ? s / 12.92 : Math.pow((s + 0.055) / 1.055, 2.4);
  };
  const [r, g, b] = channels(hex);
  return 0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b);
}

/** Text colour that stays readable on `hex`. */
export function readableOn(hex: string): string {
  // black and white have equal contrast at a luminance of about 0.18
  return luminance(hex) > 0.18 ? "#000000" : "#ffffff";
}

/** The colour darkened until it reads as text on white. */
export function inkOnLight(hex: string): string {
  let [r, g, b] = channels(hex);
  for (let i = 0; i < 12 && luminance(rgb(r, g, b)) > 0.17; i++) {
    r = Math.round(r * 0.85);
    g = Math.round(g * 0.85);
    b = Math.round(b * 0.85);
  }
  return rgb(r, g, b);
}

function rgb(r: number, g: number, b: number): string {
  return `#${[r, g, b].map((c) => c.toString(16).padStart(2, "0")).join("")}`;
}

/** The style rules for an accent, for both themes. Empty without a custom accent. */
export function brandCss(accent: string | null): string {
  if (!accent || !/^#[0-9a-f]{6}$/i.test(accent)) return "";
  const fg = readableOn(accent);
  return (
    `:root,:root[data-theme="light"]{--accent:${accent};--accent-fg:${fg};--accent-ink:${inkOnLight(accent)}}` +
    `:root[data-theme="dark"]{--accent:${accent};--accent-fg:${fg};--accent-ink:${accent}}`
  );
}

/** Applies the branding to the page: colours, tab title. Render once near the root. */
export function useApplyBranding() {
  const brand = useBranding();
  useEffect(() => {
    let el = document.getElementById("xp-brand") as HTMLStyleElement | null;
    if (!el) {
      el = document.createElement("style");
      el.id = "xp-brand";
      document.head.appendChild(el);
    }
    el.textContent = brandCss(brand.accent);
    document.title = brand.name;
  }, [brand.accent, brand.name]);
}
