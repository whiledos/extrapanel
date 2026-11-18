import { CircleCheck, CircleDashed, CircleX, SkipForward, Undo2 } from "lucide-react";
import type { JobState, StepState } from "../lib/api";
import { useI18n } from "../lib/i18n";
import { Badge, Spinner } from "./kit";

export function JobStateBadge({ state }: { state: JobState }) {
  const { t } = useI18n();
  const tone = state === "succeeded" ? "ok" : state === "running" ? "accent" : state === "queued" ? "neutral" : state === "rolled_back" ? "warn" : "danger";
  return (
    <Badge tone={tone}>
      {state === "running" && <Spinner className="size-3" />}
      {t(`jobs.state.${state}`)}
    </Badge>
  );
}

export function StepIcon({ state, className = "size-4" }: { state: StepState; className?: string }) {
  switch (state) {
    case "running":
      return <Spinner className={`${className} text-accent-ink`} />;
    case "succeeded":
      return <CircleCheck className={`${className} text-ok`} aria-label="done" />;
    case "failed":
    case "interrupted":
      return <CircleX className={`${className} text-danger`} aria-label="failed" />;
    case "rolled_back":
      return <Undo2 className={`${className} text-warn`} aria-label="rolled back" />;
    case "skipped":
      return <SkipForward className={`${className} text-muted`} aria-label="skipped" />;
    default:
      return <CircleDashed className={`${className} text-muted`} aria-label="waiting" />;
  }
}
