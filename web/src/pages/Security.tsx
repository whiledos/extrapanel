import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useState, type FormEvent } from "react";
import { api, ApiError } from "../lib/api";
import { useI18n, type TKey } from "../lib/i18n";
import { can, useMe } from "../lib/session";
import { Badge, Button, Card, ConfirmButton, Dialog, Field, Input, PageHeader, useToast } from "../ui/kit";
import { Empty, ListSkeleton, SiteSelect, useSiteChoice } from "../ui/host";

interface Firewall {
  active: boolean;
  rules: string[];
}

/** `[ 3] 80/tcp   ALLOW IN   Anywhere` into its number and the readable rest. */
function parseRule(line: string): { number: number; text: string } | null {
  const m = /^\[\s*(\d+)\]\s*(.*)$/.exec(line);
  return m ? { number: Number(m[1]), text: (m[2] ?? "").replace(/\s{2,}/g, "  ·  ") } : null;
}

export function Security() {
  const { t } = useI18n();
  const { data: me } = useMe();
  const qc = useQueryClient();
  const toast = useToast();
  const manage = can(me, "security", "manage");
  const { data, isLoading, error } = useQuery({ queryKey: ["firewall"], queryFn: () => api.get<Firewall>("/firewall"), retry: false });
  const [action, setAction] = useState<"allow" | "deny">("allow");
  const [port, setPort] = useState("");
  const [proto, setProto] = useState<"tcp" | "udp">("tcp");
  const [from, setFrom] = useState("");
  const [adding, setAdding] = useState(false);

  const done = (r: Firewall) => qc.setQueryData(["firewall"], r);
  const fail = (e: unknown) => toast("danger", e instanceof ApiError ? e.message : t("err.generic"));
  const toggle = useMutation({ mutationFn: (on: boolean) => api.post<Firewall>(on ? "/firewall/enable" : "/firewall/disable"), onSuccess: done, onError: fail });
  const add = useMutation({
    mutationFn: () => api.post<Firewall>("/firewall/rules", { action, port: Number(port), proto, from: from || undefined }),
    onSuccess: (r) => {
      done(r);
      setPort("");
      setFrom("");
      setAdding(false);
    },
    onError: fail,
  });
  const remove = useMutation({ mutationFn: (n: number) => api.request<Firewall>("DELETE", `/firewall/rules/${n}`), onSuccess: done, onError: fail });

  function submit(e: FormEvent) {
    e.preventDefault();
    add.mutate();
  }

  return (
    <div>
      <PageHeader
        title={t("nav.security")}
        description={t("fw.desc")}
        actions={
          data &&
          manage &&
          (data.active ? (
            <ConfirmButton variant="secondary" armedLabel={` — ${t("host.sure")}`} onConfirm={() => toggle.mutate(false)}>
              {t("fw.disable")}
            </ConfirmButton>
          ) : (
            <Button variant="primary" loading={toggle.isPending} onClick={() => toggle.mutate(true)}>
              {t("fw.enable")}
            </Button>
          ))
        }
      />
      <div className="mb-5 grid gap-5 lg:grid-cols-2">
        <Audit />
        <Fail2ban manage={manage} />
      </div>
      <div className="mb-5">
        <MalwareScan manage={manage} />
      </div>
      <div>
        <Card
          action={manage && <Button variant="primary" size="sm" onClick={() => setAdding(true)}>+ {t("fw.add")}</Button>}
          title={
            <span className="flex items-center gap-2">
              {t("fw.title")}
              {data && <Badge tone={data.active ? "ok" : "warn"}>{data.active ? t("fw.active") : t("fw.inactive")}</Badge>}
            </span>
          }
        >
          {isLoading ? (
            <ListSkeleton />
          ) : error ? (
            <Empty>{error instanceof ApiError ? error.message : t("err.generic")}</Empty>
          ) : !data || data.rules.length === 0 ? (
            <Empty>{t("fw.empty")}</Empty>
          ) : (
            <ul className="divide-y divide-line">
              {data.rules.map(parseRule).flatMap((r) =>
                r
                  ? [
                      <li key={r.number} className="flex items-center gap-3 py-2.5">
                        <span className="w-6 text-right font-mono text-[12px] text-muted tabular-nums">{r.number}</span>
                        <span className="min-w-0 flex-1 truncate font-mono text-[13px]">{r.text}</span>
                        {manage && (
                          <ConfirmButton size="sm" variant="ghost" armedLabel={` — ${t("host.sure")}`} onConfirm={() => remove.mutate(r.number)}>
                            {t("host.delete")}
                          </ConfirmButton>
                        )}
                      </li>,
                    ]
                  : [],
              )}
            </ul>
          )}
          {data && !data.active && manage && <p className="mt-4 text-[12px] text-muted">{t("fw.enable_hint")}</p>}
        </Card>

        <Dialog open={adding} onClose={() => setAdding(false)} title={t("fw.add")}>
            <form onSubmit={submit} className="space-y-4">
              <div className="grid grid-cols-2 gap-3">
                <Field label={t("fw.action")}>
                  {(id) => (
                    <select id={id} value={action} onChange={(e) => setAction(e.target.value as typeof action)} className="h-8 w-full rounded-md border border-line bg-raised px-2 text-[13px]">
                      <option value="allow">{t("fw.allow")}</option>
                      <option value="deny">{t("fw.deny")}</option>
                    </select>
                  )}
                </Field>
                <Field label={t("fw.proto")}>
                  {(id) => (
                    <select id={id} value={proto} onChange={(e) => setProto(e.target.value as typeof proto)} className="h-8 w-full rounded-md border border-line bg-raised px-2 text-[13px]">
                      <option value="tcp">TCP</option>
                      <option value="udp">UDP</option>
                    </select>
                  )}
                </Field>
              </div>
              <Field label={t("fw.port")}>
                {(id) => <Input id={id} value={port} onChange={(e) => setPort(e.target.value.replace(/\D/g, ""))} inputMode="numeric" className="font-mono" required />}
              </Field>
              <Field label={t("fw.from")} optional={t("common.optional")}>
                {(id) => <Input id={id} value={from} onChange={(e) => setFrom(e.target.value)} placeholder="203.0.113.0/24" className="font-mono" />}
              </Field>
              <Button type="submit" variant="primary" loading={add.isPending}>
                {t("fw.add")}
              </Button>
            </form>
        </Dialog>
      </div>
    </div>
  );
}

