import type { ReactNode } from "react";
import type { SiteView } from "../lib/api";
import { useI18n, type TKey } from "../lib/i18n";
import { Badge, Spinner } from "./kit";

export function SiteStatusBadge({ status }: { status: SiteView["status"] }) {
  const { t } = useI18n();
  const tone = status === "active" ? "ok" : status === "error" ? "danger" : "accent";
  return (
    <Badge tone={tone}>
      {(status === "creating" || status === "updating" || status === "deleting") && <Spinner className="size-3" />}
      {t(`sites.status.${status}` as TKey)}
    </Badge>
  );
}

export function daysLeft(notAfter: number, now = Date.now() / 1000): number {
  return Math.floor((notAfter - now) / 86400);
}

/** HTTPS summary for lists: mode and, when known, days until expiry. */
export function httpsBadge(s: SiteView, t: (k: TKey, v?: Record<string, string | number>) => string): ReactNode {
  if (s.site.ssl.mode === "none") return <Badge>{t("sites.https.none")}</Badge>;
  const label = t(`https.mode.${s.site.ssl.mode}` as TKey);
  const left = s.cert ? daysLeft(s.cert.info.not_after) : null;
  return (
    <span className="inline-flex items-center gap-1.5">
      <Badge tone={left !== null && left < 14 ? "warn" : "ok"}>{label}</Badge>
      {left !== null && <span className="text-xs text-muted">{t("sites.https.days", { n: left })}</span>}
    </span>
  );
}
