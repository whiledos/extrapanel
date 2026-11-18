import { useQuery, useQueryClient } from "@tanstack/react-query";
import clsx from "clsx";
import { useMemo, useState } from "react";
import { useNavigate } from "react-router";
import { api, ApiError, type Accepted, type Template, type WwwMode } from "../lib/api";
import { useI18n, type TKey } from "../lib/i18n";
import { Button, Card, Field, Input, PageHeader, Skeleton, useToast } from "../ui/kit";

const CATEGORY_ORDER = ["php", "nodejs", "python", "static", "infrastructure"];
const WWW: WwwMode[] = ["off", "serve", "to_apex", "to_www"];

export function SiteNew() {
  const { t } = useI18n();
  const navigate = useNavigate();
  const qc = useQueryClient();
  const toast = useToast();
  const { data: templates, isLoading } = useQuery({ queryKey: ["templates"], queryFn: () => api.get<Template[]>("/templates") });

  const [templateId, setTemplateId] = useState("");
  const [domain, setDomain] = useState("");
  const [aliases, setAliases] = useState("");
  const [www, setWww] = useState<WwwMode>("off");
  const [owner, setOwner] = useState("");
  const [values, setValues] = useState<Record<string, string>>({});
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const template = templates?.find((x) => x.id === templateId);
  const groups = useMemo(() => {
    const by: Record<string, Template[]> = {};
    for (const x of templates ?? []) (by[x.category] ??= []).push(x);
    return CATEGORY_ORDER.filter((c) => by[c]).map((c) => [c, by[c]!] as const);
  }, [templates]);

  const pick = (x: Template) => {
    setTemplateId(x.id);
    const defaults: Record<string, string> = {};
    for (const i of x.inputs) if (i.default !== null) defaults[i.key] = i.default;
    setValues(defaults);
    setError(null);
  };

  async function submit() {
    if (!template) return;
    setBusy(true);
    setError(null);
    try {
      const r = await api.post<Accepted>("/sites", {
        domain: domain.trim(),
        aliases: aliases.split(/[\s,]+/).filter(Boolean),
        www,
        template: template.id,
        values,
        owner: owner.trim() || undefined,
      });
      void qc.invalidateQueries({ queryKey: ["sites"] });
      void qc.invalidateQueries({ queryKey: ["jobs"] });
      toast("ok", domain.trim());
      navigate(`/sites/${r.site_id}`);
    } catch (e) {
      setError(e instanceof ApiError ? e.message : t("err.network"));
    } finally {
      setBusy(false);
    }
  }

  return (
    <div>
      <PageHeader title={t("sites.new")} />

      <div className="grid gap-x-14 gap-y-10 lg:grid-cols-[minmax(0,1fr)_28rem]">
        <div>
          <h2 className="mb-1 text-[15px] font-semibold tracking-tight">{t("new.template")}</h2>
          {isLoading ? (
            <Skeleton className="h-40" />
          ) : (
            <div className="space-y-7 border-t-2 border-line-strong pt-4">
              {groups.map(([cat, items]) => (
                <div key={cat}>
                  <h3 className="xp-label mb-1">{t(`cat.${cat}` as TKey)}</h3>
                  <div role="radiogroup" className="divide-y divide-line border-y border-line">
                    {items.map((x) => (
                      <button
                        key={x.id}
                        type="button"
                        role="radio"
                        aria-checked={templateId === x.id}
                        onClick={() => pick(x)}
                        className={clsx(
                          "flex w-full items-baseline gap-4 px-3 py-3 text-left",
                          templateId === x.id ? "bg-accent text-accent-fg" : "hover:bg-hover",
                        )}
                      >
                        <span className="w-40 shrink-0 text-[16px] font-semibold tracking-[-0.02em]">{x.name}</span>
                        <span className={clsx("line-clamp-2 text-[13px]", templateId === x.id ? "text-accent-fg/80" : "text-muted")}>{x.description}</span>
                      </button>
                    ))}
                  </div>
                </div>
              ))}
            </div>
          )}
        </div>
      {template && (
        <Card title={t("new.details")} className="xp-rise lg:sticky lg:top-24 lg:self-start">
          <form
            className="space-y-4"
            onSubmit={(e) => {
              e.preventDefault();
              void submit();
            }}
          >
            <Field label={t("new.domain")} hint={t("new.domain_hint")}>
              {(id) => <Input id={id} value={domain} onChange={(e) => setDomain(e.target.value)} placeholder="example.com" autoFocus required className="font-mono" spellCheck={false} />}
            </Field>
            <Field label={t("new.aliases")} hint={t("new.aliases_hint")} optional={t("common.optional")}>
              {(id) => <Input id={id} value={aliases} onChange={(e) => setAliases(e.target.value)} className="font-mono" spellCheck={false} />}
            </Field>
            <Field label={t("new.www")}>
              {(id) => (
                <select id={id} value={www} onChange={(e) => setWww(e.target.value as WwwMode)} className="h-8 w-full rounded-md border border-line bg-raised px-2 text-[13px]">
                  {WWW.map((w) => (
                    <option key={w} value={w}>
                      {t(`www.${w}` as TKey)}
                    </option>
                  ))}
                </select>
              )}
            </Field>

            {template.inputs.map((inp) => (
              <Field key={inp.key} label={inp.label}>
                {(id) =>
                  inp.kind === "select" ? (
                    <select id={id} value={values[inp.key] ?? ""} onChange={(e) => setValues({ ...values, [inp.key]: e.target.value })} className="h-8 w-full rounded-md border border-line bg-raised px-2 text-[13px]">
                      {inp.options.map((o) => (
                        <option key={o} value={o}>
                          {o}
                        </option>
                      ))}
                    </select>
                  ) : inp.kind === "bool" ? (
                    <input id={id} type="checkbox" checked={values[inp.key] === "true"} onChange={(e) => setValues({ ...values, [inp.key]: String(e.target.checked) })} className="size-4 accent-[var(--accent)]" />
                  ) : (
                    <Input id={id} value={values[inp.key] ?? ""} onChange={(e) => setValues({ ...values, [inp.key]: e.target.value })} className="font-mono" inputMode={inp.kind === "port" ? "numeric" : undefined} spellCheck={false} />
                  )
                }
              </Field>
            ))}

            <details className="text-[13px]">
              <summary className="cursor-pointer text-muted hover:text-fg">{t("new.advanced")}</summary>
              <div className="mt-3">
                <Field label={t("new.owner")} hint={t("new.owner_hint")} optional={t("common.optional")}>
                  {(id) => <Input id={id} value={owner} onChange={(e) => setOwner(e.target.value)} className="font-mono" spellCheck={false} />}
                </Field>
              </div>
            </details>

            {error && (
              <p role="alert" className="text-xs text-danger">
                {error}
              </p>
            )}
            <div className="flex justify-end gap-2">
              <Button variant="ghost" onClick={() => navigate("/sites")}>
                {t("common.cancel")}
              </Button>
              <Button type="submit" variant="primary" loading={busy} disabled={!domain.trim()}>
                {t("new.create")}
              </Button>
            </div>
          </form>
        </Card>
      )}
      </div>
    </div>
  );
}
