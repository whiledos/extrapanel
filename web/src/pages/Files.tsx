import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { ArrowUp, File as FileIcon, Folder, FolderPlus, Upload } from "lucide-react";
import { useRef, useState } from "react";
import { api, ApiError } from "../lib/api";
import { formatTime } from "../lib/format";
import { useI18n } from "../lib/i18n";
import { can, useMe } from "../lib/session";
import { Button, ConfirmButton, Input, Mono, PageHeader, useToast } from "../ui/kit";
import { Empty, formatSize, ListSkeleton, SiteSelect, useSiteChoice } from "../ui/host";

interface Entry {
  name: string;
  kind: "file" | "dir" | "link" | "other";
  size: number;
  mtime: number;
}
interface Listing {
  path: string;
  home: string;
  entries: Entry[];
}

const MAX_UPLOAD = 8 * 1024 * 1024;

function toBase64(bytes: Uint8Array): string {
  let s = "";
  for (let i = 0; i < bytes.length; i += 0x8000) s += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  return btoa(s);
}
function fromBase64(b64: string): Uint8Array {
  const s = atob(b64);
  return Uint8Array.from(s, (c) => c.charCodeAt(0));
}
const join = (dir: string, name: string) => `${dir.replace(/\/$/, "")}/${name}`;
const parent = (p: string) => p.replace(/\/[^/]+\/?$/, "") || "/";

