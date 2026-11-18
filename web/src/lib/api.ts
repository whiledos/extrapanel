// Typed client for the panel's REST API (/api/v1). Types mirror the Rust DTOs.

export class ApiError extends Error {
  constructor(
    public status: number,
    public code: string,
    message: string,
  ) {
    super(message);
  }
}

async function request<T>(method: string, path: string, body?: unknown): Promise<T> {
  const res = await fetch(`/api/v1${path}`, {
    method,
    credentials: "same-origin",
    headers: {
      // required on every state-changing request (CSRF guard)
      "x-xp-csrf": "1",
      ...(body !== undefined ? { "content-type": "application/json" } : {}),
    },
    body: body !== undefined ? JSON.stringify(body) : undefined,
  });
  if (res.status === 204) return undefined as T;
  const text = await res.text();
  let data: unknown;
  try {
    data = text ? JSON.parse(text) : undefined;
  } catch {
    data = undefined;
  }
  if (!res.ok) {
    const err = (data as { error?: { code?: string; message?: string } } | undefined)?.error;
    throw new ApiError(res.status, err?.code ?? "error", err?.message ?? res.statusText);
  }
  return data as T;
}

export const api = {
  request,
  get: <T>(path: string) => request<T>("GET", path),
  post: <T>(path: string, body?: unknown) => request<T>("POST", path, body ?? {}),
  put: <T>(path: string, body?: unknown) => request<T>("PUT", path, body ?? {}),
};

// ---- types ----------------------------------------------------------------

export type Level = "read" | "write" | "manage";
export type UserMode = "simple" | "full";

export interface User {
  id: string;
  username: string;
  email: string | null;
  role: string;
  locale: string;
  totp_enabled: boolean;
  created_at: number;
}

export interface Me {
  user: User;
  user_mode: UserMode;
  sections: Record<string, Level>;
}

export interface DiskUsage {
  mount: string;
  total: number;
  used: number;
}

export interface Metrics {
  cpu_percent: number;
  cpu_count: number;
  mem_total: number;
  mem_used: number;
  swap_total: number;
  swap_used: number;
  load: [number, number, number];
  uptime_secs: number;
  disks: DiskUsage[];
  net_rx_bps: number;
  net_tx_bps: number;
}

export interface HostInfo {
  hostname: string;
  os: string;
  kernel: string;
  arch: string;
  uptime_secs: number;
  agent_version: string;
  dry_run: boolean;
}

export interface SystemInfo {
  panel_version: string;
  agent: { reachable: boolean; error: string | null };
  host: HostInfo | null;
  metrics: Metrics;
}

export type JobState = "queued" | "running" | "succeeded" | "failed" | "rolled_back" | "interrupted";
export type StepState = "pending" | "running" | "succeeded" | "failed" | "rolled_back" | "skipped" | "interrupted";

export interface Job {
  id: string;
  kind: string;
  title: string;
  resource: string | null;
  state: JobState;
  created_by: string | null;
  created_at: number;
  started_at: number | null;
  finished_at: number | null;
  error: string | null;
}

export interface Step {
  job_id: string;
  idx: number;
  name: string;
  state: StepState;
  started_at: number | null;
  finished_at: number | null;
  error: string | null;
}

export interface LogLine {
  id: number;
  job_id: string;
  step: number | null;
  ts: number;
  level: "info" | "warn" | "error";
  line: string;
}

export interface JobDetail {
  job: Job;
  steps: Step[];
  logs: LogLine[];
}

export interface AuditRow {
  id: number;
  ts: number;
  actor_name: string;
  action: string;
  target_type: string | null;
  target_id: string | null;
  detail: string | null;
  ip: string | null;
  success: boolean;
}

export interface WebServerInfo {
  kind: string;
  available: boolean;
  /** The software is on the host and set up for the panel. */
  installed: boolean;
  /** New sites are created on this one. */
  default: boolean;
  capabilities: string[];
}

export interface TotpBegin {
  secret: string;
  otpauth_url: string;
  qr_svg: string;
  sealed: string;
}

export const JOB_ACTIVE: JobState[] = ["queued", "running"];

// ---- users, tokens, services ------------------------------------------------

