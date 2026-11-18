import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Rocket, Undo2 } from "lucide-react";
import { useEffect, useState } from "react";
import { useNavigate } from "react-router";
import { api, ApiError, type Accepted } from "../lib/api";
import { formatTime } from "../lib/format";
import { useI18n } from "../lib/i18n";
import { can, useMe } from "../lib/session";
import { Badge, Button, Card, ConfirmButton, Field, Input, Mono, PageHeader, useToast } from "../ui/kit";
import { Empty, ListSkeleton, SiteSelect, useSiteChoice } from "../ui/host";

interface DeployState {
  config: { repo_url: string; branch: string; build: string[] } | null;
  history: { id: string; sha_before: string | null; sha_after: string | null; state: string; created_at: number }[];
  app_dir: string;
}

const TONE: Record<string, "ok" | "warn" | "danger" | "accent"> = { succeeded: "ok", running: "accent", rolled_back: "warn", failed: "danger" };

export function Deployments() {
  const { t, locale } = useI18n();
  const { data: me } = useMe();
  const qc = useQueryClient();
  const toast = useToast();
  const navigate = useNavigate();
  const choice = useSiteChoice();
  const manage = can(me, "deployments", "manage");
  const write = can(me, "deployments", "write");
  const { data, isLoading } = useQuery({
    queryKey: ["deploy", choice.id],
    queryFn: () => api.get<DeployState>(`/sites/${choice.id}/deploy`),
    enabled: choice.id !== null,
    refetchInterval: (q) => (q.state.data?.history.some((h) => h.state === "running") ? 3000 : false),
  });
  const [repo, setRepo] = useState("");
  const [branch, setBranch] = useState("main");
  const [build, setBuild] = useState("");
  const [key, setKey] = useState<string | null>(null);
  const [staging, setStaging] = useState("");
  useEffect(() => {
    setRepo(data?.config?.repo_url ?? "");
    setBranch(data?.config?.branch ?? "main");
    setBuild((data?.config?.build ?? []).join("\n"));
  }, [data?.config]);

  const fail = (e: unknown) => toast("danger", e instanceof ApiError ? e.message : t("err.generic"));
  const refresh = () => {
    void qc.invalidateQueries({ queryKey: ["deploy", choice.id] });
    void qc.invalidateQueries({ queryKey: ["jobs"] });
  };
  const save = useMutation({
    mutationFn: () => api.put(`/sites/${choice.id}/deploy`, { repo_url: repo.trim(), branch: branch.trim(), build: build.split("\n") }),
    onSuccess: () => {
      toast("ok", t("host.saved"));
      refresh();
    },
    onError: fail,
  });
  const run = useMutation({
    mutationFn: (path: "run" | "rollback") => api.post<Accepted>(`/sites/${choice.id}/deploy/${path}`),
    onSuccess: () => {
      toast("ok", t("host.started"));
      refresh();
    },
    onError: fail,
  });
  const getKey = useMutation({ mutationFn: () => api.post<{ public_key: string }>(`/sites/${choice.id}/deploy/key`), onSuccess: (r) => setKey(r.public_key), onError: fail });
  const copy = useMutation({
    mutationFn: () => api.post<{ site_id: string }>(`/sites/${choice.id}/staging`, { domain: staging.trim() }),
    onSuccess: (r) => navigate(`/sites/${r.site_id}`),
    onError: fail,
  });

  return (
    <div>
      <PageHeader title={t("nav.deployments")} description={t("dep.desc")} />
      <div className="mb-8">
        <SiteSelect list={choice.list} value={choice.id} onChange={choice.setId} />
      </div>
      {isLoading ? (
        <ListSkeleton />
      ) : (
        <div className="grid gap-x-14 gap-y-10 lg:grid-cols-2">
          <div className="space-y-10">
            <Card title={t("dep.repo")}>
              <div className="space-y-4">
                <Field label={t("dep.url")} hint={t("dep.url_hint")}>{(id) => <Input id={id} value={repo} onChange={(e) => setRepo(e.target.value)} className="font-mono" placeholder="https://github.com/me/app.git" disabled={!manage} />}</Field>
                <Field label={t("dep.branch")}>{(id) => <Input id={id} value={branch} onChange={(e) => setBranch(e.target.value)} className="font-mono" disabled={!manage} />}</Field>
                <Field label={t("dep.build")} hint={t("dep.build_hint")}>
                  {(id) => (
                    <textarea id={id} value={build} onChange={(e) => setBuild(e.target.value)} rows={4} spellCheck={false} disabled={!manage} placeholder={"npm ci\nnpm run build"} className="w-full rounded-md border border-line bg-raised p-2 font-mono text-[12px] focus:border-fg focus:outline-none focus:ring-2 focus:ring-accent" />
                  )}
                </Field>
                {manage && (
                  <div className="flex flex-wrap gap-2">
                    <Button variant="secondary" loading={save.isPending} disabled={!repo.trim()} onClick={() => save.mutate()}>
                      {t("host.save")}
                    </Button>
                    <Button variant="ghost" loading={getKey.isPending} onClick={() => getKey.mutate()}>
                      {t("dep.key")}
                    </Button>
                  </div>
                )}
                {key && (
                  <div>
                    <p className="mb-1 text-[12px] text-muted">{t("dep.key_hint")}</p>
                    <Mono className="block break-all border border-line bg-surface p-2 text-[11px]">{key}</Mono>
                  </div>
                )}
              </div>
            </Card>

            {can(me, "sites", "write") && (
              <Card title={t("dep.staging")}>
                <p className="mb-3 text-[13px] text-muted">{t("dep.staging_hint")}</p>
                <form
                  className="flex gap-2"
                  onSubmit={(e) => {
                    e.preventDefault();
                    if (staging.trim()) copy.mutate();
                  }}
                >
                  <Input value={staging} onChange={(e) => setStaging(e.target.value)} placeholder="staging.example.com" className="font-mono" aria-label={t("dep.staging")} />
                  <Button type="submit" variant="secondary" loading={copy.isPending} disabled={!staging.trim()}>
                    {t("dep.copy")}
                  </Button>
                </form>
              </Card>
            )}
          </div>

          <Card
            title={t("dep.history")}
            action={
              write && (
                <div className="flex gap-1">
                  <Button size="sm" variant="primary" disabled={!data?.config} loading={run.isPending && run.variables === "run"} onClick={() => run.mutate("run")}>
                    <Rocket className="size-3.5" />
                    {t("dep.run")}
                  </Button>
                  {manage && (
                    <ConfirmButton size="sm" variant="ghost" armedLabel={` — ${t("host.sure")}`} onConfirm={() => run.mutate("rollback")}>
                      <Undo2 className="size-3.5" />
                      {t("dep.rollback")}
                    </ConfirmButton>
                  )}
                </div>
              )
            }
          >
            {!data || data.history.length === 0 ? (
              <Empty>{t("dep.empty")}</Empty>
            ) : (
              <ul className="divide-y divide-line">
                {data.history.map((h) => (
                  <li key={h.id} className="flex items-center gap-3 py-2.5">
                    <Badge tone={TONE[h.state] ?? "neutral"}>{t(`dep.state.${h.state}` as never)}</Badge>
                    <Mono className="flex-1 text-[12px]">
                      {h.sha_before ? `${h.sha_before.slice(0, 7)} → ` : ""}
                      {h.sha_after?.slice(0, 7) ?? "…"}
                    </Mono>
                    <span className="text-[12px] text-muted tabular-nums">{formatTime(h.created_at, locale)}</span>
                  </li>
                ))}
              </ul>
            )}
          </Card>
        </div>
      )}
    </div>
  );
}
