import { useId, useState } from "react";

export interface Point {
  ts: number;
  v: number;
}

/**
 * A time series as one line over a faint fill, with a hover read-out.
 * `max` fixes the top of the scale (100 for percentages); otherwise it follows the data.
 */
export function LineChart({
  points,
  max,
  format,
  label,
  height = 120,
}: {
  points: Point[];
  max?: number;
  format: (v: number) => string;
  label: string;
  height?: number;
}) {
  const id = useId();
  const [hover, setHover] = useState<number | null>(null);
  const W = 600;
  const H = height;
  if (points.length < 2) {
    return (
      <div className="grid place-items-center text-[13px] text-muted" style={{ height }} role="img" aria-label={label}>
        —
      </div>
    );
  }
  const top = max ?? Math.max(1, ...points.map((p) => p.v)) * 1.1;
  const t0 = points[0]!.ts;
  const span = Math.max(1, points[points.length - 1]!.ts - t0);
  const x = (ts: number) => ((ts - t0) / span) * W;
  const y = (v: number) => H - 2 - (Math.min(v, top) / top) * (H - 6);
  const line = points.map((p) => `${x(p.ts).toFixed(1)},${y(p.v).toFixed(1)}`).join(" ");
  const active = hover !== null ? points[hover] : null;

  return (
    <div className="relative">
      <svg
        viewBox={`0 0 ${W} ${H}`}
        preserveAspectRatio="none"
        className="w-full overflow-visible"
        style={{ height }}
        role="img"
        aria-label={label}
        onMouseLeave={() => setHover(null)}
        onMouseMove={(e) => {
          const r = e.currentTarget.getBoundingClientRect();
          const ts = t0 + ((e.clientX - r.left) / r.width) * span;
          let best = 0;
          for (let i = 1; i < points.length; i++) if (Math.abs(points[i]!.ts - ts) < Math.abs(points[best]!.ts - ts)) best = i;
          setHover(best);
        }}
      >
        {[0.25, 0.5, 0.75].map((g) => (
          <line key={g} x1="0" x2={W} y1={H * g} y2={H * g} stroke="var(--line)" strokeWidth="1" vectorEffect="non-scaling-stroke" />
        ))}
        <defs>
          <linearGradient id={id} x1="0" x2="0" y1="0" y2="1">
            <stop offset="0" stopColor="var(--accent)" stopOpacity="0.5" />
            <stop offset="1" stopColor="var(--accent)" stopOpacity="0.04" />
          </linearGradient>
        </defs>
        <polygon points={`0,${H} ${line} ${W},${H}`} fill={`url(#${id})`} />
        <polyline points={line} fill="none" stroke="var(--fg)" strokeWidth="1.5" strokeLinejoin="round" vectorEffect="non-scaling-stroke" />
        {active && <line x1={x(active.ts)} x2={x(active.ts)} y1="0" y2={H} stroke="var(--fg)" strokeWidth="1" vectorEffect="non-scaling-stroke" />}
      </svg>
      {active && (
        <div
          className="pointer-events-none absolute top-0 -translate-x-1/2 rounded-md border border-line-strong bg-raised px-2 py-1 text-[12px] tabular-nums"
          style={{ left: `${Math.min(88, Math.max(12, (x(active.ts) / W) * 100))}%` }}
        >
          <span className="font-semibold">{format(active.v)}</span>
          <span className="ml-2 text-muted">{new Date(active.ts * 1000).toLocaleString()}</span>
        </div>
      )}
    </div>
  );
}
