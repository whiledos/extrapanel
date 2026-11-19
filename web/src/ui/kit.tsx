// ExtraPanel design system: small, dense, keyboard-friendly primitives.
import { LoaderCircle, X } from "lucide-react";
import clsx from "clsx";
import { createPortal } from "react-dom";
import { createContext, useCallback, useContext, useEffect, useId, useMemo, useRef, useState, type ButtonHTMLAttributes, type InputHTMLAttributes, type ReactNode, type SelectHTMLAttributes } from "react";

// ---- Button -----------------------------------------------------------------

type ButtonProps = ButtonHTMLAttributes<HTMLButtonElement> & {
  variant?: "primary" | "secondary" | "ghost" | "danger";
  size?: "sm" | "md";
  loading?: boolean;
};

export function Button({ variant = "secondary", size = "md", loading, disabled, className, children, ...rest }: ButtonProps) {
  return (
    <button
      type="button"
      disabled={disabled || loading}
      className={clsx(
        // the ::after extends the hit area to ~40px without changing the visible size
        "relative inline-flex select-none items-center justify-center gap-1.5 whitespace-nowrap rounded-lg border font-medium after:absolute after:-inset-1 after:content-['']",
        "disabled:cursor-not-allowed disabled:opacity-50",
        size === "sm" ? "h-8 px-3 text-[13px]" : "h-9 px-4 text-[14px]",
        variant === "primary" && "border-accent bg-accent font-semibold text-accent-fg shadow-sm hover:brightness-110",
        variant === "secondary" && "border-line-strong bg-raised text-fg hover:border-muted/50 hover:bg-hover",
        variant === "ghost" && "border-transparent bg-transparent text-muted hover:bg-hover hover:text-fg",
        variant === "danger" && "border-danger bg-danger font-semibold text-danger-fg hover:brightness-95",
        className,
      )}
      {...rest}
    >
      {loading && <Spinner className="size-3.5" />}
      {children}
    </button>
  );
}

/** Destructive action: the first click arms it, the second (within 4 s) does it. Never acts on one click. */
export function ConfirmButton({ onConfirm, armedLabel, children, ...rest }: Omit<ButtonProps, "onClick"> & { onConfirm: () => void; armedLabel: string }) {
  const [armed, setArmed] = useState(false);
  const timer = useRef<number | undefined>(undefined);
  useEffect(() => () => window.clearTimeout(timer.current), []);
  return (
    <Button
      {...rest}
      variant={armed ? "danger" : (rest.variant ?? "ghost")}
      onClick={() => {
        if (!armed) {
          setArmed(true);
          timer.current = window.setTimeout(() => setArmed(false), 4000);
        } else {
          window.clearTimeout(timer.current);
          setArmed(false);
          onConfirm();
        }
      }}
    >
      {children}
      {armed && armedLabel}
    </Button>
  );
}

export function Spinner({ className }: { className?: string }) {
  return <LoaderCircle className={clsx("animate-spin", className)} aria-hidden />;
}

// ---- Form ---------------------------------------------------------------------

export function Input({ className, invalid, ...rest }: InputHTMLAttributes<HTMLInputElement> & { invalid?: boolean }) {
  return (
    <input
      spellCheck={false}
      className={clsx(
        "h-9 w-full rounded-lg border bg-raised px-3 text-[14px] text-fg",
        "focus:border-accent focus:outline-none focus:ring-2 focus:ring-accent/40",
        invalid ? "border-danger" : "border-line-strong",
        className,
      )}
      {...rest}
    />
  );
}

export function Select({ className, ...rest }: SelectHTMLAttributes<HTMLSelectElement>) {
  return (
    <select
      className={clsx(
        "h-9 rounded-lg border border-line-strong bg-raised px-3 text-[14px] text-fg",
        "focus:border-accent focus:outline-none focus:ring-2 focus:ring-accent/40",
        className,
      )}
      {...rest}
    />
  );
}

export function Field({ label, hint, error, optional, children }: { label: string; hint?: string; error?: string | null; optional?: string; children: (id: string) => ReactNode }) {
  const id = useId();
  return (
    <div className="space-y-1.5">
      <label htmlFor={id} className="flex items-baseline justify-between text-xs font-medium text-fg">
        <span>{label}</span>
        {optional && <span className="font-normal text-muted">{optional}</span>}
      </label>
      {children(id)}
      {error ? <p className="text-xs text-danger">{error}</p> : hint ? <p className="text-xs text-muted">{hint}</p> : null}
    </div>
  );
}

