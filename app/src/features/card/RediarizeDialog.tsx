import { useEffect, useRef, useState } from "react";
import * as DialogPrimitive from "@radix-ui/react-dialog";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { CheckCircle2, Play, RefreshCw, Undo2, Users, X } from "lucide-react";
import { Button } from "../../components/ui/button";
import { InfoTip } from "../../components/ui/info-tip";
import { Slider } from "../../components/ui/slider";
import { Spinner } from "../../components/ui/spinner";
import { formatDuration, formatShortDuration, speakerBadgeClass } from "../../lib/format";
import { api } from "../../lib/ipc";
import { useJobsStore } from "../../lib/jobsStore";
import { playClock, useUiStore } from "../../lib/store";
import type { Segment } from "../../lib/types";

interface Props {
  open: boolean;
  recordingId: string;
  defaultThreshold: number;
  currentSpeakerCount: number;
  hasAudio: boolean;
  segments: Segment[];
  onOpenChange: (open: boolean) => void;
  onUpdated: () => void;
}

type Phase = "setup" | "working" | "result";

export function RediarizeDialog({
  open,
  recordingId,
  defaultThreshold,
  currentSpeakerCount,
  hasAudio,
  segments,
  onOpenChange,
  onUpdated,
}: Props) {
  const qc = useQueryClient();
  const showToast = useUiStore((s) => s.showToast);
  const activeJob = useJobsStore((s) => s.jobs[recordingId]);

  const [phase, setPhase] = useState<Phase>("setup");
  const [forceAudio, setForceAudio] = useState(false);
  const [thresholdPct, setThresholdPct] = useState<number>(
    Math.round(defaultThreshold * 100),
  );
  const [beforeCount, setBeforeCount] = useState(currentSpeakerCount);
  const [startedJobId, setStartedJobId] = useState<string | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const prevOpenRef = useRef(false);

  const speakersQ = useQuery({
    queryKey: ["recording-speakers", recordingId],
    queryFn: () => api.listRecordingSpeakers(recordingId),
    enabled: open && phase === "result",
  });

  useEffect(() => {
    if (open && !prevOpenRef.current) {
      setErr(null);
      setThresholdPct(Math.round(defaultThreshold * 100));
      setBeforeCount(currentSpeakerCount);
      if (
        activeJob &&
        activeJob.kind === "rediarize" &&
        (activeJob.status === "queued" || activeJob.status === "running")
      ) {
        setStartedJobId(activeJob.id);
        setPhase("working");
      } else {
        setStartedJobId(null);
        setPhase("setup");
      }
    }
    prevOpenRef.current = open;
  }, [activeJob, currentSpeakerCount, defaultThreshold, open]);

  // Отслеживаем завершение запущенной задачи
  useEffect(() => {
    if (!open || phase !== "working" || !startedJobId) return;
    if (!activeJob || activeJob.id !== startedJobId) return;
    if (activeJob.status === "done") {
      setPhase("result");
      onUpdated();
      qc.invalidateQueries({ queryKey: ["recording-speakers", recordingId] });
    } else if (activeJob.status === "failed") {
      setErr(activeJob.error || activeJob.message || "Ошибка переразделения");
      setPhase("setup");
    } else if (activeJob.status === "cancelled") {
      setPhase("setup");
    }
  }, [activeJob, onUpdated, open, phase, qc, recordingId, startedJobId]);

  const startMut = useMutation({
    mutationFn: () =>
      api.rediarizeRecording(recordingId, thresholdPct / 100, forceAudio),
    onSuccess: (job) => {
      setErr(null);
      setStartedJobId(job.id);
      useJobsStore.getState().upsertJob(job);
      if (job.status === "done") {
        setPhase("result");
        onUpdated();
        qc.invalidateQueries({ queryKey: ["recording-speakers", recordingId] });
      } else {
        setPhase("working");
      }
    },
    onError: (e) => setErr(String(e)),
  });

  const cancelMut = useMutation({
    mutationFn: () => api.cancelJob(recordingId),
    onSuccess: () => {
      setPhase("setup");
      showToast("Переразделение отменено", "info");
    },
  });

  const undoMut = useMutation({
    mutationFn: () => api.undoSpeakerEdit(recordingId),
    onSuccess: () => {
      onUpdated();
      qc.invalidateQueries({ queryKey: ["recording-speakers", recordingId] });
      showToast("Прежняя разметка спикеров восстановлена", "success");
      onOpenChange(false);
    },
    onError: (e) => setErr(String(e)),
  });

  const sampleStartOf = (name: string) =>
    segments.find((s) => (s.speaker || "Собеседник") === name)?.start;

  const isRunning =
    phase === "working" &&
    (activeJob?.status === "queued" || activeJob?.status === "running");

  return (
    <DialogPrimitive.Root open={open} onOpenChange={onOpenChange}>
      <DialogPrimitive.Portal>
        <DialogPrimitive.Overlay className="meet-fade-in fixed inset-0 z-50 bg-black/45 backdrop-blur-[2px]" />
        <DialogPrimitive.Content className="meet-popover fixed left-1/2 top-1/2 z-50 flex max-h-[84vh] w-full max-w-lg -translate-x-1/2 -translate-y-1/2 flex-col overflow-hidden rounded-2xl border border-border/80 bg-surface shadow-2xl outline-none">
          <div className="flex items-start justify-between gap-3 border-b border-separator/70 px-5 py-4">
            <div className="flex items-center gap-2.5">
              <div className="flex h-8 w-8 shrink-0 items-center justify-center rounded-xl bg-accent/15 text-accent">
                <Users className="h-4 w-4" />
              </div>
              <div>
                <DialogPrimitive.Title className="text-[15px] font-semibold tracking-tight text-foreground">
                  Переразделить на спикеров
                </DialogPrimitive.Title>
                <DialogPrimitive.Description className="mt-0.5 text-xs text-muted">
                  Обновляет разметку голосов без повторной расшифровки текста
                </DialogPrimitive.Description>
              </div>
            </div>
            <button
              type="button"
              onClick={() => onOpenChange(false)}
              aria-label="Закрыть окно"
              className="rounded-lg p-1 text-muted hover:bg-surface-secondary hover:text-foreground"
            >
              <X className="h-4 w-4" />
            </button>
          </div>

          <div className="flex-1 space-y-4 overflow-y-auto px-5 py-4">
            {phase === "setup" && (
              <>
                <div className="space-y-2">
                  <div className="text-xs font-medium text-foreground">Режим расчёта</div>
                  <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
                    <button
                      type="button"
                      onClick={() => setForceAudio(false)}
                      className={`rounded-xl border p-3 text-left transition-colors ${
                        !forceAudio
                          ? "border-accent/65 bg-accent/8"
                          : "border-border/70 bg-surface-secondary/35 hover:bg-surface-secondary/65"
                      }`}
                    >
                      <div className="text-xs font-semibold text-foreground">
                        Быстро
                      </div>
                      <p className="mt-1 text-[11px] leading-snug text-muted">
                        Пересверяет голоса с обновлённой базой за пару секунд
                      </p>
                    </button>
                    <button
                      type="button"
                      onClick={() => setForceAudio(true)}
                      className={`rounded-xl border p-3 text-left transition-colors ${
                        forceAudio
                          ? "border-accent/65 bg-accent/8"
                          : "border-border/70 bg-surface-secondary/35 hover:bg-surface-secondary/65"
                      }`}
                    >
                      <div className="text-xs font-semibold text-foreground">
                        Полный по аудио
                      </div>
                      <p className="mt-1 text-[11px] leading-snug text-muted">
                        Заново разделяет голоса по исходной аудиозаписи
                      </p>
                    </button>
                  </div>
                </div>

                <div className="space-y-2 rounded-xl border border-border/65 bg-surface-secondary/35 p-3.5">
                  <div className="flex items-center justify-between text-xs">
                    <span className="flex items-center gap-1.5 font-medium text-foreground">
                      <span>Точность узнавания голосов</span>
                      <InfoTip text="Если разные люди слились в одного — сдвиньте правее. Если одного человека разбило на двоих — левее." />
                    </span>
                    <span className="font-mono text-[11.5px] font-semibold tabular-nums text-accent">
                      {thresholdPct}%
                      {thresholdPct === Math.round(defaultThreshold * 100)
                        ? " (как в настройках)"
                        : ""}
                    </span>
                  </div>
                  <Slider
                    aria-label="Порог узнавания голосов"
                    min={45}
                    max={90}
                    step={1}
                    value={[thresholdPct]}
                    onValueChange={([v]) => {
                      if (typeof v === "number") setThresholdPct(v);
                    }}
                  />
                  <div className="flex justify-between text-[10.5px] text-muted">
                    <span>Ниже (узнаёт свободнее)</span>
                    <span>Выше (строже совпадение)</span>
                  </div>
                </div>

                <p className="text-[11.5px] leading-relaxed text-muted">
                  Перед обновлением сохраняется резервная копия — если результат не подойдёт, его можно откатить в один клик прямо здесь или в панели «Спикеры».
                </p>

                {err && (
                  <div className="rounded-xl border border-danger/35 bg-danger/10 px-3 py-2 text-xs text-danger">
                    {err}
                  </div>
                )}
              </>
            )}

            {phase === "working" && (
              <div className="space-y-3 py-6">
                <div className="flex items-center justify-between text-xs">
                  <span className="flex items-center gap-2 font-medium text-foreground">
                    <Spinner size="sm" />
                    {activeJob?.message || "Переразделение спикеров…"}
                  </span>
                  <span className="font-mono text-xs tabular-nums text-muted">
                    {activeJob?.percent ?? 0}%
                  </span>
                </div>
                <div className="h-2 w-full overflow-hidden rounded-full bg-surface-tertiary">
                  <div
                    className="h-full rounded-full bg-accent transition-[width] duration-300"
                    style={{ width: `${Math.max(4, activeJob?.percent ?? 10)}%` }}
                  />
                </div>
                <p className="text-[11.5px] text-muted">
                  Окно можно скрыть — расчёт продолжится в фоне.
                </p>
              </div>
            )}

            {phase === "result" && (
              <div className="space-y-3">
                <div className="flex items-center gap-2 rounded-xl border border-emerald-500/30 bg-emerald-500/10 px-3.5 py-2.5 text-xs font-medium text-emerald-700 dark:text-emerald-400">
                  <CheckCircle2 className="h-4 w-4 shrink-0" />
                  <span>
                    Готово: было спикеров {beforeCount}, стало{" "}
                    {speakersQ.data?.speakers.length ?? beforeCount}
                  </span>
                </div>

                {speakersQ.isLoading ? (
                  <div className="flex items-center justify-center py-8">
                    <Spinner size="sm" />
                  </div>
                ) : (
                  <ul className="space-y-2">
                    {(speakersQ.data?.speakers ?? []).map((spk) => {
                      const start = sampleStartOf(spk.name);
                      return (
                        <li
                          key={spk.name}
                          className="rounded-xl border border-border/60 bg-surface-secondary/35 p-3 text-xs"
                        >
                          <div className="flex items-center justify-between gap-2">
                            <span className="flex min-w-0 items-center gap-1.5">
                              <span
                                className={`flex h-5 w-5 shrink-0 items-center justify-center rounded-full text-[10px] font-semibold ${speakerBadgeClass(
                                  spk.name,
                                )}`}
                              >
                                {spk.name.slice(0, 1).toUpperCase()}
                              </span>
                              <span className="truncate font-semibold text-foreground">
                                {spk.name}
                              </span>
                            </span>
                            <span className="font-mono text-[11px] tabular-nums text-muted">
                              {spk.share_pct}% ({formatShortDuration(spk.duration_s)}, реплик: {spk.segment_count})
                            </span>
                          </div>
                          {spk.sample_quote && (
                            <div className="mt-2 flex items-start gap-2">
                              {hasAudio && start !== undefined && (
                                <button
                                  type="button"
                                  onClick={() => playClock.seek(start)}
                                  aria-label={`Прослушать «${spk.name}»`}
                                  className="mt-0.5 flex h-5 w-5 shrink-0 items-center justify-center rounded-full bg-accent/15 text-accent hover:bg-accent hover:text-accent-foreground"
                                >
                                  <Play className="h-2.5 w-2.5 translate-x-[0.5px] fill-current" />
                                </button>
                              )}
                              <p className="line-clamp-2 flex-1 text-[11px] italic text-muted">
                                «{spk.sample_quote}»
                                {start !== undefined ? ` (${formatDuration(start)})` : ""}
                              </p>
                            </div>
                          )}
                        </li>
                      );
                    })}
                  </ul>
                )}
              </div>
            )}
          </div>

          <div className="flex items-center justify-between gap-2 border-t border-separator/70 bg-surface-secondary/30 px-5 py-3.5">
            {phase === "result" ? (
              <>
                <Button
                  size="sm"
                  variant="ghost"
                  disabled={undoMut.isPending}
                  onClick={() => undoMut.mutate()}
                  className="h-8 gap-1.5 rounded-xl px-3 text-xs text-muted hover:text-foreground"
                >
                  <Undo2 className="h-3.5 w-3.5" />
                  Отменить изменения
                </Button>
                <div className="flex items-center gap-2">
                  <Button
                    size="sm"
                    variant="secondary"
                    onClick={() => setPhase("setup")}
                    className="h-8 rounded-xl px-3 text-xs"
                  >
                    Другие параметры
                  </Button>
                  <Button
                    size="sm"
                    variant="default"
                    onClick={() => onOpenChange(false)}
                    className="h-8 rounded-xl px-4 text-xs"
                  >
                    Готово
                  </Button>
                </div>
              </>
            ) : phase === "working" ? (
              <>
                <Button
                  size="sm"
                  variant="ghost"
                  disabled={!isRunning || cancelMut.isPending}
                  onClick={() => cancelMut.mutate()}
                  className="h-8 rounded-xl px-3 text-xs text-danger hover:bg-danger/10 hover:text-danger"
                >
                  Отменить расчёт
                </Button>
                <Button
                  size="sm"
                  variant="secondary"
                  onClick={() => onOpenChange(false)}
                  className="h-8 rounded-xl px-4 text-xs"
                >
                  Скрыть
                </Button>
              </>
            ) : (
              <>
                <span />
                <div className="flex items-center gap-2">
                  <Button
                    size="sm"
                    variant="secondary"
                    onClick={() => onOpenChange(false)}
                    className="h-8 rounded-xl px-3.5 text-xs"
                  >
                    Отмена
                  </Button>
                  <Button
                    size="sm"
                    variant="default"
                    disabled={startMut.isPending}
                    onClick={() => startMut.mutate()}
                    className="h-8 gap-1.5 rounded-xl px-4 text-xs"
                  >
                    <RefreshCw
                      className={`h-3.5 w-3.5 ${startMut.isPending ? "animate-spin" : ""}`}
                    />
                    Запустить
                  </Button>
                </div>
              </>
            )}
          </div>
        </DialogPrimitive.Content>
      </DialogPrimitive.Portal>
    </DialogPrimitive.Root>
  );
}
