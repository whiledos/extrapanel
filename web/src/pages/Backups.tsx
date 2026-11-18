import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link } from "react-router";
import { api, ApiError, type Accepted } from "../lib/api";
import { formatTime } from "../lib/format";
import { useI18n } from "../lib/i18n";
import { can, useMe } from "../lib/session";
import { Button, Card, ConfirmButton, Mono, PageHeader, useToast } from "../ui/kit";
import { Empty, formatSize, ListSkeleton, SiteSelect, useSiteChoice } from "../ui/host";
import { Offsite } from "./Offsite";

interface BackupRow {
  file: string;
  size: number;
  mtime: number;
}

export function Backups() {
  const { t, locale } = useI18n();
  const { data: me } = useMe();
  const qc = useQueryClient();
  const toast = useToast();
  const choice = useSiteChoice();
  const { data, isLoading } = useQuery({ queryKey: ["backups"], queryFn: () => api.get<BackupRow[]>("/backups"), refetchInterval: 10_000 });
  const fail = (e: unknown) => toast("danger", e instanceof ApiError ? e.message : t("err.generic"));
  const started = (r: Accepted) => {
    toast("ok", t("host.started"));
    void qc.invalidateQueries({ queryKey: ["jobs"] });
    void qc.invalidateQueries({ queryKey: ["backups"] });
    return r;
  };

  const create = useMutation({ mutationFn: () => api.post<Accepted>(`/sites/${choice.id}/backups`), onSuccess: started, onError: fail });
  const restore = useMutation({
    mutationFn: (v: { site: string; file: string }) => api.post<Accepted>(`/sites/${v.site}/backups/${v.file}/restore`),
    onSuccess: started,
    onError: fail,
  });
  const remove = useMutation({
    mutationFn: (file: string) => api.request("DELETE", `/backups/${file}`),
    onSuccess: () => void qc.invalidateQueries({ queryKey: ["backups"] }),
    onError: fail,
  });
  /** An archive is named `<site slug>-<timestamp>.tar.gz`; it restores onto that site only. */
  const siteFor = (file: string) => choice.list.find((s) => file.startsWith(`${s.site.slug}-`));

  return (
    <div>
      <PageHeader title={t("nav.backups")} description={t("bk.desc")} />
      {can(me, "backups", "write") && (
        <div className="mb-10 flex flex-wrap items-center gap-3">
          <SiteSelect list={choice.list} value={choice.id} onChange={choice.setId} />
          <Button variant="primary" disabled={!choice.id} loading={create.isPending} onClick={() => create.mutate()}>
            {t("bk.create")}
          </Button>
          <Link to="/tasks" className="text-[13px] text-muted underline underline-offset-4 hover:text-fg">
            {t("ledger.all")}
          </Link>
        </div>
      )}
      <Card title={t("nav.backups")}>
        {isLoading ? (
          <ListSkeleton />
        ) : !data || data.length === 0 ? (
          <Empty>{t("bk.empty")}</Empty>
        ) : (
          <ul className="divide-y divide-line">
            {data.map((b) => {
              const site = siteFor(b.file);
              return (
                <li key={b.file} className="flex flex-wrap items-center gap-x-4 gap-y-1 py-3">
                  <div className="min-w-0 flex-1">
                    <Mono className="text-[13px] font-medium">{b.file}</Mono>
                    <div className="text-[12px] text-muted tabular-nums">
                      {formatSize(b.size)} · {formatTime(b.mtime, locale)}
                      {site && <> · {site.site.domains.primary}</>}
                    </div>
                  </div>
                  {can(me, "backups", "manage") && (
                    <div className="flex gap-1">
                      {site && (
                        <ConfirmButton size="sm" variant="ghost" armedLabel={` — ${t("bk.overwrite")}`} onConfirm={() => restore.mutate({ site: site.site.id, file: b.file })}>
                          {t("bk.restore")}
                        </ConfirmButton>
                      )}
                      <ConfirmButton size="sm" variant="ghost" armedLabel={` — ${t("host.sure")}`} onConfirm={() => remove.mutate(b.file)}>
                        {t("host.delete")}
                      </ConfirmButton>
                    </div>
                  )}
                </li>
              );
            })}
          </ul>
        )}
      </Card>
      <div className="mt-12">
        <Offsite />
      </div>
    </div>
  );
}