interface Check {
  id: string;
  status: "ok" | "warn" | "fail" | "info";
  detail: string;
}

const CHECK_TONE = { ok: "ok", warn: "warn", fail: "danger", info: "neutral" } as const;

function Audit() {
  const { t } = useI18n();
  const { data, isLoading, error } = useQuery({ queryKey: ["audit-checks"], queryFn: () => api.get<Check[]>("/security/audit"), retry: false });
  const problems = (data ?? []).filter((c) => c.status === "warn" || c.status === "fail").length;
  return (
    <Card title={<span className="flex items-center gap-2">{t("sec.audit")}{data && <Badge tone={problems ? "warn" : "ok"}>{problems ? t("sec.problems", { n: problems }) : t("sec.all_good")}</Badge>}</span>}>
      {isLoading ? (
        <ListSkeleton />
      ) : error ? (
        <Empty>{error instanceof ApiError ? error.message : t("err.generic")}</Empty>
      ) : (
        <ul className="divide-y divide-line">
          {(data ?? []).map((c) => (
            <li key={c.id} className="flex items-start gap-3 py-2.5">
              <Badge tone={CHECK_TONE[c.status]} className="mt-0.5 w-12 justify-center">
                {c.status}
              </Badge>
              <div className="min-w-0">
                <div className="text-[14px] font-medium">{t(`sec.check.${c.id}` as TKey)}</div>
                <div className="text-[12px] text-muted">{c.detail}</div>
              </div>
            </li>
          ))}
        </ul>
      )}
    </Card>
  );
}

interface F2b {
  running: boolean;
  jails: { name: string; currently_banned: number; total_banned: number; banned_ips: string[] }[];
}

