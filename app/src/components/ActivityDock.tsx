import { useEffect, useMemo, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { ChevronDown, ChevronUp, X } from "lucide-react";
import { Spinner } from "./ui/spinner";
import { Tooltip, TooltipContent, TooltipTrigger } from "./ui/tooltip";
import { useActivityStore } from "../lib/activityStore";
import { api } from "../lib/ipc";
import { useJobsStore } from "../lib/jobsStore";
import { useUiStore } from "../lib/store";
import type { RecordingSummary } from "../lib/types";

interface UnifiedTask {
  id: string;
  label: string;
  detail?: string;
  recordingId?: string;
  percent?: number;
  startedAt?: number;
  cancellableJobId?: string;
}

function formatElapsed(startedAt: number, now: number): string {
  const sec = Math.max(0, Math.floor((now - startedAt) / 1000));
  if (sec < 60) return `${sec} с`;
  const m = Math.floor(sec / 60);
  const s = sec % 60;
  return `${m} м ${String(s).padStart(2, "0")} с`;
}

function jobLabel(kind: string, status: string, message: string): string {
  if (message && message.trim().length > 0 && message.length <= 44) {
    return message;
  }
  if (status === "queued") {
    return kind === "rediarize"
      ? "В очереди на разделение спикеров"
      : "В очереди на расшифровку";
  }
  if (kind === "rediarize") return "Разделение спикеров";
  if (kind === "transcribe") return "Расшифровка записи";
  return "Обработка встречи";
}

export function ActivityDock() {
  const qc = useQueryClient();
  const items = useActivityStore((s) => s.items);
  const collapsed = useActivityStore((s) => s.collapsed);
  const setCollapsed = useActivityStore((s) => s.setCollapsed);

  const jobs = useJobsStore((s) => s.jobs);
  const downloads = useJobsStore((s) => s.downloads);

  const section = useUiStore((s) => s.section);
  const selectedRecordingId = useUiStore((s) => s.selectedId);
  const selectRecording = useUiStore((s) => s.selectRecording);
  const setSection = useUiStore((s) => s.setSection);
  const showToast = useUiStore((s) => s.showToast);

  const [cancellingId, setCancellingId] = useState<string | null>(null);
  const [now, setNow] = useState(() => Date.now());

  const titleByRecordingId = useMemo(() => {
    const map = new Map<string, string>();
    const cached = qc.getQueriesData<RecordingSummary[]>({ queryKey: ["recordings"] });
    for (const [, list] of cached) {
      if (!Array.isArray(list)) continue;
      for (const r of list) {
        if (r.id && r.title) map.set(r.id, r.title);
      }
    }
    return map;
  }, [qc, jobs, items]);

  const tasks = useMemo<UnifiedTask[]>(() => {
    const list: UnifiedTask[] = [];

    for (const item of items) {
      list.push({
        id: `act-${item.id}`,
        label: item.label,
        detail:
          item.detail ??
          (item.recordingId ? titleByRecordingId.get(item.recordingId) : undefined),
        recordingId: item.recordingId,
        startedAt: item.startedAt,
      });
    }

    for (const job of Object.values(jobs)) {
      if (job.status !== "queued" && job.status !== "running") continue;
      list.push({
        id: `job-${job.recording_id}`,
        label: jobLabel(job.kind, job.status, job.message),
        detail: titleByRecordingId.get(job.recording_id),
        recordingId: job.recording_id,
        percent: job.status === "running" ? Math.max(0, Math.min(100, job.percent)) : 0,
        cancellableJobId: job.recording_id,
      });
    }

    for (const dl of Object.values(downloads)) {
      if (dl.stage === "done") continue;
      const pct =
        dl.total_bytes > 0
          ? Math.min(100, Math.round((dl.downloaded_bytes * 100) / dl.total_bytes))
          : 0;
      list.push({
        id: `dl-${dl.model_id}`,
        label: dl.stage === "extracting" ? "Распаковка модели" : "Скачивание модели",
        detail: dl.model_id,
        percent: dl.stage === "extracting" ? 100 : pct,
      });
    }

    return list;
  }, [downloads, items, jobs, titleByRecordingId]);

  const hasTimed = tasks.some((t) => t.startedAt !== undefined);
  useEffect(() => {
    if (!hasTimed) return;
    setNow(Date.now());
    const id = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(id);
  }, [hasTimed]);

  if (tasks.length === 0) return null;

  const hasCardPlayerOffset = section === "recordings" && Boolean(selectedRecordingId);
  const bottomClass = hasCardPlayerOffset ? "bottom-24" : "bottom-4";

  const openTaskRecording = (recordingId?: string) => {
    if (!recordingId) return;
    setSection("recordings");
    selectRecording(recordingId);
  };

  const handleCancelJob = async (recordingId: string) => {
    if (cancellingId) return;
    setCancellingId(recordingId);
    try {
      await api.cancelJob(recordingId);
      showToast("Задача отменена", "info");
    } catch (e) {
      showToast(`Не удалось отменить задачу: ${String(e)}`, "error");
    } finally {
      setCancellingId(null);
    }
  };

  if (collapsed) {
    const first = tasks[0];
    return (
      <div className={`fixed right-5 z-40 ${bottomClass}`}>
        <Tooltip>
          <TooltipTrigger asChild>
            <button
              type="button"
              onClick={() => setCollapsed(false)}
              className="meet-dock-in flex items-center gap-2 rounded-full border border-border/80 bg-surface/95 px-3 py-1.5 text-xs font-medium text-foreground shadow-lg backdrop-blur-md transition-all duration-150 hover:bg-surface active:scale-[0.97]"
            >
              <Spinner size="sm" />
              <span className="max-w-[180px] truncate">
                {tasks.length === 1
                  ? first.label
                  : `Выполняется: ${tasks.length}`}
              </span>
              {tasks.length === 1 && first.percent !== undefined ? (
                <span className="font-mono text-[11px] tabular-nums text-muted">
                  {first.percent}%
                </span>
              ) : tasks.length === 1 && first.startedAt !== undefined ? (
                <span className="font-mono text-[11px] tabular-nums text-muted">
                  {formatElapsed(first.startedAt, now)}
                </span>
              ) : null}
              <ChevronUp className="h-3.5 w-3.5 text-muted" />
            </button>
          </TooltipTrigger>
          <TooltipContent side="top">Показать активные операции</TooltipContent>
        </Tooltip>
      </div>
    );
  }

  return (
    <div
      role="status"
      aria-live="polite"
      className={`meet-dock-in fixed right-5 z-40 w-80 max-w-[calc(100vw-2rem)] overflow-hidden rounded-2xl border border-border/80 bg-surface/96 shadow-xl backdrop-blur-md ${bottomClass}`}
    >
      <div className="flex items-center justify-between gap-2 border-b border-separator/60 px-3.5 py-2">
        <div className="flex items-center gap-2 text-xs font-semibold text-foreground">
          <Spinner size="sm" />
          <span>
            {tasks.length === 1 ? "Выполняется операция" : `Выполняется: ${tasks.length}`}
          </span>
        </div>
        <Tooltip>
          <TooltipTrigger asChild>
            <button
              type="button"
              aria-label="Свернуть панель операций"
              onClick={() => setCollapsed(true)}
              className="rounded-md p-1 text-muted transition-colors hover:bg-surface-secondary hover:text-foreground"
            >
              <ChevronDown className="h-3.5 w-3.5" />
            </button>
          </TooltipTrigger>
          <TooltipContent side="left">Свернуть</TooltipContent>
        </Tooltip>
      </div>

      <div className="max-h-60 divide-y divide-separator/50 overflow-y-auto">
        {tasks.map((task) => {
          const isClickable = Boolean(task.recordingId);
          return (
            <div key={task.id} className="space-y-1.5 px-3.5 py-2.5">
              <div className="flex items-start justify-between gap-2">
                <div className="min-w-0 flex-1">
                  {isClickable ? (
                    <button
                      type="button"
                      onClick={() => openTaskRecording(task.recordingId)}
                      className="block w-full truncate text-left text-xs font-medium text-foreground transition-colors hover:text-accent"
                    >
                      {task.label}
                    </button>
                  ) : (
                    <div className="truncate text-xs font-medium text-foreground">
                      {task.label}
                    </div>
                  )}
                  {task.detail && (
                    <div className="truncate text-[11px] text-muted">
                      {task.detail}
                    </div>
                  )}
                </div>

                <div className="flex shrink-0 items-center gap-1.5">
                  {task.percent !== undefined ? (
                    <span className="font-mono text-[11px] tabular-nums text-muted">
                      {task.percent}%
                    </span>
                  ) : task.startedAt !== undefined ? (
                    <span className="font-mono text-[11px] tabular-nums text-muted">
                      {formatElapsed(task.startedAt, now)}
                    </span>
                  ) : null}

                  {task.cancellableJobId && (
                    <Tooltip>
                      <TooltipTrigger asChild>
                        <button
                          type="button"
                          aria-label="Отменить задачу"
                          disabled={cancellingId === task.cancellableJobId}
                          onClick={() => handleCancelJob(task.cancellableJobId!)}
                          className="rounded-md p-0.5 text-muted transition-colors hover:bg-surface-secondary hover:text-danger disabled:opacity-40"
                        >
                          <X className="h-3.5 w-3.5" />
                        </button>
                      </TooltipTrigger>
                      <TooltipContent side="left">Отменить задачу</TooltipContent>
                    </Tooltip>
                  )}
                </div>
              </div>

              {task.percent !== undefined ? (
                <div className="h-1 w-full overflow-hidden rounded-full bg-surface-tertiary">
                  <div
                    style={{ width: `${Math.max(4, task.percent)}%` }}
                    className="h-full rounded-full bg-accent transition-[width] duration-300"
                  />
                </div>
              ) : (
                <div className="h-1 w-full overflow-hidden rounded-full bg-surface-tertiary">
                  <div className="meet-indeterminate h-full w-1/3 rounded-full bg-accent/80" />
                </div>
              )}
            </div>
          );
        })}
      </div>
    </div>
  );
}