export function ChoiceCard({ selected, title, description, onClick }: { selected: boolean; title: string; description?: string; onClick: () => void }) {
  return (
    <button
      type="button"
      role="radio"
      aria-label={title}
      aria-checked={selected}
      onClick={onClick}
      className={clsx(
        "flex w-full flex-col gap-1 rounded-lg border p-3 text-left",
        selected ? "border-fg bg-accent/30" : "border-line bg-surface hover:bg-hover",
      )}
    >
      <span className="flex items-center gap-2 text-[13px] font-medium">
        <span className={clsx("grid size-3.5 place-items-center rounded-full border", selected ? "border-fg" : "border-muted/60")}>
          {selected && <span className="size-1.5 rounded-full bg-fg" />}
        </span>
        {title}
      </span>
      {description && <span className="pl-5.5 text-xs text-muted">{description}</span>}
    </button>
  );
}

// ---- Surfaces ---------------------------------------------------------------------

/** A card: a surface one step above the page, a hairline border, a heading row. `bare` drops the frame (for use inside a dialog). */
export function Card({ title, action, children, className, bare }: { title?: ReactNode; action?: ReactNode; children: ReactNode; className?: string; bare?: boolean }) {
  return (
    <section className={clsx(!bare && "xp-card rounded-xl border border-line bg-surface p-5 shadow-[var(--shadow)]", className)}>
      {(title || action) && (
        <header className="mb-3 flex min-h-8 items-center justify-between gap-3">
          <h2 className="text-[16px] font-semibold tracking-tight">{title}</h2>
          {action}
        </header>
      )}
      <div>{children}</div>
    </section>
  );
}

/** A window over the page for a short task (creating something). Esc and a click outside close it. */
export function Dialog({ open, onClose, title, children, wide }: { open: boolean; onClose: () => void; title: string; children: ReactNode; wide?: boolean }) {
  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && onClose();
    window.addEventListener("keydown", onKey);
    const prev = document.body.style.overflow;
    document.body.style.overflow = "hidden";
    return () => {
      window.removeEventListener("keydown", onKey);
      document.body.style.overflow = prev;
    };
  }, [open, onClose]);
  if (!open) return null;
  // in a portal: a page that is fading in has a transform, which would make "fixed" mean "fixed inside the page"
  return createPortal(
    <div className="fixed inset-0 z-50 grid place-items-center overflow-y-auto p-4" role="dialog" aria-modal="true" aria-label={title}>
      <div className="xp-fade fixed inset-0 bg-black/55 backdrop-blur-[2px]" onClick={onClose} aria-hidden />
      <div className={clsx("xp-pop relative my-auto w-full rounded-2xl border border-line-strong bg-surface p-6 shadow-2xl", wide ? "max-w-2xl" : "max-w-md")}>
        <header className="mb-5 flex items-center justify-between gap-3">
          <h2 className="text-[18px] font-semibold tracking-tight">{title}</h2>
          <button type="button" onClick={onClose} aria-label="Close" className="grid size-9 place-items-center rounded-lg text-muted hover:bg-hover hover:text-fg">
            <X className="size-5" />
          </button>
        </header>
        {children}
      </div>
    </div>,
    document.body,
  );
}

type Tone = "neutral" | "ok" | "warn" | "danger" | "accent";

/** Status pill: a tinted background with coloured text; the word carries the state as well as the colour. */
export function Badge({ tone = "neutral", children, className }: { tone?: Tone; children: ReactNode; className?: string }) {
  return (
    <span
      className={clsx(
        "inline-flex items-center gap-1 whitespace-nowrap rounded-full px-2.5 py-0.5 text-[12px] font-semibold leading-4",
        tone === "neutral" && "bg-hover text-muted",
        tone === "ok" && "bg-ok/15 text-ok",
        tone === "warn" && "bg-warn/15 text-warn",
        tone === "danger" && "bg-danger/15 text-danger",
        tone === "accent" && "bg-accent/20 text-accent-ink",
        className,
      )}
    >
      {children}
    </span>
  );
}export function Dot({ tone }: { tone: Tone }) {
  return (
    <span
      className={clsx(
        "inline-block size-2 shrink-0 rounded-full",
        tone === "ok" && "bg-ok",
        tone === "warn" && "bg-warn",
        tone === "danger" && "bg-danger",
        tone === "accent" && "bg-accent",
        tone === "neutral" && "bg-muted/60",
      )}
    />
  );
}

export function Skeleton({ className }: { className?: string }) {
  return <div className={clsx("xp-skeleton rounded-md", className)} aria-hidden />;
}

