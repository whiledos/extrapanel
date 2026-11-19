import { useI18n, type TKey } from "../lib/i18n";
import { NAV } from "../layout/Shell";
import { Badge, Card, PageHeader } from "../ui/kit";

/** Navigation entry whose page is not built yet. Says so plainly instead of faking content. */
export function Placeholder({ section }: { section: string }) {
  const { t } = useI18n();
  const item = NAV.find((n) => n.key === section);
  if (!item) return null;
  const Icon = item.icon;
  return (
    <div>
      <PageHeader title={t(item.label)} description={t(`desc.${section}` as TKey)} actions={<Badge tone="accent">{t("common.soon")}</Badge>} />
      <Card>
        <div className="flex items-start gap-4">
          <Icon className="mt-0.5 size-6 shrink-0 text-muted" strokeWidth={1.75} />
          <div>
            <h2 className="text-[16px] font-semibold">{t("soon.title")}</h2>
            <p className="mt-1 max-w-xl text-[14px] text-fg/80">{t("soon.body")}</p>
          </div>
        </div>
      </Card>
    </div>
  );
}
