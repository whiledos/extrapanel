import { useQuery } from "@tanstack/react-query";
import { ArrowUpRight } from "lucide-react";
import { Link } from "react-router";
import { api, type SiteView } from "../lib/api";
import { LOCALE_TAGS } from "../lib/format";
import { useI18n, type TKey } from "../lib/i18n";
import { Badge, Mono, PageHeader, Skeleton } from "../ui/kit";
import { daysLeft } from "../ui/site";

/** How many days before expiry a certificate counts as "needs attention". */
const SOON = 30;

interface Row {
  view: SiteView;
  left: number | null;
}

/** Every site's certificate on one screen, the ones that expire first on top. */
export function Ssl() {
  const { t, locale } = useI18n();
  const { data, isLoading } = useQuery({ queryKey: ["sites"], queryFn: () => api.get<SiteView[]>("/sites") });

  const secured: Row[] = (data ?? [])
    .filter((s) => s.site.ssl.mode !== "none")
    .map((view) => ({ view, left: view.cert ? daysLeft(view.cert.info.not_after) : null }))
    .sort((a, b) => (a.left ?? Infinity) - (b.left ?? Infinity));
  const plain = (data ?? []).filter((s) => s.site.ssl.mode === "none");
  const soon = secured.filter((r) => r.left !== null && r.left < SOON).length;

  return (
    <div>
      <PageHeader title={t("nav.ssl")} description={t("desc.ssl")} />
      {isLoading ? (
        <Skeleton className="h-48" />
      ) : !data || data.length === 0 ? (
        <p className="border-t border-line py-10 text-[14px] text-muted">{t("ssl.empty")}</p>
      ) : (
        <>
          <dl className="mb-6 grid grid-cols-3 gap-4 border-t border-line pt-4">
            <Figure label={t("ssl.total")} value={secured.length} />
            <Figure label={t("ssl.soon", { n: SOON })} value={soon} tone={soon > 0 ? "warn" : undefined} />
            <Figure label={t("ssl.plain")} value={plain.length} />
          </dl>

          <ul className="divide-y divide-line border-y border-line">
            {secured.map(({ view, left }) => {
              const cert = view.cert?.info;
              return (
                <li key={view.site.id}>
                  <Link
                    to={`/sites/${view.site.id}?tab=https`}
                    className="group grid grid-cols-[1fr_auto] items-center gap-x-6 gap-y-1 py-3.5 hover:bg-hover sm:px-3 lg:grid-cols-[minmax(0,1.4fr)_minmax(0,1fr)_auto_auto]"
                  >
                    <div className="flex min-w-0 items-center gap-2">
                      <span className="truncate text-[17px] font-semibold tracking-[-0.02em]">{view.site.domains.primary}</span>
                      <ArrowUpRight className="size-4 shrink-0 text-muted opacity-0 group-hover:opacity-100" aria-hidden />
                    </div>
                    <div className="hidden min-w-0 truncate text-[12px] text-muted lg:block">
                      {cert ? (cert.self_signed ? t("ssl.self_signed") : cert.issuer) : t("ssl.no_certificate")}
                    </div>
                    <Badge>{t(`https.mode.${view.site.ssl.mode}` as TKey).split(" (")[0]}</Badge>
                    <div className="text-right">
                      {cert && left !== null ? (
                        <>
                          <Badge tone={left < 0 ? "danger" : left < SOON ? "warn" : "ok"}>
                            {left < 0 ? t("ssl.expired") : t("sites.https.days", { n: left })}
                          </Badge>
                          <div className="mt-0.5 text-[11px] text-muted">
                            <Mono>{new Date(cert.not_after * 1000).toLocaleDateString(LOCALE_TAGS[locale])}</Mono>
                          </div>
                        </>
                      ) : (
                        <Badge tone="warn">{t("ssl.no_certificate")}</Badge>
                      )}
                    </div>
                  </Link>
                </li>
              );
            })}
          </ul>

          {plain.length > 0 && (
            <section className="mt-8">
              <h2 className="mb-2 text-[13px] font-medium text-muted">{t("ssl.plain_title")}</h2>
              <ul className="divide-y divide-line border-y border-line">
                {plain.map((s) => (
                  <li key={s.site.id}>
                    <Link to={`/sites/${s.site.id}?tab=https`} className="flex items-center justify-between gap-4 py-2.5 hover:bg-hover sm:px-3">
                      <span className="truncate text-[14px]">{s.site.domains.primary}</span>
                      <span className="text-[12px] text-accent-ink">{t("ssl.enable")}</span>
                    </Link>
                  </li>
                ))}
              </ul>
            </section>
          )}
        </>
      )}
    </div>
  );
}

function Figure({ label, value, tone }: { label: string; value: number; tone?: "warn" }) {
  return (
    <div>
      <dt className="text-[12px] text-muted">{label}</dt>
      <dd className={tone === "warn" ? "text-4xl font-semibold tracking-[-0.04em] text-warn" : "text-4xl font-semibold tracking-[-0.04em]"}>{value}</dd>
    </div>
  );
}
