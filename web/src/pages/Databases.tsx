import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useState, type FormEvent } from "react";
import { api, ApiError } from "../lib/api";
import { formatTime } from "../lib/format";
import { useI18n } from "../lib/i18n";
import { can, useMe } from "../lib/session";
import { Badge, Button, Card, ConfirmButton, Dialog, Field, Input, Mono, PageHeader, useToast } from "../ui/kit";
import { Empty, ListSkeleton, SecretBanner, useSites } from "../ui/host";

interface DatabaseRow {
  id: string;
  site_id: string | null;
  engine: "mysql" | "postgres";
  name: string;
  db_user: string;
  created_at: number;
}

export function Databases() {
  const { t, locale } = useI18n();
  const { data: me } = useMe();
  const qc = useQueryClient();
  const toast = useToast();
  const sites = useSites();
  const { data, isLoading } = useQuery({ queryKey: ["databases"], queryFn: () => api.get<DatabaseRow[]>("/databases") });
  const [engine, setEngine] = useState<"mysql" | "postgres">("mysql");
  const [name, setName] = useState("");
  const [siteId, setSiteId] = useState("");
  const [secret, setSecret] = useState<{ label: string; value: string } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [creating, setCreating] = useState(false);
  const write = can(me, "databases", "write");

  const fail = (e: unknown) => toast("danger", e instanceof ApiError ? e.message : t("err.generic"));
  const create = useMutation({
    mutationFn: () => api.post<{ database: DatabaseRow; password: string }>("/databases", { engine, name, site_id: siteId || undefined }),
    onSuccess: (r) => {
      setSecret({ label: t("db.password_once", { name: r.database.name }), value: r.password });
      setName("");
      setError(null);
      setCreating(false);
      void qc.invalidateQueries({ queryKey: ["databases"] });
    },
    onError: (e) => setError(e instanceof ApiError ? e.message : t("err.generic")),
  });
  const reset = useMutation({
    mutationFn: (d: DatabaseRow) => api.post<{ password: string }>(`/databases/${d.id}/password`).then((r) => ({ d, r })),
    onSuccess: ({ d, r }) => setSecret({ label: t("db.password_once", { name: d.name }), value: r.password }),
    onError: fail,
  });
  const remove = useMutation({
    mutationFn: (id: string) => api.request("DELETE", `/databases/${id}`),
    onSuccess: () => void qc.invalidateQueries({ queryKey: ["databases"] }),
    onError: fail,
  });
  const siteName = (id: string | null) => sites.data?.find((s) => s.site.id === id)?.site.domains.primary;

  function submit(e: FormEvent) {
    e.preventDefault();
    create.mutate();
  }

  return (
    <div>
      <PageHeader
        title={t("nav.databases")}
        description={t("db.desc")}
        actions={write && <Button variant="primary" onClick={() => setCreating(true)}>+ {t("db.create")}</Button>}
      />
      {secret && <SecretBanner label={secret.label} secret={secret.value} onClose={() => setSecret(null)} />}

      <div>
        <Card title={t("nav.databases")}>
          {isLoading ? (
            <ListSkeleton />
          ) : !data || data.length === 0 ? (
            <Empty>{t("db.empty")}</Empty>
          ) : (
            <ul className="divide-y divide-line">
              {data.map((d) => (
                <li key={d.id} className="flex flex-wrap items-center gap-x-4 gap-y-2 py-3">
                  <div className="min-w-0 flex-1">
                    <div className="flex items-center gap-2">
                      <span className="font-mono text-[15px] font-semibold">{d.name}</span>
                      <Badge>{d.engine === "mysql" ? "MySQL" : "PostgreSQL"}</Badge>
                    </div>
                    <div className="mt-0.5 text-[12px] text-muted">
                      {t("db.user")} <Mono className="text-[11px]">{d.db_user}</Mono>
                      {siteName(d.site_id) && <> · {siteName(d.site_id)}</>} · {formatTime(d.created_at, locale)}
                    </div>
                  </div>
                  {write && (
                    <div className="flex gap-1">
                      <ConfirmButton size="sm" variant="ghost" armedLabel={` — ${t("host.sure")}`} onConfirm={() => reset.mutate(d)}>
                        {t("db.new_password")}
                      </ConfirmButton>
                      {can(me, "databases", "manage") && (
                        <ConfirmButton size="sm" variant="ghost" armedLabel={` — ${t("host.sure")}`} onConfirm={() => remove.mutate(d.id)}>
                          {t("host.delete")}
                        </ConfirmButton>
                      )}
                    </div>
                  )}
                </li>
              ))}
            </ul>
          )}
        </Card>

        <Dialog open={creating} onClose={() => setCreating(false)} title={t("db.create")}>
            <form onSubmit={submit} className="space-y-4">
              <Field label={t("db.engine")}>
                {(id) => (
                  <select id={id} value={engine} onChange={(e) => setEngine(e.target.value as typeof engine)} className="h-8 w-full rounded-md border border-line bg-raised px-2 text-[13px]">
                    <option value="mysql">MySQL / MariaDB</option>
                    <option value="postgres">PostgreSQL</option>
                  </select>
                )}
              </Field>
              <Field label={t("db.name")} hint={t("db.name_hint")} error={error}>
                {(id) => <Input id={id} value={name} onChange={(e) => setName(e.target.value)} className="font-mono" required invalid={!!error} />}
              </Field>
              <Field label={t("host.site")} optional={t("common.optional")}>
                {(id) => (
                  <select id={id} value={siteId} onChange={(e) => setSiteId(e.target.value)} className="h-8 w-full rounded-md border border-line bg-raised px-2 text-[13px]">
                    <option value="">—</option>
                    {(sites.data ?? []).map((s) => (
                      <option key={s.site.id} value={s.site.id}>
                        {s.site.domains.primary}
                      </option>
                    ))}
                  </select>
                )}
              </Field>
              <Button type="submit" variant="primary" loading={create.isPending}>
                {t("db.create")}
              </Button>
              <p className="text-[12px] text-muted">{t("db.need_engine")}</p>
            </form>
        </Dialog>
      </div>
    </div>
  );
}