function Fail2ban({ manage }: { manage: boolean }) {
  const { t } = useI18n();
  const qc = useQueryClient();
  const toast = useToast();
  const { data, isLoading, error } = useQuery({ queryKey: ["fail2ban"], queryFn: () => api.get<F2b>("/security/fail2ban"), retry: false });
  const unban = useMutation({
    mutationFn: (ip: string) => api.post("/security/fail2ban/unban", { ip }),
    onSuccess: () => void qc.invalidateQueries({ queryKey: ["fail2ban"] }),
    onError: (e) => toast("danger", e instanceof ApiError ? e.message : t("err.generic")),
  });
  return (
    <Card title={<span className="flex items-center gap-2">fail2ban{data && <Badge tone={data.running ? "ok" : "warn"}>{data.running ? t("fw.active") : t("fw.inactive")}</Badge>}</span>}>
      {isLoading ? (
        <ListSkeleton />
      ) : error ? (
        <Empty>{error instanceof ApiError ? error.message : t("err.generic")}</Empty>
      ) : !data?.running ? (
        <Empty>{t("sec.f2b_off")}</Empty>
      ) : data.jails.length === 0 ? (
        <Empty>{t("sec.f2b_none")}</Empty>
      ) : (
        <ul className="divide-y divide-line">
          {data.jails.map((j) => (
            <li key={j.name} className="py-3">
              <div className="flex items-baseline justify-between">
                <span className="font-mono text-[14px] font-semibold">{j.name}</span>
                <span className="text-[12px] text-muted tabular-nums">
                  {t("sec.banned", { now: j.currently_banned, total: j.total_banned })}
                </span>
              </div>
              {j.banned_ips.length > 0 && (
                <div className="mt-2 flex flex-wrap gap-1.5">
                  {j.banned_ips.map((ip) =>
                    manage ? (
                      <ConfirmButton key={ip} size="sm" variant="secondary" armedLabel={` — ${t("sec.unban")}`} onConfirm={() => unban.mutate(ip)}>
                        <span className="font-mono">{ip}</span>
                      </ConfirmButton>
                    ) : (
                      <Badge key={ip}>{ip}</Badge>
                    ),
                  )}
                </div>
              )}
            </li>
          ))}
        </ul>
      )}
    </Card>
  );
}
interface ScanResult {
  engine: string;
  findings: { path: string; signature: string }[];
  truncated: boolean;
}

/** Looks through one site's files for malware and lets the person lock suspicious files away. */
function MalwareScan({ manage }: { manage: boolean }) {
  const { t } = useI18n();
  const toast = useToast();
  const choice = useSiteChoice();
  const [result, setResult] = useState<ScanResult | null>(null);
  const [locked, setLocked] = useState<string[]>([]);
  const fail = (e: unknown) => toast("danger", e instanceof ApiError ? e.message : t("err.generic"));
  const scan = useMutation({
    mutationFn: () => api.post<ScanResult>(`/sites/${choice.id}/scan`),
    onSuccess: (r) => {
      setResult(r);
      setLocked([]);
    },
    onError: fail,
  });
  const lock = useMutation({
    mutationFn: (v: { path: string; restore: boolean }) => api.post(`/sites/${choice.id}/quarantine`, v).then(() => v),
    onSuccess: (v) => setLocked((l) => (v.restore ? l.filter((p) => p !== v.path) : [...l, v.path])),
    onError: fail,
  });
  if (!manage) return null;

  return (
    <Card title={t("scan.title")}>
      <p className="mb-4 max-w-2xl text-[13px] text-muted">{t("scan.desc")}</p>
      <div className="mb-4 flex flex-wrap items-center gap-3">
        <SiteSelect list={choice.list} value={choice.id} onChange={choice.setId} />
        <Button variant="primary" disabled={!choice.id} loading={scan.isPending} onClick={() => scan.mutate()}>
          {t("scan.run")}
        </Button>
        {scan.isPending && <span className="text-[12px] text-muted">{t("scan.wait")}</span>}
      </div>
      {result && (
        <>
          <p className="mb-2 text-[12px] text-muted">{t("scan.engine", { engine: result.engine })}</p>
          {result.findings.length === 0 ? (
            <p className="text-[14px] text-ok">{t("scan.clean")}</p>
          ) : (
            <ul className="divide-y divide-line">
              {result.findings.map((f) => {
                const isLocked = locked.includes(f.path);
                return (
                  <li key={`${f.path}${f.signature}`} className="flex flex-wrap items-center gap-x-4 gap-y-1 py-2.5">
                    <div className="min-w-0 flex-1">
                      <div className="truncate font-mono text-[12px]">{f.path}</div>
                      <div className="text-[12px] text-danger">{f.signature}</div>
                    </div>
                    {isLocked ? (
                      <Button size="sm" variant="ghost" onClick={() => lock.mutate({ path: `${f.path}.xp-quarantine`, restore: true })}>
                        {t("scan.restore")}
                      </Button>
                    ) : (
                      <ConfirmButton size="sm" variant="ghost" armedLabel={` — ${t("host.sure")}`} onConfirm={() => lock.mutate({ path: f.path, restore: false })}>
                        {t("scan.quarantine")}
                      </ConfirmButton>
                    )}
                  </li>
                );
              })}
            </ul>
          )}
          {result.truncated && <p className="mt-2 text-[12px] text-muted">{t("scan.truncated")}</p>}
        </>
      )}
    </Card>
  );
}