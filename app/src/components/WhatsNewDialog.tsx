import * as DialogPrimitive from "@radix-ui/react-dialog";
import {
  ArrowRight,
  AudioLines,
  Cpu,
  Gauge,
  LayoutTemplate,
  MessageSquare,
  RefreshCw,
  Users,
  X,
} from "lucide-react";
import { Button } from "./ui/button";

interface Props {
  open: boolean;
  version: string;
  onOpenChange: (open: boolean) => void;
  onOpenSettings?: () => void;
  primaryLabel?: string;
  onPrimaryAction?: () => void;
}

const METRICS = [
  {
    value: "~50×",
    label: "старт моделей",
    note: "~1 с вместо 45–70 с",
  },
  {
    value: "3.8×",
    label: "голоса на GPU/ANE",
    note: "CoreML и CUDA",
  },
  {
    value: "18 МБ",
    label: "размер Meet",
    note: "вместо 60 000 файлов",
  },
  {
    value: "< 5 мс",
    label: "поиск по базе",
    note: "SQLite FTS5",
  },
] as const;

const PIPELINE_STEPS = [
  {
    icon: Cpu,
    tone: "bg-amber-500/14 text-amber-700 dark:text-amber-400",
    stage: "Запуск движка",
    boost: "~50×",
    detail: "Rust + ONNX вместо Python и PyTorch — холодный старт ~1 с вместо 45–70 с.",
  },
  {
    icon: Gauge,
    tone: "bg-blue-500/14 text-blue-700 dark:text-blue-400",
    stage: "Распознавание речи (ASR)",
    boost: "~2×",
    detail: "Однократный Silero VAD (~0.15 с) и единая LPT-очередь на обе дорожки без простоя ядер.",
  },
  {
    icon: Users,
    tone: "bg-emerald-500/14 text-emerald-700 dark:text-emerald-400",
    stage: "Разделение спикеров",
    boost: "3.8×",
    detail: "VAD-компактизация тишины + WeSpeaker на GPU/ANE, работает параллельно с ASR.",
  },
  {
    icon: RefreshCw,
    tone: "bg-cyan-500/14 text-cyan-700 dark:text-cyan-400",
    stage: "Повторная сверка голосов",
    boost: "< 1 мс",
    detail: "Пересчёт по сохранённым центроидам голосов без повторного прогона аудио.",
  },
  {
    icon: MessageSquare,
    tone: "bg-violet-500/14 text-violet-700 dark:text-violet-400",
    stage: "Ассистент и ИИ-задачи",
    boost: "до 10×",
    detail: "Прямой протокол ACP, стриминг ответа и отсечение недоступных MCP за 650 мс.",
  },
] as const;

const WAVE_BARS = [
  24, 42, 64, 38, 82, 96, 54, 72, 100, 62, 46, 86, 68, 36, 58, 78, 44, 28,
];

