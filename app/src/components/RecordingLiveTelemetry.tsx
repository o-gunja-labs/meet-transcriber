import { memo, type ReactNode } from "react";
import { Clock } from "lucide-react";
import { formatDuration } from "../lib/format";
import { api } from "../lib/ipc";
import {
  useRecordingElapsedSec,
  useRecordingLevels,
  useRecordingSilenceSec,
} from "../lib/recordingStore";
import { Button } from "./ui/button";

/** Изолированный 1 Гц таймер длительности текущей записи. */
export const RecordingElapsed = memo(function RecordingElapsed({
  className = "",
}: {
  className?: string;
}) {
  const elapsedSec = useRecordingElapsedSec();
  return <span className={className}>{formatDuration(elapsedSec)}</span>;
});

/** Изолированный 10 Гц индикатор уровня дорожки (анимация через GPU `scaleX`, без layout). */
export const LiveTrackMeter = memo(function LiveTrackMeter({
  kind,
  icon,
  label,
  ok,
  barWidthClass = "w-11",
}: {
  kind: "mic" | "sys";
  icon?: ReactNode;
  label?: string;
  ok: boolean;
  barWidthClass?: string;
}) {
  const levels = useRecordingLevels();
  const level = kind === "mic" ? levels.mic_level : levels.sys_level;
  const ratio = ok ? Math.min(1, Math.max(0.06, Math.sqrt(Math.max(0, level)) * 1.4)) : 0;

  return (
    <div className="flex items-center gap-1.5 text-[11px] text-muted">
      {icon && <span className={ok ? "text-foreground/75" : "text-muted/45"}>{icon}</span>}
      {label && <span>{label}</span>}
      <div className={`h-1.5 ${barWidthClass} overflow-hidden rounded-full bg-surface-secondary`}>
        <div
          className={`h-full w-full origin-left rounded-full transition-transform duration-75 will-change-transform ${
            ok ? "bg-emerald-500" : "bg-muted/30"
          }`}
          style={{ transform: `scaleX(${ratio})` }}
        />
      </div>
    </div>
  );
});

/** Изолированный 1 Гц баннер обратного отсчёта автозавершения при тишине. */
export const AutoStopSilenceBanner = memo(function AutoStopSilenceBanner({
  autoStopMinutes,
}: {
  autoStopMinutes: number;
}) {
  const elapsedSec = useRecordingElapsedSec();
  const silentSec = useRecordingSilenceSec();
  const silenceLimitS = autoStopMinutes > 0 ? autoStopMinutes * 60 : 0;
  const remaining =
    silenceLimitS > 0 && elapsedSec >= 60 ? silenceLimitS - silentSec : null;

  if (remaining === null || remaining <= 0 || remaining > 60) return null;

  return (
    <div className="mt-2.5 flex flex-wrap items-center justify-between gap-2 rounded-xl border border-amber-500/35 bg-amber-500/12 px-3.5 py-2 text-xs text-amber-900 dark:text-amber-200">
      <div className="flex items-center gap-2">
        <Clock className="h-3.5 w-3.5 shrink-0" />
        <span>
          На дорожках давно нет речи. Запись завершится и сохранится через{" "}
          <strong className="font-mono tabular-nums">
            {Math.max(1, Math.ceil(remaining))} с
          </strong>
          .
        </span>
      </div>
      <Button
        size="sm"
        variant="secondary"
        onClick={() => api.extendRecordingSilence().catch(() => {})}
        className="h-7 rounded-lg px-2.5 text-xs"
      >
        Не останавливать
      </Button>
    </div>
  );
});
