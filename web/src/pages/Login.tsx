import { useQueryClient } from "@tanstack/react-query";
import { useState, type FormEvent } from "react";
import { useNavigate } from "react-router";
import { api, ApiError, type Me } from "../lib/api";
import { useI18n } from "../lib/i18n";
import { qk } from "../lib/session";
import { AuthFrame } from "../layout/AuthFrame";
import { Button, Field, Input } from "../ui/kit";

export function Login() {
  const { t } = useI18n();
  const qc = useQueryClient();
  const navigate = useNavigate();
  const [username, setUsername] = useState("");
  const [password, setPassword] = useState("");
  const [code, setCode] = useState("");
  const [needCode, setNeedCode] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  async function submit(e: FormEvent) {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      const me = await api.post<Me>("/auth/login", { username, password, totp: needCode ? code : undefined });
      qc.setQueryData(qk.me, me);
      navigate("/", { replace: true });
    } catch (err) {
      if (err instanceof ApiError && err.code === "totp_required") {
        setNeedCode(true);
      } else if (err instanceof ApiError && err.status === 429) {
        setError(t("auth.locked"));
      } else if (err instanceof ApiError && err.status === 401) {
        setError(t("auth.invalid"));
      } else if (err instanceof ApiError) {
        setError(err.message);
      } else {
        setError(t("err.network"));
      }
    } finally {
      setBusy(false);
    }
  }

  return (
    <AuthFrame title={t("auth.signin_to")}>
      <form onSubmit={(e) => void submit(e)} className="space-y-4">
        <Field label={t("auth.username")}>
          {(id) => <Input id={id} value={username} onChange={(e) => setUsername(e.target.value)} autoComplete="username" autoFocus required disabled={needCode} />}
        </Field>
        <Field label={t("auth.password")}>
          {(id) => <Input id={id} type="password" value={password} onChange={(e) => setPassword(e.target.value)} autoComplete="current-password" required disabled={needCode} />}
        </Field>
        {needCode && (
          <Field label={t("auth.code")} hint={t("auth.code_hint")}>
            {(id) => (
              <Input id={id} value={code} onChange={(e) => setCode(e.target.value.replace(/\D/g, "").slice(0, 6))} inputMode="numeric" autoComplete="one-time-code" autoFocus required className="font-mono tracking-[0.3em]" />
            )}
          </Field>
        )}
        {error && <p role="alert" className="text-xs text-danger">{error}</p>}
        <Button type="submit" variant="primary" className="w-full" loading={busy}>
          {t("auth.submit")}
        </Button>
      </form>
    </AuthFrame>
  );
}
