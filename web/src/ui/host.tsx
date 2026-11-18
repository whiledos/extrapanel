// Shared pieces of the host sections (databases, files, cron, logs, backups, firewall).
import { useQuery } from "@tanstack/react-query";
import { Check, Copy } from "lucide-react";
import { useState } from "react";
import { api, type SiteView } from "../lib/api";
import { useI18n } from "../lib/i18n";
import { Skeleton } from "./kit";

export function useSites() {
  return useQuery({ queryKey: ["sites"], queryFn: () => api.get<SiteView[]>("/sites") });
}

/** The site a section works on. Falls back to the first site until the person picks one. */
export function useSiteChoice() {
  const sites = useSites();
  const [picked, setPicked] = useState<string | null>(null);
  const list = sites.data ?? [];
  const id = picked && list.some((s) => s.site.id === picked) ? picked : (list[0]?.site.id ?? null);
  return { sites, list, id, site: list.find((s) => s.site.id === id) ?? null, setId: setPicked };
}

export function SiteSelect({ list, value, onChange }: { list: SiteView[]; value: string | null; onChange: (id: string) => void }) {
  const { t } = useI18n();
  if (list.length === 0) return <p className="text-[13px] text-muted">{t("host.no_sites")}</p>;
  return (
    <select
      aria-label={t("host.site")}
      value={value ?? ""}
      onChange={(e) => onChange(e.target.value)}
      className="h-9 min-w-56 rounded-md border border-line-strong bg-raised px-2.5 font-mono text-[13px]"
    >
      {list.map((s) => (
        <option key={s.site.id} value={s.site.id}>
          {s.site.domains.primary}
        </option>
      ))}
    </select>
  );
}

/** A secret that is shown exactly once. */
export function SecretBanner({ label, secret, onClose }: { label: string; secret: string; onClose: () => void }) {
  const { t } = useI18n();
  const [copied, setCopied] = useState(false);
  return (
    <div className="mb-6 border-2 border-line-strong bg-accent p-4 text-accent-fg" role="status">
      <p className="text-[13px] font-semibold">{label}</p>
      <div className="mt-2 flex items-center gap-2">
        <code className="min-w-0 flex-1 truncate bg-bg px-2 py-1.5 font-mono text-[13px] text-fg">{secret}</code>
        <button
          type="button"
          className="grid size-8 place-items-center rounded-md border-2 border-accent-fg hover:bg-accent-fg/10"
          aria-label={t("host.copy")}
          onClick={() => {
            void navigator.clipboard?.writeText(secret);
            setCopied(true);
          }}
        >
          {copied ? <Check className="size-4" /> : <Copy className="size-4" />}
        </button>
        <button type="button" className="h-8 rounded-md px-2 text-[13px] font-medium underline underline-offset-4" onClick={onClose}>
          {t("host.done")}
        </button>
      </div>
    </div>
  );
}

export function ListSkeleton() {
  return (
    <div className="space-y-2 pt-2">
      {[0, 1, 2].map((i) => (
        <Skeleton key={i} className="h-10" />
      ))}
    </div>
  );
}

export function Empty({ children }: { children: string }) {
  return <p className="py-6 text-[14px] text-muted">{children}</p>;
}

export function formatSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  const units = ["KB", "MB", "GB", "TB"];
  let v = bytes / 1024;
  let i = 0;
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024;
    i++;
  }
  return `${v.toFixed(v < 10 ? 1 : 0)} ${units[i]}`;
}

