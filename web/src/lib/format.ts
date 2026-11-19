/** BCP 47 tags for date formatting, by interface language. */
export const LOCALE_TAGS: Record<string, string> = { en: "en-GB", ru: "ru-RU", uk: "uk-UA" };

const UNITS = ["B", "KB", "MB", "GB", "TB", "PB"];

export function formatBytes(n: number, digits = 1): string {
  if (!Number.isFinite(n) || n <= 0) return "0 B";
  const i = Math.min(UNITS.length - 1, Math.floor(Math.log(n) / Math.log(1024)));
  const v = n / 1024 ** i;
  return `${v.toFixed(v >= 100 || i === 0 ? 0 : digits)}\u00a0${UNITS[i]}`;
}

export function formatRate(bps: number): string {
  return `${formatBytes(bps)}/s`;
}

export function percent(part: number, total: number): number {
  return total > 0 ? Math.min(100, Math.max(0, (part / total) * 100)) : 0;
}

/** `3d 4h`, `5h 12m`, `7m`, `42s` — two most significant units. */
export function formatDuration(totalSecs: number): string {
  const s = Math.max(0, Math.floor(totalSecs));
  const d = Math.floor(s / 86400);
  const h = Math.floor((s % 86400) / 3600);
  const m = Math.floor((s % 3600) / 60);
  if (d > 0) return `${d}d ${h}h`;
  if (h > 0) return `${h}h ${m}m`;
  if (m > 0) return `${m}m`;
  return `${s}s`;
}

export function formatTime(ts: number, locale: string): string {
  return new Date(ts * 1000).toLocaleString(LOCALE_TAGS[locale], {
    day: "2-digit",
    month: "short",
    hour: "2-digit",
    minute: "2-digit",
    second: "2-digit",
  });
}

export function formatClock(ts: number, locale: string): string {
  return new Date(ts * 1000).toLocaleTimeString(LOCALE_TAGS[locale], { hour12: false });
}

/** Wall time of a job: `1.2s`, `35s`, `2m 4s`. */
export function jobDuration(start: number | null, end: number | null, now: number): string {
  if (start == null) return "—";
  const secs = Math.max(0, (end ?? now) - start);
  if (secs < 1) return "<1s";
  if (secs < 60) return `${Math.round(secs)}s`;
  return `${Math.floor(secs / 60)}m ${Math.round(secs % 60)}s`;
}