export function Progress({ value, tone }: { value: number; tone?: Tone }) {
  const t: Tone = tone ?? (value >= 90 ? "danger" : value >= 75 ? "warn" : "accent");
  return (
    <div className="h-2 w-full overflow-hidden rounded-full bg-hover" role="progressbar" aria-valuenow={Math.round(value)} aria-valuemin={0} aria-valuemax={100}>
      <div
        className={clsx("h-full rounded-full transition-[width] duration-700", t === "danger" && "bg-danger", t === "warn" && "bg-warn", t === "accent" && "bg-accent", t === "ok" && "bg-ok", t === "neutral" && "bg-muted")}
        style={{ width: `${Math.max(0, Math.min(100, value))}%` }}
      />
    </div>
  );
}

/** Tiny area chart for live metrics. `max` fixes the scale (e.g. 100 for percentages). */
export function Spark({ data, max, className }: { data: number[]; max?: number; className?: string }) {
  const W = 120;
  const H = 32;
  const points = data.length > 1 ? data : [0, 0];
  const top = max ?? Math.max(1, ...points);
  const step = W / (HISTORY_MIN - 1 > points.length - 1 ? HISTORY_MIN - 1 : points.length - 1);
  const xy = points.map((v, i) => `${(i * step).toFixed(1)},${(H - 1 - (Math.min(v, top) / top) * (H - 2)).toFixed(1)}`);
  const line = xy.join(" ");
  const last = xy.length - 1;
  const lastX = (last * step).toFixed(1);
  return (
    <svg viewBox={`0 0 ${W} ${H}`} className={clsx("h-8 w-full text-fg", className)} preserveAspectRatio="none" aria-hidden>
      <polygon points={`0,${H} ${line} ${lastX},${H}`} fill="var(--accent)" opacity="0.18" />
      <polyline points={line} fill="none" stroke="var(--accent)" strokeWidth="2" vectorEffect="non-scaling-stroke" strokeLinejoin="round" />
    </svg>
  );
}
const HISTORY_MIN = 30;

export function Kbd({ children }: { children: ReactNode }) {
  return <kbd className="rounded border border-line-strong/40 bg-transparent px-1.5 py-px font-mono text-[12px] text-current opacity-80">{children}</kbd>;
}

export function Mono({ children, className }: { children: ReactNode; className?: string }) {
  return <span className={clsx("font-mono text-[12px]", className)}>{children}</span>;
}

export function Stat({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="flex items-baseline justify-between gap-4 py-1.5 text-[13px]">
      <dt className="text-muted">{label}</dt>
      <dd className="min-w-0 truncate text-right">{children}</dd>
    </div>
  );
}

export function PageHeader({ title, description, actions }: { title: string; description?: string; actions?: ReactNode }) {
  return (
    <div className="mb-7 flex flex-wrap items-end justify-between gap-4">
      <div>
        <h1 className="text-[clamp(1.5rem,1.9vw,1.9rem)] font-semibold leading-tight tracking-[-0.025em]">{title}</h1>
        {description && <p className="mt-1.5 max-w-3xl text-[14px] text-muted">{description}</p>}
      </div>
      {actions}
    </div>
  );
}

/** The panel's mark: a blue square with a plus (the "extra"). */
export function Mark({ className = "size-6" }: { className?: string }) {
  return (
    <svg viewBox="0 0 24 24" className={`${className} shrink-0`} aria-hidden>
      <rect width="24" height="24" rx="5" fill="var(--accent)" />
      <path d="M12 6v12M6 12h12" stroke="#000" strokeWidth="3" strokeLinecap="square" />
    </svg>
  );
}
// ---- Toasts -----------------------------------------------------------------------

interface ToastItem {
  id: number;
  tone: Tone;
  text: string;
}
const ToastCtx = createContext<(tone: Tone, text: string) => void>(() => {});
let toastSeq = 0;

export function ToastProvider({ children }: { children: ReactNode }) {
  const [items, setItems] = useState<ToastItem[]>([]);
  const show = useCallback((tone: Tone, text: string) => {
    const id = ++toastSeq;
    setItems((cur) => [...cur.slice(-3), { id, tone, text }]);
    window.setTimeout(() => setItems((cur) => cur.filter((t) => t.id !== id)), 4500);
  }, []);
  const value = useMemo(() => show, [show]);
  return (
    <ToastCtx.Provider value={value}>
      {children}
      <div className="pointer-events-none fixed inset-x-0 top-3 z-50 flex flex-col items-center gap-2" aria-live="polite">
        {items.map((t) => (
          <div key={t.id} className="xp-rise pointer-events-auto flex items-center gap-2 rounded-md border border-line bg-raised px-3 py-2 text-[13px] shadow-lg">
            <Dot tone={t.tone} />
            {t.text}
          </div>
        ))}
      </div>
    </ToastCtx.Provider>
  );
}

export function useToast() {
  return useContext(ToastCtx);
}
