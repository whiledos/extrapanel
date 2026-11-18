import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Plus, X } from "lucide-react";
import { useEffect, useState } from "react";
import { api, ApiError } from "../lib/api";
import { useI18n } from "../lib/i18n";
import { can, useMe } from "../lib/session";
import { Button, Input, PageHeader, useToast } from "../ui/kit";
import { Empty, ListSkeleton, SiteSelect, useSiteChoice } from "../ui/host";

interface Entry {
  schedule: string;
  command: string;
}

const PRESETS = ["*/5 * * * *", "0 * * * *", "0 3 * * *", "0 4 * * 0", "@daily"];

export function Cron() {
  const { t } = useI18n();
  const { data: me } = useMe();
  const qc = useQueryClient();
  const toast = useToast();
  const choice = useSiteChoice();
  const manage = can(me, "cron", "manage");
  const { data, isLoading } = useQuery({
    queryKey: ["cron", choice.id],
    queryFn: () => api.get<{ entries: Entry[] }>(`/sites/${choice.id}/cron`),
    enabled: choice.id !== null,
  });
  const [rows, setRows] = useState<Entry[]>([]);
  useEffect(() => setRows(data?.entries ?? []), [data]);

  const save = useMutation({
    mutationFn: () => api.put(`/sites/${choice.id}/cron`, { entries: rows.filter((r) => r.schedule.trim() && r.command.trim()) }),
    onSuccess: () => {
      toast("ok", t("host.saved"));
      void qc.invalidateQueries({ queryKey: ["cron", choice.id] });
    },
    onError: (e) => toast("danger", e instanceof ApiError ? e.message : t("err.generic")),
  });
  const set = (i: number, patch: Partial<Entry>) => setRows((cur) => cur.map((r, j) => (j === i ? { ...r, ...patch } : r)));

  return (
    <div>
      <PageHeader title={t("nav.cron")} description={t("cron.desc")} />
      <div className="mb-6">
        <SiteSelect list={choice.list} value={choice.id} onChange={choice.setId} />
      </div>
      {isLoading ? (
        <ListSkeleton />
      ) : (
        <div className="border-t-2 border-line-strong pt-3">
          {rows.length === 0 && <Empty>{t("cron.empty")}</Empty>}
          <datalist id="cron-presets">
            {PRESETS.map((p) => (
              <option key={p} value={p} />
            ))}
          </datalist>
          <ul className="space-y-2">
            {rows.map((r, i) => (
              <li key={i} className="flex flex-wrap items-center gap-2">
                <Input value={r.schedule} onChange={(e) => set(i, { schedule: e.target.value })} list="cron-presets" aria-label={t("cron.schedule")} placeholder="*/5 * * * *" className="w-44 font-mono" disabled={!manage} />
                <Input value={r.command} onChange={(e) => set(i, { command: e.target.value })} aria-label={t("cron.command")} placeholder="php /home/site/artisan schedule:run" className="min-w-64 flex-1 font-mono" disabled={!manage} />
                {manage && (
                  <Button variant="ghost" size="sm" aria-label={t("host.delete")} onClick={() => setRows((cur) => cur.filter((_, j) => j !== i))}>
                    <X className="size-4" />
                  </Button>
                )}
              </li>
            ))}
          </ul>
          {manage && (
            <div className="mt-4 flex items-center gap-2">
              <Button variant="secondary" onClick={() => setRows((cur) => [...cur, { schedule: "*/5 * * * *", command: "" }])}>
                <Plus className="size-4" />
                {t("cron.add")}
              </Button>
              <Button variant="primary" loading={save.isPending} onClick={() => save.mutate()}>
                {t("host.save")}
              </Button>
            </div>
          )}
          <p className="mt-4 text-[12px] text-muted">{t("cron.hint")}</p>
        </div>
      )}
    </div>
  );
}
