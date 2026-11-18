import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useState, type FormEvent } from "react";
import { api, ApiError, type Accepted } from "../lib/api";
import { useI18n } from "../lib/i18n";
import { can, useMe } from "../lib/session";
import { Badge, Button, Card, ConfirmButton, Field, Input, Mono, useToast } from "../ui/kit";
import { Empty, ListSkeleton, SiteSelect, useSiteChoice } from "../ui/host";

type Repo =
  | { type: "local"; path: string }
  | { type: "sftp"; user: string; host: string; port: number; path: string }
  | { type: "s3"; endpoint: string; bucket: string; prefix: string };

interface Config {
  repo: Repo;
  keep_daily: number;
  keep_weekly: number;
  keep_monthly: number;
  schedule_hour: number | null;
}

interface Overview {
  configured: boolean;
  config: Config | null;
  has_s3_keys: boolean;
}

interface Snapshot {
  id: string;
  time: string;
  hostname: string;
  paths: string[];
}

function describe(r: Repo): string {
  if (r.type === "local") return r.path;
  if (r.type === "sftp") return `${r.user}@${r.host}:${r.path}`;
  return `${r.endpoint.replace(/^https:\/\//, "")}/${r.bucket}${r.prefix ? `/${r.prefix}` : ""}`;
}

/** Encrypted offsite backups with restic: where they go, when they run, and what has been saved. */
export function Offsite() {
  const { t } = useI18n();
  const { data: me } = useMe();
  const manage = can(me, "backups", "manage");
  const { data, isLoading } = useQuery({ queryKey: ["offsite"], queryFn: () => api.get<Overview>("/backups/offsite") });

  return (
    <Card title={t("off.title")}>
      <p className="mb-4 max-w-2xl text-[13px] text-muted">{t("off.desc")}</p>
      {isLoading ? <ListSkeleton /> : data?.configured && data.config ? <Configured config={data.config} manage={manage} /> : manage ? <Setup /> : <Empty>{t("off.not_set_up")}</Empty>}
    </Card>
  );
}

function Setup() {
  const { t } = useI18n();
  const qc = useQueryClient();
  const [type, setType] = useState<Repo["type"]>("local");
  const [f, setF] = useState({ path: "/var/backups/restic", user: "", host: "", port: "22", remote: "/srv/backups", endpoint: "https://", bucket: "", prefix: "", keyId: "", secret: "", password: "", hour: "3" });
  const [error, setError] = useState<string | null>(null);
  const set = (k: keyof typeof f, v: string) => setF({ ...f, [k]: v });
  const key = useQuery({ queryKey: ["offsite", "key"], queryFn: () => api.get<{ public_key: string }>("/backups/offsite/key"), enabled: type === "sftp", retry: false });

  const save = useMutation({
    mutationFn: () => {
      const repo: Repo =
        type === "local"
          ? { type, path: f.path }
          : type === "sftp"
            ? { type, user: f.user, host: f.host, port: Number(f.port) || 22, path: f.remote }
            : { type, endpoint: f.endpoint, bucket: f.bucket, prefix: f.prefix };
      return api.put("/backups/offsite", { repo, password: f.password, s3_key_id: type === "s3" ? f.keyId : undefined, s3_secret: type === "s3" ? f.secret : undefined, schedule_hour: f.hour === "" ? null : Number(f.hour) });
    },
    onSuccess: () => {
      setError(null);
      void qc.invalidateQueries({ queryKey: ["offsite"] });
    },
    onError: (e) => setError(e instanceof ApiError ? e.message : t("err.generic")),
  });
  function submit(e: FormEvent) {
    e.preventDefault();
    save.mutate();
  }
  const select = "h-8 w-full rounded-md border border-line bg-raised px-2 text-[13px]";

  return (
    <form onSubmit={submit} className="grid max-w-2xl gap-4 sm:grid-cols-2">
      <Field label={t("off.where")}>
        {(id) => (
          <select id={id} value={type} onChange={(e) => setType(e.target.value as Repo["type"])} className={select}>
            <option value="local">{t("off.local")}</option>
            <option value="sftp">SFTP</option>
            <option value="s3">S3 / R2 / B2</option>
          </select>
        )}
      </Field>
      {type === "local" && (
        <Field label={t("off.path")}>{(id) => <Input id={id} value={f.path} onChange={(e) => set("path", e.target.value)} className="font-mono" required />}</Field>
      )}
      {type === "sftp" && (
        <>
          <Field label={t("off.host")}>{(id) => <Input id={id} value={f.host} onChange={(e) => set("host", e.target.value)} className="font-mono" required />}</Field>
          <Field label={t("off.user")}>{(id) => <Input id={id} value={f.user} onChange={(e) => set("user", e.target.value)} className="font-mono" required />}</Field>
          <Field label={t("off.port")}>{(id) => <Input id={id} type="number" value={f.port} onChange={(e) => set("port", e.target.value)} />}</Field>
          <Field label={t("off.path")}>{(id) => <Input id={id} value={f.remote} onChange={(e) => set("remote", e.target.value)} className="font-mono" required />}</Field>
          {key.data && (
            <div className="sm:col-span-2">
              <p className="mb-1 text-xs text-muted">{t("off.authorize_key")}</p>
              <code className="block break-all rounded-md bg-hover p-2 font-mono text-[11px]">{key.data.public_key}</code>
            </div>
          )}
        </>
      )}
      {type === "s3" && (
        <>
          <Field label={t("off.endpoint")}>{(id) => <Input id={id} value={f.endpoint} onChange={(e) => set("endpoint", e.target.value)} className="font-mono" required />}</Field>
          <Field label={t("off.bucket")}>{(id) => <Input id={id} value={f.bucket} onChange={(e) => set("bucket", e.target.value)} className="font-mono" required />}</Field>
          <Field label={t("off.prefix")} optional={t("common.optional")}>{(id) => <Input id={id} value={f.prefix} onChange={(e) => set("prefix", e.target.value)} className="font-mono" />}</Field>
          <Field label={t("off.key_id")}>{(id) => <Input id={id} value={f.keyId} onChange={(e) => set("keyId", e.target.value)} className="font-mono" autoComplete="off" required />}</Field>
          <Field label={t("off.secret")}>{(id) => <Input id={id} type="password" value={f.secret} onChange={(e) => set("secret", e.target.value)} className="font-mono" autoComplete="off" required />}</Field>
        </>
      )}
      <Field label={t("off.password")} hint={t("off.password_hint")} error={error}>
        {(id) => <Input id={id} type="password" value={f.password} onChange={(e) => set("password", e.target.value)} autoComplete="new-password" required minLength={8} invalid={!!error} />}
      </Field>
      <Field label={t("off.hour")} hint={t("off.hour_hint")} optional={t("common.optional")}>
        {(id) => <Input id={id} type="number" min={0} max={23} value={f.hour} onChange={(e) => set("hour", e.target.value)} />}
      </Field>
      <div className="sm:col-span-2">
        <Button type="submit" variant="primary" loading={save.isPending}>
          {t("off.save")}
        </Button>
      </div>
    </form>
  );
}