export function Files() {
  const { t, locale } = useI18n();
  const { data: me } = useMe();
  const qc = useQueryClient();
  const toast = useToast();
  const choice = useSiteChoice();
  const [path, setPath] = useState<string | null>(null);
  const [editing, setEditing] = useState<{ path: string; text: string } | null>(null);
  const [folder, setFolder] = useState("");
  const upload = useRef<HTMLInputElement>(null);
  const write = can(me, "files", "write");

  const url = choice.id ? `/sites/${choice.id}/files${path ? `?path=${encodeURIComponent(path)}` : ""}` : null;
  const listing = useQuery({ queryKey: ["files", choice.id, path], queryFn: () => api.get<Listing>(url as string), enabled: url !== null, retry: false });
  const dir = listing.data?.path ?? path ?? "";
  const reload = () => void qc.invalidateQueries({ queryKey: ["files", choice.id] });
  const fail = (e: unknown) => toast("danger", e instanceof ApiError ? e.message : t("err.generic"));

  const open = useMutation({
    mutationFn: (p: string) => api.get<{ data_b64: string }>(`/sites/${choice.id}/files/content?path=${encodeURIComponent(p)}`).then((r) => ({ p, r })),
    onSuccess: ({ p, r }) => setEditing({ path: p, text: new TextDecoder().decode(fromBase64(r.data_b64)) }),
    onError: fail,
  });
  const save = useMutation({
    mutationFn: (v: { path: string; bytes: Uint8Array }) => api.put(`/sites/${choice.id}/files/content`, { path: v.path, data_b64: toBase64(v.bytes) }),
    onSuccess: () => {
      toast("ok", t("host.saved"));
      reload();
    },
    onError: fail,
  });
  const mkdir = useMutation({
    mutationFn: (p: string) => api.post(`/sites/${choice.id}/files/mkdir`, { path: p }),
    onSuccess: () => {
      setFolder("");
      reload();
    },
    onError: fail,
  });
  const remove = useMutation({
    mutationFn: (p: string) => api.post(`/sites/${choice.id}/files/delete`, { path: p }),
    onSuccess: reload,
    onError: fail,
  });

  async function onUpload(file: File | undefined) {
    if (!file) return;
    if (file.size > MAX_UPLOAD) return toast("danger", t("fs.too_big"));
    save.mutate({ path: join(dir, file.name), bytes: new Uint8Array(await file.arrayBuffer()) });
  }

  if (editing) {
    return (
      <div>
        <PageHeader title={editing.path.split("/").pop() ?? ""} description={editing.path} />
        <textarea
          value={editing.text}
          onChange={(e) => setEditing({ ...editing, text: e.target.value })}
          spellCheck={false}
          aria-label={editing.path}
          className="h-[60vh] w-full resize-y leading-5 rounded-lg border border-line-strong bg-raised p-3 font-mono text-[13px] text-fg focus:border-accent focus:outline-none focus:ring-2 focus:ring-accent/40"
        />
        <div className="mt-4 flex gap-2">
          {write && (
            <Button variant="primary" loading={save.isPending} onClick={() => save.mutate({ path: editing.path, bytes: new TextEncoder().encode(editing.text) })}>
              {t("host.save")}
            </Button>
          )}
          <Button variant="secondary" onClick={() => setEditing(null)}>
            {t("host.close")}
          </Button>
        </div>
      </div>
    );
  }

  return (
    <div>
      <PageHeader title={t("nav.files")} />
      <div className="mb-4 flex flex-wrap items-center gap-3">
        <SiteSelect
          list={choice.list}
          value={choice.id}
          onChange={(id) => {
            choice.setId(id);
            setPath(null);
          }}
        />
        {write && (
          <>
            <Button variant="secondary" onClick={() => upload.current?.click()} loading={save.isPending}>
              <Upload className="size-4" />
              {t("fs.upload")}
            </Button>
            <input ref={upload} type="file" hidden onChange={(e) => void onUpload(e.target.files?.[0]).then(() => (e.target.value = ""))} />
            <form
              className="flex items-center gap-2"
              onSubmit={(e) => {
                e.preventDefault();
                if (folder.trim()) mkdir.mutate(join(dir, folder.trim()));
              }}
            >
              <Input value={folder} onChange={(e) => setFolder(e.target.value)} placeholder={t("fs.new_folder")} className="w-44 font-mono" aria-label={t("fs.new_folder")} />
              <Button type="submit" variant="ghost" disabled={!folder.trim()}>
                <FolderPlus className="size-4" />
              </Button>
            </form>
          </>
        )}
      </div>

      {listing.data && (
        <div className="mb-3 flex items-center gap-2">
          <Button variant="ghost" size="sm" disabled={dir === listing.data.home} onClick={() => setPath(parent(dir))} aria-label={t("fs.up")}>
            <ArrowUp className="size-4" />
          </Button>
          <Mono className="text-[13px]">{dir}</Mono>
        </div>
      )}

      {listing.isLoading ? (
        <ListSkeleton />
      ) : listing.error ? (
        <Empty>{listing.error instanceof ApiError ? listing.error.message : t("err.generic")}</Empty>
      ) : !listing.data || listing.data.entries.length === 0 ? (
        <Empty>{t("fs.empty")}</Empty>
      ) : (
        <ul className="divide-y divide-line border-y border-line">
          {listing.data.entries.map((e) => (
            <li key={e.name} className="flex items-center gap-3 py-2 hover:bg-hover sm:px-2">
              {e.kind === "dir" ? <Folder className="size-4 shrink-0" /> : <FileIcon className="size-4 shrink-0 text-muted" />}
              <button
                type="button"
                className="min-w-0 flex-1 truncate text-left font-mono text-[13px]"
                onClick={() => (e.kind === "dir" ? setPath(join(dir, e.name)) : e.kind === "file" ? open.mutate(join(dir, e.name)) : undefined)}
              >
                {e.name}
              </button>
              <span className="hidden w-20 text-right text-[13px] text-muted tabular-nums sm:block">{e.kind === "file" ? formatSize(e.size) : ""}</span>
              <span className="hidden w-36 text-right text-[13px] text-muted tabular-nums md:block">{formatTime(e.mtime, locale)}</span>
              {can(me, "files", "manage") && (
                <ConfirmButton size="sm" variant="ghost" armedLabel={` — ${t("host.sure")}`} onConfirm={() => remove.mutate(join(dir, e.name))}>
                  {t("host.delete")}
                </ConfirmButton>
              )}
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}
