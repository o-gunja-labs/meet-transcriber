import { useEffect, useMemo, useState } from "react";
import * as DialogPrimitive from "@radix-ui/react-dialog";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  AlertTriangle,
  ArrowLeft,
  ArrowRight,
  CheckCircle2,
  Cpu,
  Download,
  HardDrive,
  Mic,
  ShieldCheck,
  Terminal,
  Trash2,
  X,
} from "lucide-react";
import { Button } from "./ui/button";
import { MeetRingMark } from "./MeetRingMark";
import { Checkbox } from "./ui/checkbox";
import { Spinner } from "./ui/spinner";
import { Switch } from "./ui/switch";
import { buildCleanupRows, formatStorageBytes } from "./LegacyCleanupDialog";
import { api } from "../lib/ipc";
import { useJobsStore } from "../lib/jobsStore";
import type {
  AsrPreset,
  LegacyCleanupReport,
  Settings,
} from "../lib/types";

interface Props {
  open: boolean;
  isMac: boolean;
  version: string;
  settings: Settings;
  recordingsCount: number;
  voicesCount: number;
  legacyReport: LegacyCleanupReport | null;
  cleaningLegacy: boolean;
  onCleanLegacy: (selectedIds: string[]) => void;
  onPatchSettings: (patch: Record<string, unknown>) => void;
  onOpenChange: (open: boolean) => void;
  onComplete: () => void;
}

const RECOMMENDED_ASR_CHOICES: {
  id: AsrPreset;
  title: string;
  note: string;
  size: string;
}[] = [
  {
    id: "gigaam-v4",
    title: "GigaAM-v4 RNN-T",
    note: "По умолчанию: лучшее качество RU + EN и словарь терминов",
    size: "248 МБ",
  },
  {
    id: "gigaam-v4-ctc",
    title: "GigaAM-v4 CTC",
    note: "Ускоренная RU + EN для максимальной скорости",
    size: "230 МБ",
  },
  {
    id: "parakeet-tdt-v3",
    title: "Parakeet TDT v3",
    note: "25 языков (RU + EN), в 5–8× быстрее Whisper",
    size: "466 МБ",
  },
  {
    id: "whisper-turbo-ru",
    title: "Whisper Turbo (RU fine-tune)",
    note: "Нативная ONNX-замена faster-whisper-russian из 0.6.8",
    size: "537 МБ",
  },
];