function Configured({ config, manage }: { config: Config; manage: boolean }) {
  const { t } = useI18n();
  const qc = useQueryClient();
  const toast = useToast();
  const choice = useSiteChoice();
  const { data: me } = useMe();
  const snaps = useQuery({ queryKey: ["offsite", "snapshots"], queryFn: () => api.get<Snapshot[]>("/backups/offsite/snapshots"), retry: false });
  const fail = (e: unknown) => toast("danger", e instanceof ApiError ? e.message : t("err.generic"));
  const started = () => {
    toast("ok", t("host.started"));
    void qc.invalidateQueries({ queryKey: ["jobs"] });
    void qc.invalidateQueries({ queryKey: ["offsite", "snapshots"] });
  };
  const run = useMutation({ mutationFn: () => api.post<Accepted>("/backups/offsite/run"), onSuccess: started, onError: fail });
  const check = useMutation({ mutationFn: () => api.post<Accepted>("/backups/offsite/check"), onSuccess: started, onError: fail });
  const restore = useMutation({ mutationFn: (snapshot: string) => api.post<Accepted>("/backups/offsite/restore", { snapshot, site_id: choice.id }), onSuccess: started, onError: fail });
  const drop = useMutation({ mutationFn: () => api.request("DELETE", "/backups/offsite"), onSuccess: () => void qc.invalidateQueries({ queryKey: ["offsite"] }), onError: fail });

  return (
    <div className="space-y-5">
      <div className="flex flex-wrap items-center gap-x-4 gap-y-2 text-[13px]">
        <Mono>{describe(config.repo)}</Mono>
        <Badge tone="ok">{config.schedule_hour === null ? t("off.manual") : t("off.daily", { h: String(config.schedule_hour).padStart(2, "0") })}</Badge>
        <span className="text-muted">{t("off.keep", { d: config.keep_daily, w: config.keep_weekly, m: config.keep_monthly })}</span>
      </div>
      <div className="flex flex-wrap items-center gap-2">
        {can(me, "backups", "write") && (
          <Button variant="primary" loading={run.isPending} onClick={() => run.mutate()}>
            {t("off.run")}
          </Button>
        )}
        {manage && (
          <>
            <Button loading={check.isPending} onClick={() => check.mutate()}>
              {t("off.check")}
            </Button>
            <ConfirmButton variant="ghost" armedLabel={` — ${t("host.sure")}`} onConfirm={() => drop.mutate()}>
              {t("off.disconnect")}
            </ConfirmButton>
          </>
        )}
      </div>

      <div>
        <div className="mb-2 flex flex-wrap items-center justify-between gap-3">
          <h3 className="text-[13px] font-medium">{t("off.snapshots")}</h3>
          {manage && <SiteSelect list={choice.list} value={choice.id} onChange={choice.setId} />}
        </div>
        {snaps.isLoading ? (
          <ListSkeleton />
        ) : snaps.isError ? (
          <p className="text-[13px] text-danger">{snaps.error instanceof ApiError ? snaps.error.message : t("err.generic")}</p>
        ) : !snaps.data || snaps.data.length === 0 ? (
          <Empty>{t("off.no_snapshots")}</Empty>
        ) : (
          <ul className="divide-y divide-line">
            {snaps.data.slice(0, 20).map((s) => (
              <li key={s.id} className="flex flex-wrap items-center gap-x-4 gap-y-1 py-2.5 text-[13px]">
                <Mono>{s.id}</Mono>
                <span className="text-muted tabular-nums">{s.time.replace("T", " ").slice(0, 16)}</span>
                <span className="min-w-0 flex-1 truncate text-[12px] text-muted">{s.paths.join(", ")}</span>
                {manage && choice.id && (
                  <ConfirmButton size="sm" variant="ghost" armedLabel={` — ${t("bk.overwrite")}`} onConfirm={() => restore.mutate(s.id)}>
                    {t("bk.restore")}
                  </ConfirmButton>
                )}
              </li>
            ))}
          </ul>
        )}
      </div>
    </div>
  );
}
