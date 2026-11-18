import { useQueryClient } from "@tanstack/react-query";
import { createContext, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import type { Metrics } from "./api";

const HISTORY = 60;

export interface History {
  cpu: number[];
  mem: number[];
  rx: number[];
  tx: number[];
}

interface Live {
  connected: boolean;
  metrics: Metrics | null;
  history: History;
}

const empty: History = { cpu: [], mem: [], rx: [], tx: [] };
const Ctx = createContext<Live>({ connected: false, metrics: null, history: empty });

type Frame =
  | ({ type: "metrics" } & Metrics)
  | { type: "job" | "step" | "log"; job_id: string }
  | { type: "resync" }
  | { type: "hello" };

const push = (arr: number[], v: number) => [...arr.slice(-(HISTORY - 1)), v];

/** One WebSocket per tab: live metrics and job events, with reconnect. */
export function LiveProvider({ children }: { children: ReactNode }) {
  const qc = useQueryClient();
  const [connected, setConnected] = useState(false);
  const [metrics, setMetrics] = useState<Metrics | null>(null);
  const [history, setHistory] = useState<History>(empty);
  const pendingJobs = useRef(new Set<string>());
  const flushTimer = useRef<number | undefined>(undefined);

  useEffect(() => {
    let ws: WebSocket | null = null;
    let retry: number | undefined;
    let delay = 1000;
    let stopped = false;

    // Coalesce bursts of events (one per log line) into one refetch.
    const scheduleRefresh = (jobId?: string) => {
      if (jobId) pendingJobs.current.add(jobId);
      if (flushTimer.current !== undefined) return;
      flushTimer.current = window.setTimeout(() => {
        flushTimer.current = undefined;
        void qc.invalidateQueries({ queryKey: ["jobs"] });
        // a finished job usually changed a site
        void qc.invalidateQueries({ queryKey: ["sites"] });
        void qc.invalidateQueries({ queryKey: ["site"] });
        for (const id of pendingJobs.current) void qc.invalidateQueries({ queryKey: ["job", id] });
        pendingJobs.current.clear();
      }, 150);
    };

    const connect = () => {
      const proto = location.protocol === "https:" ? "wss" : "ws";
      ws = new WebSocket(`${proto}://${location.host}/api/v1/ws`);
      ws.onopen = () => {
        delay = 1000;
        setConnected(true);
        scheduleRefresh(); // anything missed while disconnected
      };
      ws.onmessage = (ev) => {
        let frame: Frame;
        try {
          frame = JSON.parse(String(ev.data)) as Frame;
        } catch {
          return;
        }
        if (frame.type === "metrics") {
          const m = frame as Metrics;
          setMetrics(m);
          setHistory((h) => ({
            cpu: push(h.cpu, m.cpu_percent),
            mem: push(h.mem, m.mem_total ? (m.mem_used / m.mem_total) * 100 : 0),
            rx: push(h.rx, m.net_rx_bps),
            tx: push(h.tx, m.net_tx_bps),
          }));
        } else if (frame.type === "job" || frame.type === "step" || frame.type === "log") {
          scheduleRefresh(frame.job_id);
        } else if (frame.type === "resync") {
          scheduleRefresh();
          void qc.invalidateQueries({ queryKey: ["job"] });
        }
      };
      ws.onclose = () => {
        setConnected(false);
        if (stopped) return;
        retry = window.setTimeout(connect, delay);
        delay = Math.min(delay * 2, 10_000);
      };
      ws.onerror = () => ws?.close();
    };

    connect();
    return () => {
      stopped = true;
      window.clearTimeout(retry);
      window.clearTimeout(flushTimer.current);
      flushTimer.current = undefined;
      ws?.close();
    };
  }, [qc]);

  const value = useMemo(() => ({ connected, metrics, history }), [connected, metrics, history]);
  return <Ctx.Provider value={value}>{children}</Ctx.Provider>;
}

export function useLive(): Live {
  return useContext(Ctx);
}