export function UpgradeWizardDialog({
  open,
  isMac,
  version,
  settings,
  recordingsCount,
  voicesCount,
  legacyReport,
  cleaningLegacy,
  onCleanLegacy,
  onPatchSettings,
  onOpenChange,
  onComplete,
}: Props) {
  const qc = useQueryClient();
  const [step, setStep] = useState<1 | 2 | 3>(1);
  const downloads = useJobsStore((s) => s.downloads);

  const { data: models = [] } = useQuery({
    queryKey: ["models"],
    queryFn: api.listModels,
    enabled: open,
    staleTime: 5_000,
  });

  const { data: perms } = useQuery({
    queryKey: ["audio-permissions"],
    queryFn: api.checkAudioPermissions,
    enabled: open && step === 3 && isMac,
  });

  const reqPermMut = useMutation({
    mutationFn: (kind: "microphone" | "screen") => api.requestAudioPermission(kind),
    onSuccess: (updated) => qc.setQueryData(["audio-permissions"], updated),
  });

  const dlDefaultMut = useMutation({
    mutationFn: api.downloadDefaultModels,
  });

  const dlOneMut = useMutation({
    mutationFn: (id: string) => api.downloadModel(id),
  });

  const autostartMut = useMutation({
    mutationFn: (enabled: boolean) => api.setAutostart(enabled),
    onSuccess: (updated) => {
      qc.setQueryData(["bootstrap"], (cur: { settings: Settings } | undefined) =>
        cur ? { ...cur, settings: updated } : cur,
      );
    },
  });

  useEffect(() => {
    if (open) setStep(1);
  }, [open]);

  const requiredModels = useMemo(
    () => models.filter((m) => m.required),
    [models],
  );
  const missingRequired = useMemo(
    () => requiredModels.filter((m) => !m.installed),
    [requiredModels],
  );
  const missingRequiredMb = useMemo(
    () => missingRequired.reduce((sum, m) => sum + m.size_mb, 0),
    [missingRequired],
  );
  const allRequiredInstalled =
    requiredModels.length > 0 && missingRequired.length === 0;

  const selectedModel = models.find((m) => m.id === settings.asr.preset);
  const activeDownloads = Object.values(downloads).filter(
    (d) => d.stage !== "done",
  );

  const legacyRows = useMemo(() => buildCleanupRows(legacyReport), [legacyReport]);
  const [checkedLegacyKeys, setCheckedLegacyKeys] = useState<Set<string>>(new Set());

  useEffect(() => {
    if (!open) return;
    setCheckedLegacyKeys(
      new Set(legacyRows.filter((r) => r.defaultSelected).map((r) => r.key)),
    );
  }, [open, legacyRows]);

  const toggleLegacyKey = (key: string) => {
    setCheckedLegacyKeys((prev) => {
      const next = new Set(prev);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      return next;
    });
  };

  const selectedLegacyBytes = useMemo(
    () =>
      legacyRows
        .filter((r) => checkedLegacyKeys.has(r.key))
        .reduce((acc, r) => acc + r.bytes, 0),
    [legacyRows, checkedLegacyKeys],
  );

  const selectedLegacyIds = useMemo(
    () => legacyRows.filter((r) => checkedLegacyKeys.has(r.key)).flatMap((r) => r.ids),
    [legacyRows, checkedLegacyKeys],
  );

  const cliStatusQ = useQuery({
    queryKey: ["cli-status"],
    queryFn: api.getCliStatus,
    enabled: open && step === 2,
  });
  const installCliMut = useMutation({
    mutationFn: () => api.installCliInPath(),
    onSuccess: (st) => qc.setQueryData(["cli-status"], st),
  });

  const hasLegacyFiles = Boolean(legacyReport && legacyReport.total_bytes > 0);

  const stepsMeta = [
    { id: 1 as const, label: "Новый движок" },
    { id: 2 as const, label: "Очистка 0.6.x" },
    { id: 3 as const, label: "Проверка и готово" },
  ];

  return (
    <DialogPrimitive.Root
      open={open}
      onOpenChange={(next) => {
        if (!cleaningLegacy) onOpenChange(next);
      }}
    >
      <DialogPrimitive.Portal>
        <DialogPrimitive.Overlay className="meet-fade-in fixed inset-0 z-50 bg-black/55 backdrop-blur-sm" />
        <DialogPrimitive.Content className="meet-dialog-in meet-glass-panel fixed left-1/2 top-1/2 z-50 flex max-h-[88vh] w-[calc(100vw-2rem)] max-w-[620px] -translate-x-1/2 -translate-y-1/2 flex-col overflow-hidden rounded-3xl border outline-none">
          {/* Верхняя панель с шагами */}
          <div className="flex shrink-0 items-center justify-between gap-3 border-b border-separator/70 bg-surface-secondary/35 px-6 py-4">
            <div className="min-w-0">
              <DialogPrimitive.Title className="flex items-center gap-2.5 text-sm font-semibold tracking-tight text-foreground">
                <MeetRingMark variant="ring" size={22} alt="Meet" />
                Мастер перехода на Meet {version}
              </DialogPrimitive.Title>
              <DialogPrimitive.Description className="mt-0.5 text-[11.5px] text-muted">
                Настроим новый Rust-движок и освободим место от прошлой версии
              </DialogPrimitive.Description>
            </div>
            <button
              type="button"
              disabled={cleaningLegacy}
              onClick={() => onOpenChange(false)}
              aria-label="Закрыть мастер"
              className="flex h-8 w-8 shrink-0 items-center justify-center rounded-xl text-muted transition-colors hover:bg-surface hover:text-foreground disabled:opacity-40"
            >
              <X className="h-4 w-4" />
            </button>
          </div>

          {/* Навигация по 3 шагам */}
          <div className="flex shrink-0 items-center gap-2 border-b border-separator/50 px-6 py-2.5">
            {stepsMeta.map((item, idx) => {
              const active = step === item.id;
              const done =
                step > item.id ||
                (item.id === 1 && allRequiredInstalled) ||
                (item.id === 2 && !hasLegacyFiles);
              return (
                <div key={item.id} className="flex items-center gap-2">
                  <button
                    type="button"
                    onClick={() => setStep(item.id)}
                    className={`inline-flex items-center gap-1.5 rounded-lg px-2.5 py-1 text-xs font-medium transition-colors ${
                      active
                        ? "bg-accent/12 text-foreground ring-1 ring-accent/30"
                        : done
                          ? "text-emerald-700 hover:bg-surface-secondary dark:text-emerald-400"
                          : "text-muted hover:bg-surface-secondary hover:text-foreground"
                    }`}
                  >
                    {done && !active ? (
                      <CheckCircle2 className="h-3.5 w-3.5" />
                    ) : (
                      <span className="font-mono text-[11px]">{item.id}</span>
                    )}
                    <span>{item.label}</span>
                  </button>
                  {idx < stepsMeta.length - 1 && (
                    <span className="h-px w-3 bg-border/80" aria-hidden="true" />
                  )}
                </div>
              );
            })}
          </div>

          {/* Содержимое шага */}
          <div className="min-h-0 flex-1 overflow-y-auto px-6 py-5">
            {step === 1 && (
              <div className="space-y-4">
                <div className="flex items-start gap-3">
                  <div className="flex h-10 w-10 shrink-0 items-center justify-center rounded-2xl bg-accent/14 text-accent">
                    <Cpu className="h-5 w-5" />
                  </div>
                  <div>
                    <h3 className="text-[15px] font-semibold text-foreground">
                      Скачайте базовые модели нового движка
                    </h3>
                    <p className="mt-1 text-xs leading-relaxed text-muted">
                      Meet 1.0 использует лёгкие ONNX-модели вместо Python и PyTorch.
                      Базовый комплект весит ~285 МБ, скачивается один раз без токенов
                      и работает полностью локально.
                    </p>
                  </div>
                </div>

                {allRequiredInstalled ? (
                  <div className="flex items-center gap-2.5 rounded-2xl border border-emerald-500/25 bg-emerald-500/10 px-4 py-3 text-xs font-medium text-emerald-700 dark:text-emerald-400">
                    <CheckCircle2 className="h-4 w-4 shrink-0" />
                    Все базовые модели ONNX уже установлены и готовы к работе.
                  </div>
                ) : (
                  <div className="space-y-3 rounded-2xl border border-border/70 bg-surface-secondary/40 p-4">
                    <div className="flex flex-wrap items-center justify-between gap-3">
                      <div className="text-xs text-muted">
                        Не хватает моделей:{" "}
                        <strong className="text-foreground">
                          {missingRequired.length}
                        </strong>{" "}
                        ({missingRequiredMb} МБ)
                      </div>
                      <Button
                        size="sm"
                        variant="default"
                        disabled={dlDefaultMut.isPending || activeDownloads.length > 0}
                        onClick={() => dlDefaultMut.mutate()}
                        className="h-8 gap-1.5 rounded-xl px-3.5 text-xs"
                      >
                        <Download className="h-3.5 w-3.5" />
                        {activeDownloads.length > 0
                          ? "Скачиваю модели…"
                          : `Скачать базовый комплект (${missingRequiredMb} МБ)`}
                      </Button>
                    </div>

                    <div className="divide-y divide-separator/50 rounded-xl bg-surface/80 px-3">
                      {requiredModels.map((m) => {
                        const dl = downloads[m.id];
                        const pct =
                          dl && dl.total_bytes > 0
                            ? Math.min(
                                100,
                                Math.round((dl.downloaded_bytes * 100) / dl.total_bytes),
                              )
                            : 0;
                        return (
                          <div key={m.id} className="space-y-1.5 py-2">
                            <div className="flex items-center justify-between gap-2 text-xs">
                              <span className="font-medium text-foreground">
                                {m.title}
                              </span>
                              {m.installed ? (
                                <span className="inline-flex items-center gap-1 text-[11px] font-medium text-emerald-600 dark:text-emerald-400">
                                  <CheckCircle2 className="h-3.5 w-3.5" />
                                  Готова
                                </span>
                              ) : dl ? (
                                <span className="font-mono text-[11px] tabular-nums text-accent">
                                  {dl.stage === "extracting" ? "Распаковка…" : `${pct}%`}
                                </span>
                              ) : (
                                <span className="font-mono text-[11px] text-muted">
                                  {m.size_mb} МБ
                                </span>
                              )}
                            </div>
                            {dl && dl.stage !== "done" && (
                              <div className="h-1.5 overflow-hidden rounded-full bg-surface-tertiary">
                                <div
                                  style={{
                                    width: `${dl.stage === "extracting" ? 100 : pct}%`,
                                  }}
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
                  </div>
                )}

                {/* Быстрый выбор модели распознавания */}
                <div className="space-y-2">
                  <div className="text-xs font-semibold text-foreground/90">
                    Основная модель распознавания
                  </div>
                  <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
                    {RECOMMENDED_ASR_CHOICES.map((opt) => {
                      const active = settings.asr.preset === opt.id;
                      const m = models.find((x) => x.id === opt.id);
                      const dl = downloads[opt.id];
                      return (
                        <button
                          key={opt.id}
                          type="button"
                          onClick={() => onPatchSettings({ asr: { preset: opt.id } })}
                          className={`flex flex-col items-start gap-1 rounded-xl border p-3 text-left transition-colors ${
                            active
                              ? "border-accent/60 bg-accent/[0.08]"
                              : "border-border/70 bg-surface-secondary/35 hover:bg-surface-secondary/65"
                          }`}
                        >
                          <div className="flex w-full items-center justify-between gap-2">
                            <span className="text-xs font-semibold text-foreground">
                              {opt.title}
                            </span>
                            <span className="font-mono text-[10.5px] text-muted">
                              {opt.size}
                            </span>
                          </div>
                          <p className="text-[11px] leading-snug text-muted">
                            {opt.note}
                          </p>
                          <div className="mt-0.5 text-[10.5px] font-medium">
                            {m?.installed ? (
                              <span className="text-emerald-600 dark:text-emerald-400">
                                Установлена
                              </span>
                            ) : dl && dl.stage !== "done" ? (
                              <span className="text-accent">Загружается…</span>
                            ) : (
                              <span className="text-muted">Доступна к загрузке</span>
                            )}
                          </div>
                        </button>
                      );
                    })}
                  </div>

                  {selectedModel &&
                    !selectedModel.installed &&
                    !selectedModel.required &&
                    !downloads[selectedModel.id] && (
                      <div className="flex items-center justify-between gap-2 rounded-xl border border-amber-500/30 bg-amber-500/8 px-3 py-2 text-xs">
                        <span className="text-amber-800 dark:text-amber-300">
                          Модель «{selectedModel.title}» ещё не скачана
                        </span>
                        <Button
                          size="sm"
                          variant="default"
                          disabled={dlOneMut.isPending}
                          onClick={() => dlOneMut.mutate(selectedModel.id)}
                          className="h-7 gap-1 rounded-lg px-2.5 text-xs"
                        >
                          <Download className="h-3 w-3" />
                          Скачать ({selectedModel.size_mb} МБ)
                        </Button>
                      </div>
                    )}
                </div>
              </div>
            )}

            {step === 2 && (
              <div className="space-y-4">
                <div className="flex items-start gap-3">
                  <div className="flex h-10 w-10 shrink-0 items-center justify-center rounded-2xl bg-amber-500/14 text-amber-600 dark:text-amber-400">
                    <HardDrive className="h-5 w-5" />
                  </div>
                  <div>
                    <h3 className="text-[15px] font-semibold text-foreground">
                      Удалить файлы старого движка 0.6.x
                    </h3>
                    <p className="mt-1 text-xs leading-relaxed text-muted">
                      Старый Python-движок, виртуальное окружение и PyTorch-модели
                      больше не нужны в Meet 1.0 и обычно занимают несколько гигабайт.
                    </p>
                  </div>
                </div>

                {hasLegacyFiles && legacyReport ? (
                  <>
                    <div className="max-h-52 space-y-1.5 overflow-y-auto rounded-2xl border border-border/70 bg-surface-secondary/45 p-3">
                      {legacyRows.map((row) => {
                        const checked = checkedLegacyKeys.has(row.key);
                        return (
                          <label
                            key={row.key}
                            className="flex cursor-pointer items-start gap-2.5 rounded-xl bg-surface/85 px-3 py-2 text-xs transition-colors hover:bg-surface"
                          >
                            <Checkbox
                              checked={checked}
                              disabled={cleaningLegacy}
                              onCheckedChange={() => toggleLegacyKey(row.key)}
                              className="mt-0.5"
                            />
                            <div className="min-w-0 flex-1">
                              <div className="truncate font-medium text-foreground">
                                {row.label}
                              </div>
                              {row.detail && (
                                <div className="mt-0.5 truncate font-mono text-[10.5px] text-muted">
                                  {row.detail}
                                </div>
                              )}
                              {row.warning && (
                                <div className="mt-1.5 flex items-start gap-1.5 rounded-lg bg-amber-500/10 px-2 py-1 text-[11px] leading-snug text-amber-700 dark:text-amber-400">
                                  <AlertTriangle className="mt-0.5 h-3.5 w-3.5 shrink-0" />
                                  <span>{row.warning}</span>
                                </div>
                              )}
                            </div>
                            <span className="shrink-0 font-mono text-[11px] tabular-nums text-muted">
                              {formatStorageBytes(row.bytes)}
                            </span>
                          </label>
                        );
                      })}
                    </div>

                    {cliStatusQ.data?.bundled_path && (
                      <div className="flex items-center justify-between gap-3 rounded-2xl border border-border/70 bg-surface-secondary/35 px-3.5 py-2.5 text-xs">
                        <div className="min-w-0">
                          <div className="font-medium text-foreground">
                            Встроенный CLI `meet` 1.0
                          </div>
                          <div className="text-[11px] text-muted">
                            {cliStatusQ.data.in_path
                              ? `Уже доступен в PATH (${cliStatusQ.data.installed_path})`
                              : "Заменяет старый engine/.../meet для скриптов и агентских скиллов"}
                          </div>
                        </div>
                        <Button
                          size="sm"
                          variant={cliStatusQ.data.in_path ? "outline" : "secondary"}
                          disabled={installCliMut.isPending}
                          onClick={() => installCliMut.mutate()}
                          className="h-7 shrink-0 gap-1.5 rounded-lg px-2.5 text-xs"
                        >
                          {installCliMut.isPending ? (
                            <Spinner size="sm" className="h-3 w-3" />
                          ) : (
                            <Terminal className="h-3 w-3" />
                          )}
                          {cliStatusQ.data.in_path ? "Обновить" : "Установить в PATH"}
                        </Button>
                      </div>
                    )}

                    <div className="flex items-start gap-2.5 rounded-2xl border border-emerald-500/25 bg-emerald-500/10 px-3.5 py-2.5 text-[11.5px] leading-relaxed text-emerald-700 dark:text-emerald-400">
                      <ShieldCheck className="mt-0.5 h-4 w-4 shrink-0" />
                      <span>
                        Записи встреч, расшифровки, база голосов и настройки не
                        затрагиваются. При желании можно откатиться обратно на 0.6.8.
                      </span>
                    </div>

                    <div className="flex items-center justify-between gap-3 rounded-2xl border border-border/70 bg-surface-secondary/35 px-4 py-3">
                      <div className="text-xs text-muted">
                        Выбрано к удалению:{" "}
                        <strong className="font-mono text-foreground">
                          {formatStorageBytes(selectedLegacyBytes)}
                        </strong>
                      </div>
                      <Button
                        size="sm"
                        variant="destructive"
                        disabled={cleaningLegacy || selectedLegacyIds.length === 0}
                        onClick={() => onCleanLegacy(selectedLegacyIds)}
                        className="h-8 gap-1.5 rounded-xl px-3.5 text-xs"
                      >
                        {cleaningLegacy ? (
                          <>
                            <Spinner size="sm" className="h-3.5 w-3.5" />
                            Удаляю…
                          </>
                        ) : (
                          <>
                            <Trash2 className="h-3.5 w-3.5" />
                            Очистить выбранное ({formatStorageBytes(selectedLegacyBytes)})
                          </>
                        )}
                      </Button>
                    </div>
                  </>
                ) : (
                  <div className="flex items-center gap-2.5 rounded-2xl border border-emerald-500/25 bg-emerald-500/10 px-4 py-3.5 text-xs font-medium text-emerald-700 dark:text-emerald-400">
                    <CheckCircle2 className="h-4 w-4 shrink-0" />
                    Старый движок и лишние файлы 0.6.x не найдены — диск чист.
                  </div>
                )}
              </div>
            )}

            {step === 3 && (
              <div className="space-y-4">
                <div className="flex items-start gap-3">
                  <div className="flex h-10 w-10 shrink-0 items-center justify-center rounded-2xl bg-emerald-500/14 text-emerald-600 dark:text-emerald-400">
                    <Mic className="h-5 w-5" />
                  </div>
                  <div>
                    <h3 className="text-[15px] font-semibold text-foreground">
                      Финальная проверка
                    </h3>
                    <p className="mt-1 text-xs leading-relaxed text-muted">
                      Архив и база голосов подхвачены автоматически. Проверьте доступы
                      и удобные автофункции перед началом работы.
                    </p>
                  </div>
                </div>

                {/* Сводка готовности */}
                <div className="divide-y divide-separator/55 rounded-2xl border border-border/70 bg-surface-secondary/35 px-4">
                  <div className="flex items-center justify-between gap-3 py-3 text-xs">
                    <span className="font-medium text-foreground">
                      Архив встреч и база голосов
                    </span>
                    <span className="font-mono text-[11px] text-emerald-600 dark:text-emerald-400">
                      {recordingsCount} встреч, {voicesCount} голосов
                    </span>
                  </div>

                  <div className="flex items-center justify-between gap-3 py-3 text-xs">
                    <span className="font-medium text-foreground">
                      Базовые модели ONNX
                    </span>
                    {allRequiredInstalled ? (
                      <span className="inline-flex items-center gap-1 text-emerald-600 dark:text-emerald-400">
                        <CheckCircle2 className="h-3.5 w-3.5" />
                        Готовы
                      </span>
                    ) : activeDownloads.length > 0 ? (
                      <span className="text-accent">Докачиваются в фоне</span>
                    ) : (
                      <button
                        type="button"
                        onClick={() => setStep(1)}
                        className="font-medium text-accent hover:underline"
                      >
                        Вернуться к загрузке
                      </button>
                    )}
                  </div>

                  {isMac && (
                    <>
                      <div className="flex items-center justify-between gap-3 py-3 text-xs">
                        <span className="font-medium text-foreground">
                          Доступ к микрофону
                        </span>
                        {perms?.microphone === "granted" ? (
                          <span className="inline-flex items-center gap-1 text-emerald-600 dark:text-emerald-400">
                            <CheckCircle2 className="h-3.5 w-3.5" />
                            Разрешён
                          </span>
                        ) : (
                          <Button
                            size="sm"
                            variant="secondary"
                            onClick={() => reqPermMut.mutate("microphone")}
                            className="h-7 rounded-lg px-2.5 text-xs"
                          >
                            Разрешить
                          </Button>
                        )}
                      </div>
                      <div className="flex items-center justify-between gap-3 py-3 text-xs">
                        <span className="font-medium text-foreground">
                          Системный звук (собеседники)
                        </span>
                        {perms?.screen_recording || perms?.process_tap_supported ? (
                          <span className="inline-flex items-center gap-1 text-emerald-600 dark:text-emerald-400">
                            <CheckCircle2 className="h-3.5 w-3.5" />
                            Готов
                          </span>
                        ) : (
                          <Button
                            size="sm"
                            variant="secondary"
                            onClick={() => reqPermMut.mutate("screen")}
                            className="h-7 rounded-lg px-2.5 text-xs"
                          >
                            Разрешить
                          </Button>
                        )}
                      </div>
                    </>
                  )}
                </div>

                {/* Быстрые переключатели */}
                <div className="divide-y divide-separator/55 rounded-2xl border border-border/70 bg-surface-secondary/35 px-4">
                  <div className="flex items-center justify-between gap-4 py-3">
                    <div>
                      <div className="text-xs font-medium text-foreground">
                        Автозапись звонков
                      </div>
                      <div className="text-[11px] text-muted">
                        Автоматически начинать запись в Zoom, Teams, Dion и браузере
                      </div>
                    </div>
                    <Switch
                      checked={settings.auto_record.enabled}
                      onCheckedChange={(v) =>
                        onPatchSettings({ auto_record: { enabled: v } })
                      }
                    />
                  </div>
                  <div className="flex items-center justify-between gap-4 py-3">
                    <div>
                      <div className="text-xs font-medium text-foreground">
                        Запускать Meet при входе в систему
                      </div>
                      <div className="text-[11px] text-muted">
                        Сразу сворачивается в трей и готов к звонкам
                      </div>
                    </div>
                    <Switch
                      checked={settings.ui.autostart}
                      onCheckedChange={(v) => autostartMut.mutate(v)}
                    />
                  </div>
                </div>
              </div>
            )}
          </div>

          {/* Футер навигации */}
          <div className="flex shrink-0 items-center justify-between gap-3 border-t border-separator/70 bg-surface-secondary/30 px-6 py-3.5">
            <div>
              {step > 1 ? (
                <Button
                  size="sm"
                  variant="ghost"
                  disabled={cleaningLegacy}
                  onClick={() => setStep((s) => (s === 3 ? 2 : 1))}
                  className="h-8 gap-1 rounded-xl text-xs text-muted hover:text-foreground"
                >
                  <ArrowLeft className="h-3.5 w-3.5" />
                  Назад
                </Button>
              ) : (
                <Button
                  size="sm"
                  variant="ghost"
                  onClick={onComplete}
                  className="h-8 rounded-xl text-xs text-muted hover:text-foreground"
                >
                  Настроить позже
                </Button>
              )}
            </div>

            {step < 3 ? (
              <Button
                size="sm"
                variant="default"
                disabled={cleaningLegacy}
                onClick={() => setStep((s) => (s === 1 ? 2 : 3))}
                className="h-8 gap-1.5 rounded-xl px-4 text-xs"
              >
                {step === 2 && hasLegacyFiles ? "Пропустить очистку" : "Далее"}
                <ArrowRight className="h-3.5 w-3.5" />
              </Button>
            ) : (
              <Button
                size="sm"
                variant="default"
                onClick={onComplete}
                className="h-8 gap-1.5 rounded-xl px-4 text-xs"
              >
                Открыть Meet
                <ArrowRight className="h-3.5 w-3.5" />
              </Button>
            )}
          </div>
        </DialogPrimitive.Content>
      </DialogPrimitive.Portal>
    </DialogPrimitive.Root>
  );
}