export function WhatsNewDialog({
  open,
  version,
  onOpenChange,
  onOpenSettings,
  primaryLabel = "Продолжить",
  onPrimaryAction,
}: Props) {
  return (
    <DialogPrimitive.Root open={open} onOpenChange={onOpenChange}>
      <DialogPrimitive.Portal>
        <DialogPrimitive.Overlay className="meet-fade-in fixed inset-0 z-50 bg-black/50 backdrop-blur-[3px]" />
        <DialogPrimitive.Content className="meet-dialog-in fixed left-1/2 top-1/2 z-50 flex max-h-[88vh] w-[calc(100vw-2rem)] max-w-[660px] -translate-x-1/2 -translate-y-1/2 flex-col overflow-hidden rounded-3xl border border-border/80 bg-surface shadow-2xl outline-none">
          {/* Hero-шапка */}
          <div className="relative shrink-0 overflow-hidden border-b border-separator/70 bg-surface-secondary/50 px-7 pb-5 pt-6">
            <div
              aria-hidden="true"
              className="pointer-events-none absolute inset-0 opacity-[0.45] dark:opacity-[0.25]"
              style={{
                backgroundImage:
                  "radial-gradient(circle, currentColor 0.8px, transparent 0.8px)",
                backgroundSize: "18px 18px",
                maskImage:
                  "linear-gradient(135deg, rgba(0,0,0,0.45) 0%, rgba(0,0,0,0.05) 75%)",
                WebkitMaskImage:
                  "linear-gradient(135deg, rgba(0,0,0,0.45) 0%, rgba(0,0,0,0.05) 75%)",
              }}
            />

            <button
              type="button"
              onClick={() => onOpenChange(false)}
              aria-label="Закрыть окно"
              className="absolute right-4 top-4 z-10 flex h-8 w-8 items-center justify-center rounded-xl text-muted transition-colors hover:bg-surface hover:text-foreground"
            >
              <X className="h-4 w-4" />
            </button>

            <div className="relative flex flex-col gap-5 sm:flex-row sm:items-end sm:justify-between">
              <div className="max-w-md space-y-2">
                <div className="flex flex-wrap items-center gap-2">
                  <span className="inline-flex items-center rounded-full bg-accent px-2.5 py-0.5 font-mono text-[11px] font-semibold tracking-tight text-accent-foreground shadow-2xs">
                    Meet {version}
                  </span>
                  <span className="rounded-full border border-border/70 bg-surface/85 px-2.5 py-0.5 text-[11px] font-medium text-muted">
                    Обновление
                  </span>
                </div>

                <DialogPrimitive.Title className="text-[24px] font-semibold leading-[1.14] tracking-[-0.03em] text-foreground">
                  Что нового в Meet 1.0
                </DialogPrimitive.Title>

                <DialogPrimitive.Description className="text-[12.5px] leading-relaxed text-muted">
                  Переписали пайплайн на Rust, убрали Python и ffmpeg, обновили интерфейс.
                  Архив записей и база голосов 0.6.x подхватываются сразу.
                </DialogPrimitive.Description>
              </div>

              {/* Минималистичная волна спектра */}
              <div
                aria-hidden="true"
                className="hidden h-14 shrink-0 items-end gap-[3.5px] rounded-2xl border border-border/65 bg-surface/85 px-3.5 py-2.5 shadow-2xs sm:flex"
              >
                {WAVE_BARS.map((h, i) => (
                  <span
                    key={i}
                    style={{
                      height: `${Math.round(h * 0.32)}px`,
                      animationDelay: `${i * 110}ms`,
                    }}
                    className={`meet-hero-bar w-[3px] rounded-full ${
                      i >= 4 && i <= 11 ? "bg-accent" : "bg-foreground/20"
                    }`}
                  />
                ))}
              </div>
            </div>
          </div>

          {/* Ключевые цифры */}
          <div className="grid shrink-0 grid-cols-2 divide-y divide-separator/60 border-b border-separator/70 bg-surface sm:grid-cols-4 sm:divide-x sm:divide-y-0">
            {METRICS.map((m, idx) => (
              <div
                key={m.label}
                style={{ animationDelay: `${40 + idx * 45}ms` }}
                className="meet-stagger px-4 py-3"
              >
                <div className="font-mono text-[18px] font-semibold leading-tight tracking-tight tabular-nums text-foreground">
                  {m.value}
                </div>
                <div className="mt-0.5 text-[11px] font-medium leading-snug text-foreground/85">
                  {m.label}
                </div>
                <div className="text-[10.5px] leading-snug text-muted">
                  {m.note}
                </div>
              </div>
            ))}
          </div>

          {/* Ускорение по этапам пайплайна */}
          <div className="flex-1 space-y-3 overflow-y-auto px-7 py-4">
            <div className="overflow-hidden rounded-2xl border border-border/65 bg-surface-secondary/25 divide-y divide-separator/55">
              {PIPELINE_STEPS.map((step, idx) => {
                const Icon = step.icon;
                return (
                  <div
                    key={step.stage}
                    style={{ animationDelay: `${140 + idx * 45}ms` }}
                    className="meet-stagger flex items-center gap-3 px-3.5 py-2.5 transition-colors hover:bg-surface-secondary/45"
                  >
                    <span
                      className={`flex h-7 w-7 shrink-0 items-center justify-center rounded-xl ${step.tone}`}
                    >
                      <Icon className="h-3.5 w-3.5" />
                    </span>
                    <div className="min-w-0 flex-1">
                      <div className="text-[12.5px] font-semibold leading-tight text-foreground">
                        {step.stage}
                      </div>
                      <p className="mt-0.5 text-[11px] leading-snug text-muted">
                        {step.detail}
                      </p>
                    </div>
                    <span className="shrink-0 rounded-lg border border-border/70 bg-surface px-2 py-0.5 font-mono text-[11.5px] font-semibold tabular-nums text-foreground">
                      {step.boost}
                    </span>
                  </div>
                );
              })}
            </div>

            {/* Два коротких технических итога */}
            <div
              style={{ animationDelay: "380ms" }}
              className="meet-stagger grid grid-cols-1 gap-2.5 sm:grid-cols-2"
            >
              <div className="flex items-start gap-2.5 rounded-2xl border border-border/65 bg-surface-secondary/25 px-3.5 py-2.5">
                <AudioLines className="mt-0.5 h-4 w-4 shrink-0 text-muted" />
                <div className="min-w-0">
                  <div className="text-xs font-semibold text-foreground">
                    Запись 48 кГц (58 МБ/ч)
                  </div>
                  <p className="mt-0.5 text-[11px] leading-snug text-muted">
                    Две дорожки напрямую в Opus без ffmpeg; на Mac — Process Tap без значка записи экрана.
                  </p>
                </div>
              </div>
              <div className="flex items-start gap-2.5 rounded-2xl border border-border/65 bg-surface-secondary/25 px-3.5 py-2.5">
                <LayoutTemplate className="mt-0.5 h-4 w-4 shrink-0 text-muted" />
                <div className="min-w-0">
                  <div className="text-xs font-semibold text-foreground">
                    Интерфейс и модели (~285 МБ)
                  </div>
                  <p className="mt-0.5 text-[11px] leading-snug text-muted">
                    Плеер снизу, живой статус фоновых задач в углу, загрузка моделей без токенов.
                  </p>
                </div>
              </div>
            </div>
          </div>

          {/* Футер */}
          <div className="flex shrink-0 items-center justify-between gap-3 border-t border-separator/70 bg-surface-secondary/30 px-7 py-3.5">
            {onOpenSettings ? (
              <button
                type="button"
                onClick={() => {
                  onOpenChange(false);
                  onOpenSettings();
                }}
                className="text-xs font-medium text-muted transition-colors hover:text-foreground"
              >
                Настройки
              </button>
            ) : (
              <span />
            )}

            <Button
              size="default"
              variant="default"
              onClick={() => {
                if (onPrimaryAction) {
                  onPrimaryAction();
                } else {
                  onOpenChange(false);
                }
              }}
              className="h-9 gap-1.5 rounded-xl px-5 text-xs font-medium shadow-xs"
            >
              {primaryLabel}
              <ArrowRight className="h-3.5 w-3.5" />
            </Button>
          </div>
        </DialogPrimitive.Content>
      </DialogPrimitive.Portal>
    </DialogPrimitive.Root>
  );
}
