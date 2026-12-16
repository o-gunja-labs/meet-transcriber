import { useEffect, useState } from "react";
import { AlertCircle, CheckCircle2, Circle } from "lucide-react";
import { Spinner } from "./ui/spinner";
import type { JobInfo } from "../lib/types";

export interface PipelineStepDef {
  id: string;
  label: string;
  status: "done" | "active" | "pending";
}

export interface PipelineViewModel {
  steps: PipelineStepDef[];
  currentStepIndex: number;
  totalSteps: number;
  headline: string;
  counterText: string | null;
  textReadyHint: boolean;
}

const COUNTER_RE = /\((\d+)\/(\d+)\)/;

function extractCounter(message: string): { done: number; total: number } | null {
  const m = COUNTER_RE.exec(message);
  if (!m) return null;
  return { done: Number(m[1]), total: Number(m[2]) };
}

/**
 * Рассчитать понятное поэтапное состояние пайплайна для `transcribe` и `rediarize`.
 * Показывает пользователю каждый этап отдельно, чтобы было ясно: распознавание текста
 * занимает считанные секунды, а дальше идёт определение голосов спикеров.
 */
export function buildPipelineView(job: JobInfo): PipelineViewModel {
  const isRediarize = job.kind === "rediarize";
  const stage = job.stage || (job.status === "queued" ? "queued" : "load");
  const counter = extractCounter(job.message || "");

  if (isRediarize) {
    // 2 этапа: Подготовка -> Сверка голосов
    const stageIdx =
      stage === "done"
        ? 2
        : stage === "diarize"
          ? 1
          : stage === "load" || stage === "decode"
            ? 0
            : -1;

    const defs: { id: string; label: string }[] = [
      { id: "prep", label: "Подготовка" },
      { id: "diarize", label: "Спикеры и голоса" },
    ];
    const steps: PipelineStepDef[] = defs.map((d, idx) => ({
      ...d,
      status:
        stageIdx > idx ? "done" : stageIdx === idx ? "active" : "pending",
    }));

    let headline = "В очереди на переразделение спикеров";
    let counterText: string | null = null;
    if (stage === "load") headline = "Загружаю модели разделения спикеров";
    else if (stage === "decode") headline = "Декодирую аудиодорожку";
    else if (stage === "diarize") {
      headline = "Сверяю голоса участников";
      if (counter) counterText = `${counter.done} из ${counter.total}`;
    } else if (stage === "done") {
      headline = "Спикеры обновлены";
    }

    return {
      steps,
      currentStepIndex: Math.max(0, Math.min(stageIdx, defs.length - 1)),
      totalSteps: defs.length,
      headline,
      counterText,
      textReadyHint: false,
    };
  }

  // transcribe: 3 этапа (Подготовка -> Текст речи -> Спикеры)
  const stageIdx =
    stage === "done"
      ? 3
      : stage === "diarize"
        ? 2
        : stage === "asr"
          ? 1
          : stage === "load" || stage === "decode"
            ? 0
            : -1;

  const defs: { id: string; label: string }[] = [
    { id: "prep", label: "Подготовка" },
    { id: "asr", label: "Текст речи" },
    { id: "diarize", label: "Спикеры" },
  ];
  const steps: PipelineStepDef[] = defs.map((d, idx) => ({
    ...d,
    status: stageIdx > idx ? "done" : stageIdx === idx ? "active" : "pending",
  }));

  let headline = "В очереди на расшифровку";
  let counterText: string | null = null;
  if (stage === "load") {
    headline = "Загружаю модели распознавания";
  } else if (stage === "decode") {
    headline = "Декодирую аудиодорожки";
  } else if (stage === "asr") {
    headline = "Распознаю текст речи";
    if (counter) counterText = `фрагмент ${counter.done} из ${counter.total}`;
  } else if (stage === "diarize") {
    headline = "Определяю голоса спикеров";
    if (counter) counterText = `отрезок ${counter.done} из ${counter.total}`;
  } else if (stage === "done") {
    headline = "Расшифровка завершена";
  }

  return {
    steps,
    currentStepIndex: Math.max(0, Math.min(stageIdx, defs.length - 1)),
    totalSteps: defs.length,
    headline,
    counterText,
    textReadyHint: stage === "diarize",
  };
}

/** Краткая поэтапная подпись для компактного тоста ActivityDock. */
export function formatDockJobLabel(job: JobInfo): string {
  if (job.status === "queued") {
    return job.kind === "rediarize"
      ? "В очереди на разделение спикеров"
      : "В очереди на расшифровку";
  }
  const vm = buildPipelineView(job);
  const stepNum = vm.currentStepIndex + 1;
  const activeStep = vm.steps[vm.currentStepIndex]?.label ?? vm.headline;
  const base = `Этап ${stepNum} из ${vm.totalSteps}: ${activeStep}`;
  return vm.textReadyHint ? `${base} (текст готов)` : base;
}

interface Props {
  job: JobInfo;
  onCancel?: () => void;
  compact?: boolean;
}

