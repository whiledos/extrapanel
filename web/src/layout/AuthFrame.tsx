import type { ReactNode } from "react";
import { useBranding } from "../lib/brand";
import { LOCALES, useI18n } from "../lib/i18n";
import { Mark } from "../ui/kit";

/** Centered card used by sign-in and the setup wizard. */
export function AuthFrame({ title, children, wide }: { title: string; children: ReactNode; wide?: boolean }) {
  const { locale, setLocale, t } = useI18n();
  const brand = useBranding();
  return (
    <div className="relative grid min-h-screen place-items-center px-4 py-10">
      <div className="absolute right-4 top-4">
        <select
          aria-label={t("settings.language")}
          value={locale}
          onChange={(e) => setLocale(e.target.value as typeof locale)}
          className="h-7 rounded-md border border-line bg-surface px-1.5 text-xs text-muted hover:text-fg"
        >
          {LOCALES.map((l) => (
            <option key={l.id} value={l.id}>
              {l.label}
            </option>
          ))}
        </select>
      </div>
      <div className={wide ? "w-full max-w-xl" : "w-full max-w-sm"}>
        <div className="xp-rise overflow-hidden rounded-lg border-2 border-line-strong bg-surface">
          <div className="flex items-center gap-2.5 bg-fg px-6 py-3 text-bg">
            <Mark />
            <span className="text-base font-semibold tracking-tight">{brand.name}</span>
          </div>
          <div className="p-6">
            <h1 className="mb-5 text-lg font-semibold tracking-tight">{title}</h1>
            {children}
          </div>
        </div>
      </div>
    </div>
  );
}
