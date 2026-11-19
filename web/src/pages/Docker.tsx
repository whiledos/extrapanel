import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Play, RotateCw, ScrollText, Square } from "lucide-react";
import { useState } from "react";
import { Link } from "react-router";
import { api, ApiError, type Accepted } from "../lib/api";
import { useI18n } from "../lib/i18n";
import { can, useMe } from "../lib/session";
import { Badge, Button, Card, ConfirmButton, Input, Mono, PageHeader, useToast } from "../ui/kit";
import { ListSkeleton } from "../ui/host";

interface App {
  id: string;
  name: string;
  description: string;
  image: string;
  container: { state: string; status: string; host_port: number | null } | null;
}
interface AppList {
  available: boolean;
  apps: App[];
}

export function Docker() {
  const { t } = useI18n();
  const { data: me } = useMe();
  const qc = useQueryClient();
  const toast = useToast();
  const manage = can(me, "docker", "manage");
  const write = can(me, "docker", "write");
  const { data, isLoading, error } = useQuery({ queryKey: ["docker"], queryFn: () => api.get<AppList>("/docker/apps"), refetchInterval: 10_000, retry: false });
  const [domains, setDomains] = useState<Record<string, string>>({});
  const [logs, setLogs] = useState<{ app: string; text: string } | null>(null);

  const fail = (e: unknown) => toast("danger", e instanceof ApiError ? e.message : t("err.generic"));
  const refresh = () => {
    void qc.invalidateQueries({ queryKey: ["docker"] });
    void qc.invalidateQueries({ queryKey: ["jobs"] });
    void qc.invalidateQueries({ queryKey: ["sites"] });
  };
  const install = useMutation({
    mutationFn: (id: string) => api.post<Accepted>(`/docker/apps/${id}/install`, { domain: domains[id]?.trim() || undefined }),
    onSuccess: () => {
      toast("ok", t("host.started"));
      refresh();
    },
    onError: fail,
  });
  const control = useMutation({ mutationFn: (v: { id: string; action: string }) => api.post(`/docker/apps/${v.id}/${v.action}`), onSuccess: refresh, onError: fail });
  const remove = useMutation({ mutationFn: (id: string) => api.request("DELETE", `/docker/apps/${id}?purge=false`), onSuccess: refresh, onError: fail });
  const showLogs = useMutation({
    mutationFn: (id: string) => api.get<{ text: string }>(`/docker/apps/${id}/logs?lines=200`).then((r) => ({ app: id, text: r.text })),
    onSuccess: setLogs,
    onError: fail,
  });

  return (
    <div>
      <PageHeader title={t("nav.docker")} />
      {isLoading ? (
        <ListSkeleton />
      ) : error ? (
        <p className="text-[14px] text-muted">{error instanceof ApiError ? error.message : t("err.generic")}</p>
      ) : (
        <>
          {!data?.available && (
            <div className="mb-6 rounded-xl border border-warn/40 bg-warn/10 p-4 text-[14px]">
              {t("dk.missing")}{" "}
              <Link to="/settings?tab=software" className="font-semibold underline underline-offset-4">
                {t("settings.software")}
              </Link>
            </div>
          )}
          <Card>
          <ul className="divide-y divide-line">
            {(data?.apps ?? []).map((a) => (
              <li key={a.id} className="py-4 first:pt-1 last:pb-1">
                <div className="flex flex-wrap items-center gap-x-4 gap-y-2">
                  <div className="min-w-0 flex-1">
                    <div className="flex items-center gap-2">
                      <span className="text-[18px] font-semibold tracking-[-0.02em]">{a.name}</span>
                      {a.container && <Badge tone={a.container.state === "running" ? "ok" : "warn"}>{a.container.state}</Badge>}
                    </div>
                    <p className="text-[14px] text-fg/80">{a.description}</p>
                    <Mono className="text-[12px] text-muted">{a.image}</Mono>
                    {a.container?.host_port && <span className="ml-3 text-[12px] text-muted">127.0.0.1:{a.container.host_port}</span>}
                  </div>
                  {a.container ? (
                    <div className="flex gap-1">
                      {write && (
                        <>
                          {a.container.state === "running" ? (
                            <Button size="sm" variant="ghost" onClick={() => control.mutate({ id: a.id, action: "stop" })} aria-label={t("dk.stop")}>
                              <Square className="size-3.5" />
                            </Button>
                          ) : (
                            <Button size="sm" variant="ghost" onClick={() => control.mutate({ id: a.id, action: "start" })} aria-label={t("dk.start")}>
                              <Play className="size-3.5" />
                            </Button>
                          )}
                          <Button size="sm" variant="ghost" onClick={() => control.mutate({ id: a.id, action: "restart" })} aria-label={t("dk.restart")}>
                            <RotateCw className="size-3.5" />
                          </Button>
                        </>
                      )}
                      <Button size="sm" variant="ghost" onClick={() => showLogs.mutate(a.id)} aria-label={t("dk.logs")}>
                        <ScrollText className="size-3.5" />
                      </Button>
                      {manage && (
                        <ConfirmButton size="sm" variant="ghost" armedLabel={` — ${t("host.sure")}`} onConfirm={() => remove.mutate(a.id)}>
                          {t("host.delete")}
                        </ConfirmButton>
                      )}
                    </div>
                  ) : (
                    manage &&
                    data?.available && (
                      <form
                        className="flex items-center gap-2"
                        onSubmit={(e) => {
                          e.preventDefault();
                          install.mutate(a.id);
                        }}
                      >
                        <Input value={domains[a.id] ?? ""} onChange={(e) => setDomains({ ...domains, [a.id]: e.target.value })} placeholder={t("dk.domain")} aria-label={t("dk.domain")} className="w-48 font-mono" />
                        <Button type="submit" variant="primary" size="sm" loading={install.isPending && install.variables === a.id}>
                          {t("stack.install")}
                        </Button>
                      </form>
                    )
                  )}
                </div>
                {logs?.app === a.id && (
                  <pre className="mt-3 max-h-72 overflow-auto rounded-lg border border-line bg-bg p-3 font-mono text-[12px] leading-5">{logs.text.trim() || t("logs.empty")}</pre>
                )}
              </li>
            ))}
          </ul>
          </Card>
        </>
      )}
    </div>
  );
}
