import { useMemo, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Check,
  CheckCircle2,
  Cpu,
  Download,
  Gauge,
  HardDrive,
  Sparkles,
  Trash2,
  Zap,
} from "lucide-react";
import { Button } from "../../components/ui/button";
import { ConfirmDialog } from "../../components/ui/confirm-dialog";
import { InfoTip } from "../../components/ui/info-tip";
import { Spinner } from "../../components/ui/spinner";
import { Tooltip, TooltipContent, TooltipTrigger } from "../../components/ui/tooltip";
import { api } from "../../lib/ipc";
import { useJobsStore } from "../../lib/jobsStore";
import type { AsrPreset, ModelStatus } from "../../lib/types";

interface Props {
  activePreset?: AsrPreset | string;
  onSelectPreset?: (preset: AsrPreset) => void;
}

type FamilyFilter = "all" | "gigaam" | "parakeet" | "whisper";

function formatModelSize(mb: number): string {
  if (mb >= 1024) {
    return `${(mb / 1024).toFixed(1)} ГБ`;
  }
  return `${mb} МБ`;
}

function formatDiskBytes(bytes: number): string {
  if (bytes >= 1024 * 1024 * 1024) {
    return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} ГБ`;
  }
  return `${Math.round(bytes / (1024 * 1024))} МБ`;
}

function speedBadge(speed: string): { label: string; className: string } | null {
  switch (speed) {
    case "ultra":
      return {
        label: "Сверхбыстрая",
        className: "bg-emerald-500/12 text-emerald-700 dark:text-emerald-400",
      };
    case "fast":
      return {
        label: "Быстрая",
        className: "bg-sky-500/12 text-sky-700 dark:text-sky-400",
      };
    case "balanced":
      return {
        label: "Сбалансированная",
        className: "bg-amber-500/12 text-amber-700 dark:text-amber-400",
      };
    case "accurate":
      return {
        label: "Максимальная точность",
        className: "bg-violet-500/12 text-violet-700 dark:text-violet-400",
      };
    default:
      return null;
  }
}

export function ModelsCatalog({ activePreset, onSelectPreset }: Props) {
  const qc = useQueryClient();
  const [family, setFamily] = useState<FamilyFilter>("all");
  const [deleteTarget, setDeleteTarget] = useState<ModelStatus | null>(null);

  const { data: models = [], isLoading } = useQuery({
    queryKey: ["models"],
    queryFn: api.listModels,
    staleTime: 10_000,
  });
  const downloads = useJobsStore((s) => s.downloads);

  const deleteMut = useMutation({
    mutationFn: (id: string) => api.deleteModel(id),
    onSuccess: () => {
      setDeleteTarget(null);
      qc.invalidateQueries({ queryKey: ["models"] });
      qc.invalidateQueries({ queryKey: ["settings"] });
      qc.invalidateQueries({ queryKey: ["diagnostics"] });
    },
  });

  const asrModels = useMemo(
    () => models.filter((m) => m.group === "asr"),
    [models],
  );
  const systemModels = useMemo(
    () => models.filter((m) => m.group !== "asr"),
    [models],
  );

  const filteredAsr = useMemo(() => {
    if (family === "all") return asrModels;
    return asrModels.filter((m) => m.family === family);
  }, [asrModels, family]);

  const familyCounts = useMemo(
    () => ({
      all: asrModels.length,
      gigaam: asrModels.filter((m) => m.family === "gigaam").length,
      parakeet: asrModels.filter((m) => m.family === "parakeet").length,
      whisper: asrModels.filter((m) => m.family === "whisper").length,
    }),
    [asrModels],
  );

  const missingRequired = models.filter((m) => m.required && !m.installed);
  const installedCount = models.filter((m) => m.installed).length;
  const totalBytesOnDisk = models.reduce((acc, m) => acc + m.disk_bytes, 0);

  if (isLoading) {
    return (
      <div className="flex justify-center py-6">
        <Spinner size="sm" />
      </div>
    );
  }

  const tabs: { id: FamilyFilter; label: string; count: number }[] = [
    { id: "all", label: "Все", count: familyCounts.all },
    { id: "gigaam", label: "GigaAM", count: familyCounts.gigaam },
    { id: "parakeet", label: "Parakeet", count: familyCounts.parakeet },
    { id: "whisper", label: "Whisper", count: familyCounts.whisper },
  ];

  return (
    <div className="space-y-4">
      {/* Каталог моделей распознавания речи */}
      <section className="overflow-hidden rounded-2xl border border-border/70 bg-surface-secondary/35">
        <div className="flex flex-wrap items-center justify-between gap-3 border-b border-separator/60 px-4 py-3">
          <div>
            <div className="flex items-center gap-1.5 text-xs font-semibold text-foreground/95">
              <span>Модели распознавания речи (ONNX)</span>
              <InfoTip text="Все модели работают локально через ONNX без Python и токенов Hugging Face. GigaAM оптимальна для русского, Parakeet TDT и Whisper — для многоязычных встреч." />
            </div>
            <div className="mt-0.5 flex flex-wrap items-center gap-2 text-[11px] text-muted">
              <span className="inline-flex items-center gap-1">
                <HardDrive className="h-3 w-3" />
                Установлено {installedCount} из {models.length}
              </span>
              <span className="rounded-md bg-surface px-1.5 py-0.5 font-mono text-[10.5px] tabular-nums text-foreground/85">
                {formatDiskBytes(totalBytesOnDisk)}
              </span>
            </div>
          </div>

          {missingRequired.length > 0 && (
            <Button
              size="sm"
              variant="default"
              className="h-7 gap-1.5 rounded-lg px-3 text-xs"
              onClick={() => api.downloadDefaultModels()}
            >
              <Download className="h-3.5 w-3.5" />
              Скачать базовый комплект (
              {formatModelSize(missingRequired.reduce((s, m) => s + m.size_mb, 0))})
            </Button>
          )}
        </div>

        {/* Фильтр по семействам */}
        <div className="flex flex-wrap items-center gap-1.5 border-b border-separator/50 bg-surface-secondary/30 px-4 py-2">
          {tabs.map((tab) => {
            const active = family === tab.id;
            return (
              <button
                key={tab.id}
                type="button"
                onClick={() => setFamily(tab.id)}
                className={`inline-flex items-center gap-1.5 rounded-lg px-2.5 py-1 text-xs font-medium transition-colors ${
                  active
                    ? "bg-surface text-foreground shadow-2xs ring-1 ring-border/70"
                    : "text-muted hover:bg-surface/60 hover:text-foreground"
                }`}
              >
                <span>{tab.label}</span>
                <span className="font-mono text-[10.5px] opacity-65 tabular-nums">
                  {tab.count}
                </span>
              </button>
            );
          })}
        </div>

        {/* Список ASR-моделей */}
        <div className="divide-y divide-separator/50">
          {filteredAsr.map((m) => {
            const dl = downloads[m.id];
            const pct =
              dl && dl.total_bytes > 0
                ? Math.min(100, Math.round((dl.downloaded_bytes * 100) / dl.total_bytes))
                : 0;
            const isSelected = activePreset === m.id;
            const spd = speedBadge(m.speed);

            return (
              <div
                key={m.id}
                className={`flex flex-col gap-2 px-4 py-3 transition-colors ${
                  isSelected ? "bg-accent/[0.06]" : "hover:bg-surface/35"
                }`}
              >
                <div className="flex items-start justify-between gap-4">
                  <div className="min-w-0 flex-1 space-y-1">
                    <div className="flex flex-wrap items-center gap-1.5">
                      <span className="text-[13px] font-medium text-foreground">
                        {m.title}
                      </span>
                      <span className="rounded-md bg-surface px-1.5 py-0.5 font-mono text-[10.5px] tabular-nums text-muted ring-1 ring-border/40">
                        {formatModelSize(m.size_mb)}
                      </span>
                      {spd && (
                        <span
                          className={`inline-flex items-center gap-1 rounded-md px-1.5 py-0.5 text-[10.5px] font-medium ${spd.className}`}
                        >
                          {m.speed === "ultra" ? (
                            <Zap className="h-2.5 w-2.5" />
                          ) : m.speed === "fast" ? (
                            <Gauge className="h-2.5 w-2.5" />
                          ) : (
                            <Sparkles className="h-2.5 w-2.5" />
                          )}
                          {spd.label}
                        </span>
                      )}
                    </div>

                    <p className="text-[11.5px] leading-relaxed text-muted">
                      {m.description}
                    </p>

                    {m.tags && m.tags.length > 0 && (
                      <div className="flex flex-wrap items-center gap-1 pt-0.5">
                        {m.tags.map((tag) => (
                          <span
                            key={tag}
                            className="rounded-md bg-surface/85 px-1.5 py-0.5 text-[10px] text-muted ring-1 ring-border/45"
                          >
                            {tag}
                          </span>
                        ))}
                      </div>
                    )}
                  </div>

                  <div className="flex shrink-0 items-center gap-1.5 pt-0.5">
                    {dl ? (
                      <span className="inline-flex items-center gap-1.5 rounded-lg bg-accent/12 px-2.5 py-1 text-xs font-medium tabular-nums text-accent">
                        <Spinner size="sm" className="h-3.5 w-3.5" />
                        {dl.stage === "extracting" ? "Распаковка…" : `${pct}%`}
                      </span>
                    ) : m.installed ? (
                      <>
                        {isSelected ? (
                          <span className="inline-flex items-center gap-1 rounded-lg bg-accent/15 px-2.5 py-1 text-xs font-medium text-accent">
                            <CheckCircle2 className="h-3.5 w-3.5" />
                            Активна
                          </span>
                        ) : onSelectPreset ? (
                          <Button
                            size="sm"
                            variant="secondary"
                            className="h-7 gap-1 rounded-lg px-2.5 text-xs"
                            onClick={() => onSelectPreset(m.id as AsrPreset)}
                          >
                            <Check className="h-3.5 w-3.5" />
                            Выбрать
                          </Button>
                        ) : (
                          <span className="inline-flex items-center gap-1 rounded-lg bg-emerald-500/12 px-2.5 py-1 text-xs font-medium text-emerald-600 dark:text-emerald-400">
                            <CheckCircle2 className="h-3.5 w-3.5" />
                            Готова
                          </span>
                        )}

                        {!m.required && (
                          <Tooltip>
                            <TooltipTrigger asChild>
                              <Button
                                size="icon-sm"
                                variant="ghost"
                                aria-label={`Удалить модель ${m.title}`}
                                onClick={() => setDeleteTarget(m)}
                                className="h-7 w-7 rounded-lg text-muted hover:text-danger"
                              >
                                <Trash2 className="h-3.5 w-3.5" />
                              </Button>
                            </TooltipTrigger>
                            <TooltipContent side="left">
                              Удалить с диска ({formatModelSize(m.size_mb)})
                            </TooltipContent>
                          </Tooltip>
                        )}
                      </>
                    ) : (
                      <Button
                        size="sm"
                        variant={isSelected ? "default" : "secondary"}
                        className="h-7 gap-1.5 rounded-lg px-2.5 text-xs"
                        onClick={() => api.downloadModel(m.id)}
                      >
                        <Download className="h-3.5 w-3.5" />
                        Скачать
                      </Button>
                    )}
                  </div>
                </div>

                {dl && (
                  <div className="h-1.5 w-full overflow-hidden rounded-full bg-surface-tertiary">
                    <div
                      style={{ width: `${dl.stage === "extracting" ? 100 : pct}%` }}
                      className={`h-full rounded-full bg-accent transition-all ${
                        dl.stage === "extracting" ? "animate-pulse" : ""
                      }`}
                    />
                  </div>
                )}
              </div>
            );
          })}
        </div>
      </section>

      {/* Системные модели VAD и диаризации */}
      {systemModels.length > 0 && (
        <section className="overflow-hidden rounded-2xl border border-border/70 bg-surface-secondary/35">
          <div className="flex items-center gap-2 border-b border-separator/60 px-4 py-2.5 text-xs font-semibold text-foreground/90">
            <Cpu className="h-3.5 w-3.5 text-muted" />
            <span>Детектор речи и разделение спикеров</span>
          </div>
          <div className="divide-y divide-separator/50 px-4">
            {systemModels.map((m) => {
              const dl = downloads[m.id];
              const pct =
                dl && dl.total_bytes > 0
                  ? Math.min(100, Math.round((dl.downloaded_bytes * 100) / dl.total_bytes))
                  : 0;
              return (
                <div key={m.id} className="flex flex-col gap-2 py-2.5">
                  <div className="flex items-center justify-between gap-4">
                    <div className="min-w-0">
                      <div className="flex items-center gap-2">
                        <span className="text-xs font-medium text-foreground">
                          {m.title}
                        </span>
                        <span className="rounded-md bg-surface px-1.5 py-0.5 font-mono text-[10px] tabular-nums text-muted">
                          {formatModelSize(m.size_mb)}
                        </span>
                      </div>
                      <p className="mt-0.5 text-[11px] text-muted">{m.description}</p>
                    </div>

                    <div className="shrink-0">
                      {m.installed ? (
                        <span className="inline-flex items-center gap-1 rounded-lg bg-emerald-500/12 px-2 py-0.5 text-[11px] font-medium text-emerald-600 dark:text-emerald-400">
                          <CheckCircle2 className="h-3 w-3" />
                          Готова
                        </span>
                      ) : dl ? (
                        <span className="text-xs font-medium tabular-nums text-accent">
                          {dl.stage === "extracting" ? "Распаковка…" : `${pct}%`}
                        </span>
                      ) : (
                        <Button
                          size="sm"
                          variant="secondary"
                          className="h-7 gap-1.5 rounded-lg px-2.5 text-xs"
                          onClick={() => api.downloadModel(m.id)}
                        >
                          <Download className="h-3.5 w-3.5" />
                          Скачать
                        </Button>
                      )}
                    </div>
                  </div>
                  {dl && (
                    <div className="h-1.5 w-full overflow-hidden rounded-full bg-surface-tertiary">
                      <div
                        style={{ width: `${dl.stage === "extracting" ? 100 : pct}%` }}
                        className={`h-full rounded-full bg-accent transition-all ${
                          dl.stage === "extracting" ? "animate-pulse" : ""
                        }`}
                      />
                    </div>
                  )}
                </div>
              );
            })}
          </div>
        </section>
      )}

      <ConfirmDialog
        open={Boolean(deleteTarget)}
        onOpenChange={(open) => !open && setDeleteTarget(null)}
        title={`Удалить модель «${deleteTarget?.title ?? ""}»?`}
        description={
          deleteTarget
            ? `Файлы модели (${formatModelSize(deleteTarget.size_mb)}) будут удалены с диска. Записи встреч и база голосов не пострадают — модель можно скачать снова в любой момент.`
            : ""
        }
        confirmLabel="Удалить модель"
        destructive
        pending={deleteMut.isPending}
        onConfirm={() => {
          if (deleteTarget) deleteMut.mutate(deleteTarget.id);
        }}
      />
    </div>
  );
}