export interface UserRow {
  id: string;
  username: string;
  email: string | null;
  role: string;
  totp_enabled: boolean;
  disabled: boolean;
  created_at: number;
  last_login_at: number | null;
}

export interface ApiTokenRow {
  id: string;
  name: string;
  prefix: string;
  scope: Level;
  created_at: number;
  last_used_at: number | null;
  expires_at: number | null;
}

export interface ServiceRow {
  unit: string;
  active: boolean;
  state: string;
  enabled: boolean;
}

export const ROLES = ["owner", "admin", "reseller", "site_manager", "developer", "viewer"] as const;
/** Mirror of `Role::can_assign` on the server (the server enforces it). */
export function canAssign(actor: string, target: string): boolean {
  if (actor === "owner") return true;
  if (actor === "admin") return target !== "owner";
  if (actor === "reseller") return ["site_manager", "developer", "viewer"].includes(target);
  return false;
}
export const SIMPLE_ROLES = ["owner", "site_manager"];

// ---- sites ----------------------------------------------------------------

export type SiteKind = "static" | "php" | "node" | "python" | "proxy" | "redirect";
export type SslMode = "none" | "lets_encrypt" | "custom" | "cloudflare" | "self_signed";
export type WwwMode = "off" | "serve" | "to_apex" | "to_www";

export interface TemplateInput {
  key: string;
  kind: "port" | "string" | "bool" | "select";
  label: string;
  default: string | null;
  options: string[];
}

export interface Template {
  id: string;
  name: string;
  category: string;
  description: string;
  runtime: string;
  inputs: TemplateInput[];
}

export interface SslConfig {
  mode: SslMode;
  redirect_http: boolean;
  hsts: { max_age: number; include_subdomains: boolean; preload: boolean } | null;
  ocsp_stapling: boolean;
  profile: "modern" | "intermediate";
  http3: boolean;
}

export interface Redirect {
  from: string;
  to: string;
  match: "exact" | "prefix";
  code: number;
}

export interface PhpSettings {
  memory_limit_mb: number;
  max_execution_time: number;
  max_children: number;
  display_errors: boolean;
}

export interface SiteModel {
  id: string;
  slug: string;
  owner: string;
  kind: SiteKind;
  domains: { primary: string; aliases: string[]; www: WwwMode };
  docroot: string;
  backend: { type: "static" | "php" | "proxy" | "redirect"; version?: string; host?: string; port?: number; to?: string };
  ssl: SslConfig;
  cloudflare: { only_cloudflare_ips: boolean; restore_real_ip: boolean; authenticated_origin_pulls: boolean };
  redirects: Redirect[];
  cache: { mode: "off" | "fastcgi" | "proxy"; ttl_secs: number; static_assets_days: number };
  maintenance: boolean;
  max_body_mb: number;
  php: PhpSettings;
  protection?: { waf: "off" | "detect" | "block"; rate_limit_per_minute: number | null };
  advanced?: { server: string; location: string };
}

export interface CertInfo {
  subject: string;
  issuer: string;
  san: string[];
  not_before: number;
  not_after: number;
  self_signed: boolean;
}

export interface SiteView {
  site: SiteModel;
  driver: string;
  status: "creating" | "active" | "updating" | "deleting" | "error";
  error: string | null;
  template: string | null;
  app_port: number | null;
  created_at: number;
  updated_at: number;
  cert: { mode: string; info: CertInfo; updated_at: number } | null;
}

export interface Accepted {
  site_id: string;
  job_id: string;
}

export interface BulkHttpsResult {
  started: Accepted[];
  skipped: { domain: string; reason: string }[];
  udp_opened: boolean;
}

export interface PanelDomain {
  domain: string | null;
  site_id: string | null;
  status: string | null;
  https: string | null;
  cert: { not_after?: number; san?: string[]; issuer?: string } | null;
  url: string | null;
}

export interface ConfigVersion {
  version: number;
  checksum: string;
  note: string | null;
  created_at: number;
  files: { path: string; sha256: string; content: string }[];
}

export interface Drift {
  clean: boolean;
  modified: string[];
  missing: string[];
  unexpected: string[];
}
