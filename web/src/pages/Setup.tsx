import { useQueryClient } from "@tanstack/react-query";
import { Check } from "lucide-react";
import clsx from "clsx";
import { useEffect, useState } from "react";
import { useNavigate } from "react-router";
import { api, ApiError, type Me, type TotpBegin, type UserMode } from "../lib/api";
import { LOCALES, useI18n, type Locale } from "../lib/i18n";
import { qk } from "../lib/session";
import { AuthFrame } from "../layout/AuthFrame";
import { Button, ChoiceCard, Field, Input, Mono } from "../ui/kit";

const STEPS = ["setup.step.language", "setup.step.account", "setup.step.2fa", "setup.step.mode", "setup.step.review"] as const;
const USERNAME = /^[A-Za-z0-9][A-Za-z0-9._-]{2,31}$/;

type TokenState = { kind: "none" } | { kind: "checking"; token: string } | { kind: "ok"; token: string } | { kind: "invalid" };

function qrDataUri(svg: string): string {
  return `data:image/svg+xml;base64,${btoa(unescape(encodeURIComponent(svg)))}`;
}

export function Setup() {
  const { t, locale, setLocale } = useI18n();
  const qc = useQueryClient();
  const navigate = useNavigate();

  const [tokenState, setTokenState] = useState<TokenState>(() => {
    const token = new URLSearchParams(location.search).get("token");
    return token ? { kind: "checking", token } : { kind: "none" };
  });
  const [pasted, setPasted] = useState("");

  // The token must not linger in the address bar, history or screenshots.
  useEffect(() => {
    if (location.search.includes("token=")) history.replaceState(null, "", "/setup");
  }, []);

  useEffect(() => {
    if (tokenState.kind !== "checking") return;
    const { token } = tokenState;
    api
      .post("/setup/verify", { token })
      .then(() => setTokenState({ kind: "ok", token }))
      .catch(() => setTokenState({ kind: "invalid" }));
  }, [tokenState]);

  const [step, setStep] = useState(0);
  const [username, setUsername] = useState("admin");
  const [email, setEmail] = useState("");
  const [password, setPassword] = useState("");
  const [confirm, setConfirm] = useState("");
  const [mode, setMode] = useState<UserMode>("simple");
  const [totp, setTotp] = useState<{ begin: TotpBegin; code: string; verified: boolean } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const token = tokenState.kind === "ok" ? tokenState.token : "";

  const usernameOk = USERNAME.test(username);
  const passwordOk = password.length >= 10;
  const matches = password === confirm;
  const accountOk = usernameOk && passwordOk && matches;

  async function startTotp() {
    setBusy(true);
    setError(null);
    try {
      const begin = await api.post<TotpBegin>("/setup/totp", { token, username });
      setTotp({ begin, code: "", verified: false });
    } catch (e) {
      setError(e instanceof ApiError ? e.message : t("err.network"));
    } finally {
      setBusy(false);
    }
  }

  async function verifyTotp() {
    if (!totp) return;
    setBusy(true);
    setError(null);
    try {
      await api.post("/setup/totp/check", { token, sealed: totp.begin.sealed, code: totp.code });
      setTotp({ ...totp, verified: true });
    } catch (e) {
      setError(e instanceof ApiError && e.status === 400 ? t("setup.2fa.wrong") : e instanceof ApiError ? e.message : t("err.network"));
    } finally {
      setBusy(false);
    }
  }

  async function finish() {
    setBusy(true);
    setError(null);
    try {
      const me = await api.post<Me>("/setup/complete", {
        token,
        language: locale,
        username,
        email: email.trim() || undefined,
        password,
        mode,
        totp: totp?.verified ? { sealed: totp.begin.sealed, code: totp.code } : undefined,
      });
      qc.setQueryData(qk.me, me);
      qc.setQueryData(qk.setup, { setup_required: false });
      navigate("/", { replace: true });
    } catch (e) {
      setError(e instanceof ApiError ? e.message : t("err.network"));
    } finally {
      setBusy(false);
    }
  }

  // ---- no / bad token ---------------------------------------------------------
  if (tokenState.kind === "none" || tokenState.kind === "invalid") {
    return (
      <AuthFrame title={t("setup.token.title")}>
        <p className="text-[13px] text-muted">{t("setup.token.body")}</p>
        <pre className="mt-3 overflow-x-auto rounded-md border border-line bg-bg p-3 font-mono text-[12px]">sudo xp setup-token</pre>
        {tokenState.kind === "invalid" && <p role="alert" className="mt-3 text-xs text-danger">{t("setup.token.invalid")}</p>}
        <form
          className="mt-5 space-y-3"
          onSubmit={(e) => {
            e.preventDefault();
            if (pasted.trim()) setTokenState({ kind: "checking", token: pasted.trim() });
          }}
        >
          <Field label={t("setup.token.input")}>{(id) => <Input id={id} value={pasted} onChange={(e) => setPasted(e.target.value)} className="font-mono" autoComplete="off" spellCheck={false} />}</Field>
          <Button type="submit" variant="primary" disabled={!pasted.trim()}>
            {t("setup.token.check")}
          </Button>
        </form>
      </AuthFrame>
    );
  }
  if (tokenState.kind === "checking") {
    return <AuthFrame title={t("setup.title")}><p className="text-[13px] text-muted">{t("common.loading")}</p></AuthFrame>;
  }

  // ---- wizard ---------------------------------------------------------------------
  const next = () => {
    setError(null);
    setStep((s) => Math.min(STEPS.length - 1, s + 1));
  };
  const back = () => {
    setError(null);
    setStep((s) => Math.max(0, s - 1));
  };

  return (
    <AuthFrame title={t("setup.title")} wide>
      <ol className="mb-6 flex items-center gap-2" aria-label="Progress">
        {STEPS.map((key, i) => (
          <li key={key} className="flex flex-1 items-center gap-2">
            <span
              className={clsx(
                "grid size-5 shrink-0 place-items-center rounded-full text-[10px] font-semibold",
                i < step ? "bg-accent text-accent-fg" : i === step ? "border border-accent text-accent-ink" : "border border-line text-muted",
              )}
              aria-current={i === step ? "step" : undefined}
            >
              {i < step ? <Check className="size-3" /> : i + 1}
            </span>
            <span className={clsx("hidden truncate text-xs sm:block", i === step ? "text-fg" : "text-muted")}>{t(key)}</span>
            {i < STEPS.length - 1 && <span className="h-px flex-1 bg-line" />}
          </li>
        ))}
      </ol>

      {step === 0 && (
        <div className="space-y-4">
          <div>
            <h2 className="font-medium">{t("setup.language.title")}</h2>
            <p className="text-xs text-muted">{t("setup.language.hint")}</p>
          </div>
          <div className="grid gap-2 sm:grid-cols-2" role="radiogroup">
            {LOCALES.map((l) => (
              <ChoiceCard key={l.id} selected={locale === l.id} title={l.label} onClick={() => setLocale(l.id as Locale)} />
            ))}
          </div>
        </div>
      )}

      {step === 1 && (
        <form
          className="space-y-4"
          onSubmit={(e) => {
            e.preventDefault();
            if (accountOk) next();
          }}
        >
          <div>
            <h2 className="font-medium">{t("setup.account.title")}</h2>
            <p className="text-xs text-muted">{t("setup.account.hint")}</p>
          </div>
          <Field label={t("setup.account.username")} error={username && !usernameOk ? t("setup.account.bad_username") : null}>
            {(id) => <Input id={id} value={username} onChange={(e) => setUsername(e.target.value)} autoComplete="username" invalid={!!username && !usernameOk} />}
          </Field>
          <Field label={t("setup.account.email")} optional={t("common.optional")}>
            {(id) => <Input id={id} type="email" value={email} onChange={(e) => setEmail(e.target.value)} autoComplete="email" />}
          </Field>
          <Field label={t("setup.account.password")} error={password && !passwordOk ? t("setup.account.short") : null}>
            {(id) => <Input id={id} type="password" value={password} onChange={(e) => setPassword(e.target.value)} autoComplete="new-password" invalid={!!password && !passwordOk} />}
          </Field>
          <Field label={t("setup.account.confirm")} error={confirm && !matches ? t("setup.account.mismatch") : null}>
            {(id) => <Input id={id} type="password" value={confirm} onChange={(e) => setConfirm(e.target.value)} autoComplete="new-password" invalid={!!confirm && !matches} />}
          </Field>
          <button type="submit" hidden />
        </form>
      )}

      {step === 2 && (
        <div className="space-y-4">
          <div>
            <h2 className="font-medium">{t("setup.2fa.title")}</h2>
            <p className="text-xs text-muted">{t("setup.2fa.body")}</p>
          </div>
          {!totp ? (
            <div className="flex gap-2">
              <Button variant="primary" onClick={() => void startTotp()} loading={busy}>{t("setup.2fa.start")}</Button>
              <Button variant="ghost" onClick={next}>{t("setup.2fa.skip")}</Button>
            </div>
          ) : (
            <div className="grid gap-5 sm:grid-cols-[auto_1fr]">
              <img src={qrDataUri(totp.begin.qr_svg)} alt="QR code" width={176} height={176} className="rounded-md border border-line bg-white p-1" />
              <div className="space-y-3">
                <div className="space-y-1">
                  <p className="text-xs text-muted">{t("setup.2fa.secret")}</p>
                  <Mono className="break-all select-all">{totp.begin.secret}</Mono>
                </div>
                <Field label={t("setup.2fa.code")} error={totp.verified ? null : error}>
                  {(id) => (
                    <Input
                      id={id}
                      value={totp.code}
                      onChange={(e) => setTotp({ ...totp, code: e.target.value.replace(/\D/g, "").slice(0, 6), verified: false })}
                      inputMode="numeric"
                      autoComplete="one-time-code"
                      className="font-mono tracking-[0.3em]"
                      disabled={totp.verified}
                    />
                  )}
                </Field>
                {totp.verified ? (
                  <p className="flex items-center gap-1.5 text-xs text-ok"><Check className="size-3.5" />{t("setup.2fa.ok")}</p>
                ) : (
                  <div className="flex gap-2">
                    <Button variant="primary" onClick={() => void verifyTotp()} loading={busy} disabled={totp.code.length !== 6}>{t("setup.2fa.verify")}</Button>
                    <Button variant="ghost" onClick={() => { setTotp(null); setError(null); }}>{t("common.cancel")}</Button>
                  </div>
                )}
              </div>
            </div>
          )}
        </div>
      )}

      {step === 3 && (
        <div className="space-y-4">
          <h2 className="font-medium">{t("setup.mode.title")}</h2>
          <div className="grid gap-2 sm:grid-cols-2" role="radiogroup">
            <ChoiceCard selected={mode === "simple"} title={t("setup.mode.simple")} description={t("setup.mode.simple_desc")} onClick={() => setMode("simple")} />
            <ChoiceCard selected={mode === "full"} title={t("setup.mode.full")} description={t("setup.mode.full_desc")} onClick={() => setMode("full")} />
          </div>
          <p className="text-xs text-muted">{t("setup.mode.note")}</p>
        </div>
      )}

      {step === 4 && (
        <div className="space-y-4">
          <h2 className="font-medium">{t("setup.review.title")}</h2>
          <dl className="divide-y divide-line rounded-md border border-line text-[13px]">
            {[
              [t("setup.review.account"), <Mono key="u">{username}</Mono>],
              [t("setup.review.language"), LOCALES.find((l) => l.id === locale)?.label],
              [t("setup.review.mode"), t(`mode.${mode}`)],
              [t("setup.review.2fa"), totp?.verified ? t("setup.on") : t("setup.off")],
            ].map(([k, v], i) => (
              <div key={i} className="flex justify-between gap-4 px-3 py-2">
                <dt className="text-muted">{k}</dt>
                <dd>{v}</dd>
              </div>
            ))}
          </dl>
          <p className="text-xs text-muted">{t("setup.review.after")}</p>
          {error && <p role="alert" className="text-xs text-danger">{error}</p>}
        </div>
      )}

      {/* navigation (step 2 offers its own skip/verify buttons until a code is confirmed) */}
      {!(step === 2 && (!totp || !totp.verified)) && (
        <div className="mt-6 flex justify-between">
          <Button variant="ghost" onClick={back} disabled={step === 0}>{t("common.back")}</Button>
          {step < STEPS.length - 1 ? (
            <Button variant="primary" onClick={next} disabled={step === 1 && !accountOk}>{t("common.continue")}</Button>
          ) : (
            <Button variant="primary" onClick={() => void finish()} loading={busy}>{t("setup.review.create")}</Button>
          )}
        </div>
      )}
      {step === 2 && (!totp || !totp.verified) && step > 0 && (
        <div className="mt-6">
          <Button variant="ghost" onClick={back}>{t("common.back")}</Button>
        </div>
      )}
    </AuthFrame>
  );
}
