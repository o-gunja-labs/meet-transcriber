import * as DialogPrimitive from "@radix-ui/react-dialog";
import {
  ArrowRight,
  Camera,
  Cpu,
  ListChecks,
  Sparkles,
  X,
} from "lucide-react";
import { MeetRingMark } from "./MeetRingMark";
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
    desc: "Без Python и ffmpeg. Тихая запись 48 кГц Opus, каталог моделей GigaAM v4 / Parakeet / Whisper на GPU и ANE и автообновления.",
  },
  {
    icon: Camera,
    title: "Зрение экрана и автослайды",
    desc: "Попросите ассистента голосом взглянуть на экран или включите автозахват слайдов — кадры сохраняются с таймкодами и идут в Obsidian.",
  },
  {
    icon: ListChecks,
    title: "Живая повестка и умная нарезка",
    desc: "Автовычёркивание пунктов повестки прямо на звонке и DP-нарезка речи по естественным паузам с подготовкой звука для точного распознавания.",
  },
  {
    icon: Sparkles,
    title: "Брифинг по голосу, голос и YOLO",
    desc: "Контекст прошлых встреч при узнавании собеседника, прямое голосовое обращение по своему имени и сессионный режим YOLO.",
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
        <DialogPrimitive.Overlay className="meet-fade-in fixed inset-0 z-50 bg-black/55" />
        <DialogPrimitive.Content
          className="meet-dialog-in fixed left-1/2 top-1/2 z-50 flex max-h-[90vh] w-[calc(100vw-2rem)] max-w-[680px] -translate-x-1/2 -translate-y-1/2 flex-col overflow-hidden rounded-[28px] border border-white/25 bg-surface/88 backdrop-blur-xl outline-none dark:border-white/12 dark:bg-surface/84"
          style={{
            boxShadow:
              "0 28px 80px -16px rgba(0, 0, 0, 0.45), inset 0 1px 0 rgba(255, 255, 255, 0.22)",
          }}
        >
          {/* Акцентное свечение «жидкого стекла» в цвете текущей палитры */}
          <div
            aria-hidden="true"
            className="pointer-events-none absolute -top-24 left-1/2 h-64 w-[400px] -translate-x-1/2 rounded-full opacity-55 blur-3xl dark:opacity-38"
            style={{
              background:
                "radial-gradient(circle at 46% 50%, color-mix(in oklab, var(--accent) 42%, transparent), color-mix(in oklab, var(--accent) 16%, transparent) 55%, transparent 78%)",
            }}
          />
          <div
            aria-hidden="true"
            className="pointer-events-none absolute -bottom-24 -right-16 h-56 w-72 rounded-full opacity-35 blur-3xl dark:opacity-22"
            style={{
              background:
                "radial-gradient(circle, color-mix(in oklab, var(--accent) 34%, transparent), transparent 72%)",
            }}
          />

          <button
            type="button"
            onClick={() => onOpenChange(false)}
            aria-label="Закрыть окно"
            className="absolute right-4 top-4 z-20 flex h-8 w-8 items-center justify-center rounded-full border border-white/25 bg-surface/75 text-muted transition-colors hover:bg-surface hover:text-foreground dark:border-white/10"
          >
            <X className="h-4 w-4" />
          </button>

          {/* Hero-верх */}
          <div className="relative z-10 shrink-0 px-7 pb-5 pt-7 text-center">
            <div className="relative mx-auto mb-3.5 flex h-[80px] w-[80px] items-center justify-center">
              <MeetRingMark variant="squircle" size={76} glow alt="Meet" />
            </div>

            <div className="mb-2 flex items-center justify-center gap-2">
              <span className="inline-flex items-center rounded-full bg-accent px-2.5 py-0.5 font-mono text-[11px] font-semibold tracking-tight text-accent-foreground shadow-2xs">
                Meet {version}
              </span>
              <span className="rounded-full border border-white/30 bg-white/55 px-2.5 py-0.5 text-[11px] font-medium text-foreground/75 dark:border-white/10 dark:bg-white/[0.06] dark:text-muted">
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
              className="grid grid-cols-2 divide-y divide-border/50 overflow-hidden rounded-2xl border border-white/35 bg-white/55 sm:grid-cols-5 sm:divide-x sm:divide-y-0 dark:border-white/10 dark:bg-white/[0.055]"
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
                    className="meet-stagger flex items-start gap-3 rounded-2xl border border-white/35 bg-white/52 p-4 transition-all duration-150 hover:border-white/55 hover:bg-white/70 dark:border-white/10 dark:bg-white/[0.05] dark:hover:border-white/18 dark:hover:bg-white/[0.08]"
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
          <div className="relative z-10 flex shrink-0 items-center justify-between gap-3 border-t border-white/25 bg-white/45 px-7 py-3.5 dark:border-white/10 dark:bg-white/[0.035]">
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
