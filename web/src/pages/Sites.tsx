import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { ArrowUpRight, Lock, Plus } from "lucide-react";
import { Link } from "react-router";
import { api, ApiError, type BulkHttpsResult, type SiteView } from "../lib/api";
import { useI18n, type TKey } from "../lib/i18n";
import { can, useMe } from "../lib/session";
import { Button, ConfirmButton, Mono, PageHeader, Skeleton, useToast } from "../ui/kit";
import { SiteStatusBadge, httpsBadge } from "../ui/site";

/** One row per site, big domain, status blocks on the right: a board, not a table of cells. */
export function Sites() {
  const { t } = useI18n();
  const { data: me } = useMe();
  const { data, isLoading } = useQuery({ queryKey: ["sites"], queryFn: () => api.get<SiteView[]>("/sites") });
  const add = can(me, "sites", "write");
  const qc = useQueryClient();
  const toast = useToast();
  const bulk = useMutation({
    mutationFn: () => api.post<BulkHttpsResult>("/sites/bulk-https", { http3: true }),
    onSuccess: (r) => {
      toast("ok", r.started.length > 0 ? t("sites.https_all_done", { n: r.started.length }) : t("sites.https_all_none"));
      void qc.invalidateQueries({ queryKey: ["sites"] });
      void qc.invalidateQueries({ queryKey: ["jobs"] });
    },
    onError: (e) => toast("danger", e instanceof ApiError ? e.message : t("err.generic")),
  });
  const canHttps = add && can(me, "ssl", "write") && (data?.length ?? 0) > 0;

  return (
    <div>
      <PageHeader
        title={t("sites.title")}
        description={data && data.length > 0 ? t("dash.sites_count", { n: data.length }) : undefined}
        actions={
          add && (
            <div className="flex flex-wrap gap-2">
              {canHttps && (
                <ConfirmButton armedLabel={t("sites.https_all_confirm")} loading={bulk.isPending} onConfirm={() => bulk.mutate()}>
                  <Lock className="size-4" />
                  {t("sites.https_all")}
                </ConfirmButton>
              )}
              <Link to="/sites/new">
                <Button variant="primary">
                  <Plus className="size-4" />
                  {t("sites.new")}
                </Button>
              </Link>
            </div>
          )
        }
      />
      {isLoading ? (
        <div className="space-y-2 border-t border-line pt-2">
          {[0, 1, 2].map((i) => (
            <Skeleton key={i} className="h-16" />
          ))}
        </div>
      ) : !data || data.length === 0 ? (
        <div className="border-t border-line py-16">
          <h2 className="text-3xl font-semibold tracking-[-0.03em]">{t("sites.empty")}</h2>
          <p className="mt-2 max-w-md text-[14px] text-muted">{t("sites.empty_hint")}</p>
          {add && (
            <Link to="/sites/new" className="mt-6 inline-block">
              <Button variant="primary">{t("sites.new")}</Button>
            </Link>
          )}
        </div>
      ) : (
        <ul className="divide-y divide-line border-y border-line">
          {data.map((s) => (
            <li key={s.site.id}>
              <Link to={`/sites/${s.site.id}`} className="group grid grid-cols-[1fr_auto] items-center gap-x-6 gap-y-2 py-4 hover:bg-hover sm:px-3 lg:grid-cols-[minmax(0,1fr)_auto_auto]">
                <div className="min-w-0">
                  <div className="flex items-center gap-2">
                    <span className="truncate text-[20px] font-semibold tracking-[-0.025em]">{s.site.domains.primary}</span>
                    <ArrowUpRight className="size-4 shrink-0 text-muted opacity-0 group-hover:opacity-100" aria-hidden />
                  </div>
                  <div className="mt-0.5 flex flex-wrap items-center gap-x-3 text-[12px] text-muted">
                    <span>{t(`sites.kind.${s.site.kind}` as TKey)}</span>
                    {s.site.domains.aliases.length > 0 && <span>+{s.site.domains.aliases.length}</span>}
                    <Mono className="text-[11px]">{s.site.owner}</Mono>
                  </div>
                </div>
                <div className="hidden lg:block">{httpsBadge(s, t)}</div>
                <div className="flex items-center gap-2">
                  <span className="lg:hidden">{httpsBadge(s, t)}</span>
                  <SiteStatusBadge status={s.status} />
                </div>
              </Link>
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}
