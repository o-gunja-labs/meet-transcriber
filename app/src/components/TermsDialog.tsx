import * as DialogPrimitive from "@radix-ui/react-dialog";
import { ShieldCheck, X } from "lucide-react";
import { Button } from "./ui/button";

interface Props {
  open: boolean;
  acceptedDate?: string | null;
  onOpenChange: (open: boolean) => void;
}

export function TermsDialog({ open, acceptedDate, onOpenChange }: Props) {
  return (
    <DialogPrimitive.Root open={open} onOpenChange={onOpenChange}>
      <DialogPrimitive.Portal>
        <DialogPrimitive.Overlay className="meet-fade-in fixed inset-0 z-50 bg-black/45 backdrop-blur-[2px]" />
        <DialogPrimitive.Content className="meet-popover fixed left-1/2 top-1/2 z-50 flex max-h-[80vh] w-full max-w-lg -translate-x-1/2 -translate-y-1/2 flex-col overflow-hidden rounded-2xl border border-border/80 bg-surface shadow-2xl outline-none">
          <div className="flex items-start justify-between gap-3 border-b border-separator/70 px-5 py-4">
            <div className="flex items-center gap-2.5">
              <div className="flex h-8 w-8 shrink-0 items-center justify-center rounded-xl bg-accent/15 text-accent">
                <ShieldCheck className="h-4 w-4" />
              </div>
              <div>
                <DialogPrimitive.Title className="text-[15px] font-semibold tracking-tight text-foreground">
                  Условия использования и приватность
                </DialogPrimitive.Title>
                <DialogPrimitive.Description className="mt-0.5 text-xs text-muted">
                  {acceptedDate
                    ? `Приняты ${acceptedDate}`
                    : "Как Meet 1.0 хранит записи и обрабатывает данные"}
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

          <div className="flex-1 space-y-3.5 overflow-y-auto px-5 py-4 text-xs leading-relaxed text-foreground/90">
            <section className="space-y-1">
              <h3 className="font-semibold text-foreground">1. Всё аудио остаётся у вас</h3>
              <p className="text-muted">
                Запись звука, расшифровка речи, разделение спикеров и база голосов работают прямо на вашем компьютере. Аудиофайлы никуда не отправляются.
              </p>
            </section>
            <section className="space-y-1">
              <h3 className="font-semibold text-foreground">2. Уведомление участников</h3>
              <p className="text-muted">
                Вы сами отвечаете за соблюдение правил вашей компании и законов при записи встреч. Перед началом предупреждайте собеседников, что ведётся запись.
              </p>
            </section>
            <section className="space-y-1">
              <h3 className="font-semibold text-foreground">3. Итоги и ассистент</h3>
              <p className="text-muted">
                Для составления итогов, глав, улучшения текста и ответов в чате отправляется только текстовая расшифровка в сервис ИИ, который вы выбрали в настройках.
              </p>
            </section>
            <section className="space-y-1">
              <h3 className="font-semibold text-foreground">4. Хранение и удаление</h3>
              <p className="text-muted">
                Все записи и профили голосов хранятся в выбранных вами папках. Любую встречу, голос или историю чата можно удалить в любой момент.
              </p>
            </section>
          </div>

          <div className="flex items-center justify-end border-t border-separator/70 bg-surface-secondary/30 px-5 py-3">
            <Button
              size="sm"
              variant="default"
              onClick={() => onOpenChange(false)}
              className="h-8 rounded-xl px-4 text-xs"
            >
              Понятно
            </Button>
          </div>
        </DialogPrimitive.Content>
      </DialogPrimitive.Portal>
    </DialogPrimitive.Root>
  );
}
