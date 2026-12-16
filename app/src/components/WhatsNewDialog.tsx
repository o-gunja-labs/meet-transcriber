import * as DialogPrimitive from "@radix-ui/react-dialog";
import {
  ArrowRight,
  AudioLines,
  Cpu,
  MessageSquare,
  Sparkles,
  X,
} from "lucide-react";
import meetLogoUrl from "../assets/meet-logo.png";
import { Button } from "./ui/button";

interface Props {
  open: boolean;
  version: string;
  onOpenChange: (open: boolean) => void;
  onOpenSettings?: () => void;
  primaryLabel?: string;
  onPrimaryAction?: () => void;
}

const SPEED_STRIP = [
  { boost: "~50×", label: "Старт движка", note: "~1 с вместо 60 с" },
  { boost: "~2×", label: "Распознавание", note: "VAD + LPT" },
  { boost: "3.8×", label: "Спикеры", note: "GPU и ANE" },
  { boost: "до 10×", label: "Ассистент", note: "ACP + стрим" },
  { boost: "< 1 мс", label: "Сверка голосов", note: "кэш центроидов" },
] as const;

const CARDS = [
  {
    icon: Cpu,
    title: "Движок на Rust — 18 МБ",
    desc: "Без Python, PyTorch и ffmpeg. Мгновенный запуск и поиск по всей базе быстрее 5 мс.",
  },
  {
    icon: AudioLines,
    title: "Тихий звук 48 кГц Opus",
    desc: "Две дорожки в 58 МБ/ч. На Mac запись системного звука через Process Tap без значка экрана.",
  },
  {
    icon: Sparkles,
    title: "Каталог моделей без токенов",
    desc: "GigaAM v4, Parakeet v3 и Whisper Turbo (~285 МБ базовый набор) качаются в один клик и работают на GPU/ANE.",
  },
  {
    icon: MessageSquare,
    title: "Стриминг и новый интерфейс",
    desc: "Ответы ассистента по прямому ACP со стримингом, плеер всегда снизу и живой статус фоновых задач.",
  },
] as const;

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
        <DialogPrimitive.Overlay className="meet-fade-in fixed inset-0 z-50 bg-black/50 backdrop-blur-md" />
        <DialogPrimitive.Content
          className="meet-dialog-in fixed left-1/2 top-1/2 z-50 flex max-h-[90vh] w-[calc(100vw-2rem)] max-w-[680px] -translate-x-1/2 -translate-y-1/2 flex-col overflow-hidden rounded-[28px] border border-white/25 bg-surface/82 backdrop-blur-2xl outline-none dark:border-white/12 dark:bg-surface/78"
          style={{
            boxShadow:
              "0 28px 80px -16px rgba(0, 0, 0, 0.45), inset 0 1px 0 rgba(255, 255, 255, 0.22)",
          }}
        >
          {/* Перламутровое свечение стекла в палитре логотипа Meet */}
          <div
            aria-hidden="true"
            className="pointer-events-none absolute -top-24 left-1/2 h-64 w-[400px] -translate-x-1/2 rounded-full opacity-55 blur-3xl dark:opacity-38"
            style={{
              background:
                "radial-gradient(circle at 42% 50%, rgba(168, 132, 255, 0.36), rgba(96, 165, 250, 0.24) 52%, transparent 76%)",
            }}
          />
          <div
            aria-hidden="true"
            className="pointer-events-none absolute -bottom-24 -right-16 h-56 w-72 rounded-full opacity-35 blur-3xl dark:opacity-20"
            style={{
              background:
                "radial-gradient(circle, rgba(96, 165, 250, 0.34), transparent 72%)",
            }}
          />

          <button
            type="button"
            onClick={() => onOpenChange(false)}
            aria-label="Закрыть окно"
            className="absolute right-4 top-4 z-20 flex h-8 w-8 items-center justify-center rounded-full border border-white/25 bg-surface/60 text-muted backdrop-blur-md transition-colors hover:bg-surface/90 hover:text-foreground dark:border-white/10"
          >
            <X className="h-4 w-4" />
          </button>

          {/* Hero-верх */}
          <div className="relative z-10 shrink-0 px-7 pb-5 pt-7 text-center">
            <div className="relative mx-auto mb-3.5 flex h-[80px] w-[80px] items-center justify-center">
              <div
                aria-hidden="true"
                className="absolute inset-1 rounded-full bg-violet-400/25 blur-xl dark:bg-violet-400/32"
              />
              <img
                src={meetLogoUrl}
                alt="Meet"
                className="relative h-[76px] w-[76px] select-none object-contain drop-shadow-[0_14px_28px_rgba(15,12,35,0.44)]"
              />
            </div>

            <div className="mb-2 flex items-center justify-center gap-2">
              <span className="inline-flex items-center rounded-full bg-accent px-2.5 py-0.5 font-mono text-[11px] font-semibold tracking-tight text-accent-foreground shadow-2xs">
                Meet {version}
              </span>
              <span className="rounded-full border border-white/30 bg-white/45 px-2.5 py-0.5 text-[11px] font-medium text-foreground/75 backdrop-blur-md dark:border-white/10 dark:bg-white/[0.06] dark:text-muted">
                Что нового
              </span>
            </div>

            <DialogPrimitive.Title className="text-[26px] font-semibold leading-[1.12] tracking-[-0.035em] text-foreground">
              Meet 1.0 — быстрее во всём
            </DialogPrimitive.Title>

            <DialogPrimitive.Description className="mx-auto mt-1.5 max-w-[480px] text-[12.5px] leading-relaxed text-muted">
              Нативный пайплайн на Rust и ONNX, тихая запись в 48 кГц и полностью обновлённый интерфейс.
            </DialogPrimitive.Description>
          </div>

          {/* Тело: одна стеклянная полоса цифр + 4 воздушные стеклянные карточки 2×2 */}
          <div className="relative z-10 space-y-3.5 px-7 pb-6">
            <div
              className="grid grid-cols-2 divide-y divide-border/50 overflow-hidden rounded-2xl border border-white/35 bg-white/48 backdrop-blur-xl sm:grid-cols-5 sm:divide-x sm:divide-y-0 dark:border-white/10 dark:bg-white/[0.05]"
              style={{
                boxShadow: "inset 0 1px 0 rgba(255, 255, 255, 0.26)",
              }}
            >
              {SPEED_STRIP.map((m, idx) => (
                <div
                  key={m.label}
                  style={{ animationDelay: `${idx * 20}ms` }}
                  className="meet-stagger flex flex-col items-center justify-center px-2.5 py-3 text-center"
                >
                  <span className="font-mono text-[18px] font-semibold leading-tight tracking-tight tabular-nums text-foreground">
                    {m.boost}
                  </span>
                  <span className="mt-0.5 text-[11px] font-medium text-foreground/85">
                    {m.label}
                  </span>
                  <span className="text-[10px] text-muted">{m.note}</span>
                </div>
              ))}
            </div>

            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
              {CARDS.map((item, idx) => {
                const Icon = item.icon;
                return (
                  <div
                    key={item.title}
                    style={{
                      animationDelay: `${60 + idx * 25}ms`,
                      boxShadow: "inset 0 1px 0 rgba(255, 255, 255, 0.22)",
                    }}
                    className="meet-stagger flex items-start gap-3 rounded-2xl border border-white/35 bg-white/44 p-4 backdrop-blur-xl transition-all duration-150 hover:border-white/55 hover:bg-white/62 dark:border-white/10 dark:bg-white/[0.048] dark:hover:border-white/18 dark:hover:bg-white/[0.075]"
                  >
                    <span className="mt-0.5 flex h-8 w-8 shrink-0 items-center justify-center rounded-xl border border-white/40 bg-white/70 text-foreground/90 shadow-2xs dark:border-white/12 dark:bg-white/[0.08]">
                      <Icon className="h-4 w-4" />
                    </span>
                    <div className="min-w-0">
                      <h3 className="text-[13px] font-semibold leading-snug text-foreground">
                        {item.title}
                      </h3>
                      <p className="mt-1 text-[11.5px] leading-[1.5] text-muted">
                        {item.desc}
                      </p>
                    </div>
                  </div>
                );
              })}
            </div>
          </div>

          {/* Стеклянный футер */}
          <div className="relative z-10 flex shrink-0 items-center justify-between gap-3 border-t border-white/25 bg-white/35 px-7 py-3.5 backdrop-blur-xl dark:border-white/10 dark:bg-white/[0.03]">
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
              className="h-9 gap-1.5 rounded-xl px-5 text-xs font-medium shadow-sm"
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
