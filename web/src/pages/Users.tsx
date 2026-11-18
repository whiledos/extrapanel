import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { KeyRound, Plus, Power, ShieldCheck, Trash2 } from "lucide-react";
import { useState, type FormEvent } from "react";
import { api, ApiError, canAssign, ROLES, SIMPLE_ROLES, type UserRow } from "../lib/api";
import { formatTime } from "../lib/format";
import { useI18n, type TKey } from "../lib/i18n";
import { can, qk, useMe } from "../lib/session";
import { Badge, Button, Card, ConfirmButton, Field, Input, PageHeader, Skeleton, useToast } from "../ui/kit";

export function Users() {
  const { t, locale } = useI18n();
  const { data: me } = useMe();
  const qc = useQueryClient();
  const toast = useToast();
  const [adding, setAdding] = useState(false);
  const { data, isLoading } = useQuery({ queryKey: ["users"], queryFn: () => api.get<UserRow[]>("/users") });

  const mode = me?.user_mode ?? "simple";
  const actor = me?.user.role ?? "";
  const writable = can(me, "users", "write");
  const roleOptions = ROLES.filter((r) => canAssign(actor, r) && (mode === "full" || SIMPLE_ROLES.includes(r)));

  const refresh = () => void qc.invalidateQueries({ queryKey: ["users"] });
  const fail = (e: unknown) => toast("danger", e instanceof ApiError ? e.message : t("err.generic"));
  const patch = useMutation({
    mutationFn: ({ id, body }: { id: string; body: object }) => api.request<UserRow>("PATCH", `/users/${id}`, body),
    onSuccess: refresh,
    onError: fail,
  });
  const setMode = useMutation({
    mutationFn: (m: string) => api.put("/settings/user-mode", { mode: m }),
    onSuccess: () => void qc.invalidateQueries({ queryKey: qk.me }),
    onError: fail,
  });

  return (
    <div>
      <PageHeader
        title={t("users.title")}
        actions={
          writable && (
            <Button variant="primary" onClick={() => setAdding((v) => !v)} aria-expanded={adding}>
              <Plus className="size-4" />
              {t("users.add")}
            </Button>
          )
        }
      />

      {can(me, "settings", "manage") && (
        <div className="mb-5 flex flex-wrap items-center gap-3 text-[13px]" role="radiogroup" aria-label={t("users.mode")}>
          <span className="text-muted">{t("users.mode")}</span>
          {(["simple", "full"] as const).map((m) => (
            <button
              key={m}
              type="button"
              role="radio"
              aria-checked={mode === m}
              disabled={setMode.isPending}
              onClick={() => mode !== m && setMode.mutate(m)}
              className={`rounded-md border px-2.5 py-1 ${mode === m ? "border-accent bg-accent/10 text-fg" : "border-line text-muted hover:bg-hover hover:text-fg"}`}
            >
              {t(`mode.${m}` as TKey)}
            </button>
          ))}
          <span className="text-xs text-muted">{t(mode === "full" ? "users.mode_full" : "users.mode_simple")}</span>
        </div>
      )}

      {adding && writable && (
        <AddUser
          roles={roleOptions}
          onDone={() => {
            setAdding(false);
            refresh();
          }}
        />
      )}

      {isLoading ? (
        <div className="space-y-2">
          {[0, 1, 2].map((i) => (
            <Skeleton key={i} className="h-12" />
          ))}
        </div>
      ) : (
        <div className="overflow-x-auto rounded-lg border border-line bg-surface">
          <table className="w-full text-[13px]">
            <thead>
              <tr className="border-b border-line text-left text-xs text-muted">
                <th className="px-4 py-2 font-medium">{t("users.col.user")}</th>
                <th className="px-3 py-2 font-medium">{t("users.col.role")}</th>
                <th className="hidden px-3 py-2 font-medium md:table-cell">{t("users.col.last")}</th>
                <th className="px-4 py-2" />
              </tr>
            </thead>
            <tbody className="divide-y divide-line">
              {data?.map((u) => (
                <UserLine
                  key={u.id}
                  user={u}
                  self={u.id === me?.user.id}
                  manage={writable && u.id !== me?.user.id && canAssign(actor, u.role)}
                  canDelete={can(me, "users", "manage")}
                  roleOptions={roleOptions}
                  last={u.last_login_at ? formatTime(u.last_login_at, locale) : t("users.never")}
                  onPatch={(body) => patch.mutate({ id: u.id, body })}
                  onDeleted={refresh}
                  onError={fail}
                />
              ))}
            </tbody>
          </table>
        </div>
      )}
      <p className="mt-3 text-xs text-muted">{t("users.role_note")}</p>
    </div>
  );
}