export function PipelineProgress({ job, onCancel, compact = false }: Props) {
  const isRunning = job.status === "queued" || job.status === "running";
  const isFailed = job.status === "failed";
  const vm = buildPipelineView(job);

  const [startedAt] = useState(() => Date.now());
  const [elapsedSec, setElapsedSec] = useState(0);

  useEffect(() => {
    if (!isRunning) return;
    setElapsedSec(Math.max(0, Math.floor((Date.now() - startedAt) / 1000)));
    const id = window.setInterval(() => {
      setElapsedSec(Math.max(0, Math.floor((Date.now() - startedAt) / 1000)));
    }, 1000);
    return () => window.clearInterval(id);
  }, [isRunning, startedAt]);

  if (isFailed) {
    return (
      <div className="mt-3 flex items-center gap-2 rounded-xl border border-danger/30 bg-danger/8 px-3.5 py-2.5 text-xs text-danger">
        <AlertCircle className="h-4 w-4 shrink-0" />
        <span className="min-w-0 flex-1 truncate font-medium">
          {job.error || job.message || "Ошибка обработки"}
        </span>
      </div>
    );
  }

  const pct = Math.max(0, Math.min(100, job.percent));
  const elapsedLabel =
    elapsedSec < 60
      ? `${elapsedSec} с`
      : `${Math.floor(elapsedSec / 60)} м ${String(elapsedSec % 60).padStart(2, "0")} с`;

  return (
    <div
      className={
        compact
          ? "space-y-3"
          : "mt-3 space-y-2.5 rounded-xl border border-border/70 bg-surface/95 px-3.5 py-3 text-xs shadow-2xs"
      }
    >
      {/* Верхняя строка: текущий этап + бейдж «Текст готов» + процент / таймер / отмена */}
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex min-w-0 flex-wrap items-center gap-2">
          <Spinner size="sm" className="h-3.5 w-3.5 shrink-0" />
          <span className="font-medium text-foreground">{vm.headline}</span>
          {vm.counterText && (
            <span className="rounded-md bg-surface-secondary px-1.5 py-0.5 font-mono text-[10.5px] tabular-nums text-muted">
              {vm.counterText}
            </span>
          )}
          {vm.textReadyHint && (
            <span className="inline-flex items-center gap-1 rounded-full bg-emerald-500/12 px-2 py-0.5 text-[10.5px] font-medium text-emerald-700 dark:text-emerald-400">
              <CheckCircle2 className="h-3 w-3" />
              Текст уже можно читать
            </span>
          )}
        </div>

        <div className="flex shrink-0 items-center gap-2">
          {elapsedSec > 0 && (
            <span className="font-mono text-[11px] tabular-nums text-muted/80">
              {elapsedLabel}
            </span>
          )}
          <span className="font-mono text-[11.5px] font-semibold tabular-nums text-foreground">
            {pct}%
          </span>
          {onCancel && (
            <button
              type="button"
              onClick={onCancel}
              className="rounded-md px-1.5 py-0.5 text-[11px] text-muted transition-colors hover:bg-surface-secondary hover:text-danger"
            >
              Отменить
            </button>
          )}
        </div>
      </div>

      {/* Пошаговый маршрут этапов */}
      <div className="flex flex-wrap items-center gap-1.5" aria-label="Этапы обработки">
        {vm.steps.map((step, idx) => {
          const isDone = step.status === "done";
          const isActive = step.status === "active";
          return (
            <div key={step.id} className="flex items-center gap-1.5">
              <div
                className={`inline-flex items-center gap-1.5 rounded-lg px-2 py-1 text-[11px] transition-colors ${
                  isDone
                    ? "bg-emerald-500/10 font-medium text-emerald-700 dark:text-emerald-400"
                    : isActive
                      ? "bg-accent/12 font-medium text-foreground ring-1 ring-accent/30"
                      : "bg-surface-secondary/50 text-muted/75"
                }`}
              >
                {isDone ? (
                  <CheckCircle2 className="h-3 w-3 shrink-0" />
                ) : isActive ? (
                  <Spinner size="sm" className="h-3 w-3 shrink-0" />
                ) : (
                  <Circle className="h-2.5 w-2.5 shrink-0 opacity-50" />
                )}
                <span>{step.label}</span>
              </div>
              {idx < vm.steps.length - 1 && (
                <span
                  aria-hidden="true"
                  className={`h-px w-3 rounded-full transition-colors ${
                    isDone ? "bg-emerald-500/50" : "bg-border/70"
                  }`}
                />
              )}
            </div>
          );
        })}
      </div>

      {/* Общая шкала прогресса */}
      <div className="h-1.5 w-full overflow-hidden rounded-full bg-surface-tertiary">
        {job.status === "queued" ? (
          <div className="meet-indeterminate h-full w-1/3 rounded-full bg-accent/80" />
        ) : (
          <div
            style={{ width: `${Math.max(3, pct)}%` }}
            className="h-full rounded-full bg-accent transition-[width] duration-300"
          />
        )}
      </div>
    </div>
  );
}
