import { useI18n, type TKey } from "../lib/i18n";
import { NAV } from "../layout/Shell";
import { Badge, PageHeader } from "../ui/kit";

/** Navigation entry whose page is not built yet. Says so plainly instead of faking content. */
export function Placeholder({ section }: { section: string }) {
  const { t } = useI18n();
  const item = NAV.find((n) => n.key === section);
  if (!item) return null;
  const Icon = item.icon;
  return (
    <div>
      <PageHeader title={t(item.label)} description={t(`desc.${section}` as TKey)} actions={<Badge tone="accent">{t("common.soon")}</Badge>} />
      <div className="grid place-items-center rounded-lg border border-dashed border-line px-6 py-16 text-center">
        <Icon className="mb-3 size-8 text-muted" strokeWidth={1.5} />
        <h2 className="font-medium">{t("soon.title")}</h2>
        <p className="mt-1 max-w-sm text-[13px] text-muted">{t("soon.body")}</p>
      </div>
    </div>
  );
}