function UserLine({
  user,
  self,
  manage,
  canDelete,
  roleOptions,
  last,
  onPatch,
  onDeleted,
  onError,
}: {
  user: UserRow;
  self: boolean;
  manage: boolean;
  canDelete: boolean;
  roleOptions: readonly string[];
  last: string;
  onPatch: (body: object) => void;
  onDeleted: () => void;
  onError: (e: unknown) => void;
}) {
  const { t } = useI18n();
  const [resetting, setResetting] = useState(false);
  const [pw, setPw] = useState("");
  const del = useMutation({ mutationFn: () => api.request("DELETE", `/users/${user.id}`), onSuccess: onDeleted, onError });
  // the role of an account stays selectable even if the current mode would not offer it
  const options = roleOptions.includes(user.role) ? roleOptions : [user.role, ...roleOptions];

  return (
    <>
      <tr className={user.disabled ? "opacity-60" : undefined}>
        <td className="px-4 py-2.5">
          <div className="flex items-center gap-2">
            <span className="font-medium">{user.username}</span>
            {self && <Badge tone="accent">{t("users.you")}</Badge>}
            {user.disabled && <Badge>{t("users.disabled")}</Badge>}
            {user.totp_enabled && <ShieldCheck className="size-3.5 text-ok" aria-label="2FA" />}
          </div>
          {user.email && <div className="text-xs text-muted">{user.email}</div>}
        </td>
        <td className="px-3">
          {manage ? (
            <select
              aria-label={`${t("users.col.role")}: ${user.username}`}
              value={user.role}
              onChange={(e) => onPatch({ role: e.target.value })}
              className="h-8 rounded-md border border-line bg-surface px-1.5 text-[13px]"
            >
              {options.map((r) => (
                <option key={r} value={r}>
                  {t(`role.${r}` as TKey)}
                </option>
              ))}
            </select>
          ) : (
            t(`role.${user.role}` as TKey)
          )}
        </td>
        <td className="hidden px-3 text-xs text-muted md:table-cell">{last}</td>
        <td className="px-4 text-right">
          {manage && (
            <div className="inline-flex items-center gap-1">
              <Button size="sm" variant="ghost" onClick={() => setResetting((v) => !v)} aria-expanded={resetting} aria-label={`${t("users.reset")}: ${user.username}`} title={t("users.reset")}>
                <KeyRound className="size-3.5" />
              </Button>
              <Button size="sm" variant="ghost" onClick={() => onPatch({ disabled: !user.disabled })} aria-label={`${t(user.disabled ? "users.enable" : "users.disable")}: ${user.username}`} title={t(user.disabled ? "users.enable" : "users.disable")}>
                <Power className="size-3.5" />
              </Button>
              {canDelete && (
                <ConfirmButton size="sm" loading={del.isPending} aria-label={`${t("users.delete")}: ${user.username}`} title={t("users.delete")} onConfirm={() => del.mutate()} armedLabel={t("users.delete_confirm")}>
                  <Trash2 className="size-3.5" />
                </ConfirmButton>
              )}
            </div>
          )}
        </td>
      </tr>
      {resetting && manage && (
        <tr>
          <td colSpan={4} className="bg-bg px-4 py-3">
            <form
              className="flex max-w-md items-end gap-2"
              onSubmit={(e) => {
                e.preventDefault();
                onPatch({ password: pw });
                setPw("");
                setResetting(false);
              }}
            >
              <div className="flex-1">
                <Field label={t("users.new_password")}>{(id) => <Input id={id} type="password" value={pw} onChange={(e) => setPw(e.target.value)} autoComplete="new-password" autoFocus />}</Field>
              </div>
              <Button type="submit" variant="primary" disabled={pw.length < 10}>
                {t("common.save")}
              </Button>
            </form>
          </td>
        </tr>
      )}
    </>
  );
}

function AddUser({ roles, onDone }: { roles: readonly string[]; onDone: () => void }) {
  const { t } = useI18n();
  const [username, setUsername] = useState("");
  const [email, setEmail] = useState("");
  const [password, setPassword] = useState("");
  const [role, setRole] = useState(roles[roles.length - 1] ?? "site_manager");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  async function submit(e: FormEvent) {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      await api.post("/users", { username, email: email || undefined, password, role });
      onDone();
    } catch (err) {
      setError(err instanceof ApiError ? err.message : t("err.network"));
    } finally {
      setBusy(false);
    }
  }

  return (
    <Card className="xp-rise mb-5">
      <form onSubmit={(e) => void submit(e)} className="grid gap-4 sm:grid-cols-2">
        <Field label={t("users.username")}>{(id) => <Input id={id} value={username} onChange={(e) => setUsername(e.target.value)} autoComplete="off" autoFocus required />}</Field>
        <Field label={t("users.email")} optional={t("common.optional")}>{(id) => <Input id={id} type="email" value={email} onChange={(e) => setEmail(e.target.value)} autoComplete="off" />}</Field>
        <Field label={t("users.password")} hint={t("setup.account.short")}>{(id) => <Input id={id} type="password" value={password} onChange={(e) => setPassword(e.target.value)} autoComplete="new-password" required minLength={10} />}</Field>
        <Field label={t("users.col.role")}>
          {(id) => (
            <select id={id} value={role} onChange={(e) => setRole(e.target.value)} className="h-8 w-full rounded-md border border-line bg-surface px-2 text-[13px]">
              {roles.map((r) => (
                <option key={r} value={r}>
                  {t(`role.${r}` as TKey)}
                </option>
              ))}
            </select>
          )}
        </Field>
        {error && (
          <p role="alert" className="text-xs text-danger sm:col-span-2">
            {error}
          </p>
        )}
        <div className="flex justify-end sm:col-span-2">
          <Button type="submit" variant="primary" loading={busy}>
            {t("users.create")}
          </Button>
        </div>
      </form>
    </Card>
  );
}
