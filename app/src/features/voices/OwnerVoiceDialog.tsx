import { useEffect, useState } from "react";
import * as DialogPrimitive from "@radix-ui/react-dialog";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { CheckCircle2, Mic, X } from "lucide-react";
import { Button } from "../../components/ui/button";
import { Spinner } from "../../components/ui/spinner";
import { api } from "../../lib/ipc";
import { useRecordingStore } from "../../lib/recordingStore";
import { useUiStore } from "../../lib/store";

const READING_TEXT =
  "Сегодня обсуждаем план релиза и распределяем задачи по команде. После созвона подведём краткие итоги и проверим сроки по каждому этапу.";

interface Props {
  open: boolean;
  enrolled: boolean;
  sampleCount: number;
  onOpenChange: (open: boolean) => void;
}

export function OwnerVoiceDialog({
  open,
  enrolled,
  sampleCount,
  onOpenChange,
}: Props) {
  const qc = useQueryClient();
  const isRecordingMeeting = useRecordingStore((s) => s.recording.active);
  const showToast = useUiStore((s) => s.showToast);

  const [secondsLeft, setSecondsLeft] = useState<number | null>(null);
  const [doneCount, setDoneCount] = useState<number | null>(null);
  const [err, setErr] = useState<string | null>(null);

  const enrollMut = useMutation({
    mutationFn: () => api.enrollOwnerVoice(5),
    onSuccess: (status) => {
      setErr(null);
      setDoneCount(status.sample_count);
      qc.invalidateQueries({ queryKey: ["owner-voice"] });
      qc.invalidateQueries({ queryKey: ["voices"] });
      showToast("Образец вашего голоса сохранён", "success");
    },
    onError: (e) => {
      setErr(String(e));
    },
  });

  useEffect(() => {
    if (!open) {
      setSecondsLeft(null);
      setDoneCount(null);
      setErr(null);
    }
  }, [open]);

  useEffect(() => {
    if (!enrollMut.isPending) {
      setSecondsLeft(null);
      return;
    }
    setSecondsLeft(5);
    const id = window.setInterval(() => {
      setSecondsLeft((prev) => (prev !== null && prev > 1 ? prev - 1 : 1));
    }, 1000);
    return () => window.clearInterval(id);
  }, [enrollMut.isPending]);

  return (
    <DialogPrimitive.Root
      open={open}
      onOpenChange={(next) => {
        if (!enrollMut.isPending) onOpenChange(next);
      }}
    >
      <DialogPrimitive.Portal>
        <DialogPrimitive.Overlay className="meet-fade-in fixed inset-0 z-50 bg-black/45 backdrop-blur-[2px]" />
        <DialogPrimitive.Content className="meet-popover fixed left-1/2 top-1/2 z-50 w-full max-w-md -translate-x-1/2 -translate-y-1/2 rounded-2xl border border-border/80 bg-surface p-5 shadow-2xl outline-none">
          <div className="flex items-start justify-between gap-3">
            <div className="flex items-center gap-2.5">
              <div className="flex h-9 w-9 shrink-0 items-center justify-center rounded-xl bg-accent/15 text-accent">
                <Mic className="h-4.5 w-4.5" />
              </div>
              <div>
                <DialogPrimitive.Title className="text-[15px] font-semibold tracking-tight text-foreground">
                  {enrolled ? "Перезаписать мой голос" : "Записать мой голос"}
                </DialogPrimitive.Title>
                <DialogPrimitive.Description className="mt-0.5 text-xs text-muted">
                  Прочитайте фразу ниже обычным голосом (5 секунд)
                </DialogPrimitive.Description>
              </div>
            </div>
            <button
              type="button"
              disabled={enrollMut.isPending}
              onClick={() => onOpenChange(false)}
              aria-label="Закрыть окно"
              className="rounded-lg p-1 text-muted hover:bg-surface-secondary hover:text-foreground disabled:opacity-40"
            >
              <X className="h-4 w-4" />
            </button>
          </div>

          <div className="mt-4 space-y-3.5">
            <div className="rounded-xl border border-border/65 bg-surface-secondary/50 px-4 py-3.5 text-[13.5px] leading-relaxed text-foreground">
              «{READING_TEXT}»
            </div>

            <p className="text-xs leading-relaxed text-muted">
              Meet сохранит только математический отпечаток (WeSpeaker 256d), чтобы надёжно отличать вас от собеседников рядом. Аудиозапись фразы не сохраняется.
            </p>

            {isRecordingMeeting && (
              <div className="rounded-xl border border-amber-500/35 bg-amber-500/10 px-3 py-2 text-xs text-amber-700 dark:text-amber-300">
                Сейчас идёт запись встречи — микрофон занят. Остановите встречу, чтобы записать образец голоса.
              </div>
            )}

            {enrollMut.isPending && secondsLeft !== null && (
              <div className="space-y-1.5 rounded-xl border border-accent/30 bg-accent/8 px-3.5 py-2.5">
                <div className="flex items-center justify-between text-xs">
                  <span className="flex items-center gap-2 font-medium text-foreground">
                    <Spinner size="sm" />
                    Идёт запись образца…
                  </span>
                  <span className="font-mono font-semibold tabular-nums text-accent">
                    {secondsLeft} с
                  </span>
                </div>
                <div className="h-1.5 w-full overflow-hidden rounded-full bg-surface-tertiary">
                  <div
                    className="h-full rounded-full bg-accent transition-[width] duration-700"
                    style={{
                      width: `${Math.min(100, ((6 - secondsLeft) / 5) * 100)}%`,
                    }}
                  />
                </div>
              </div>
            )}

            {doneCount !== null && !enrollMut.isPending && (
              <div className="flex items-center gap-2 rounded-xl border border-emerald-500/30 bg-emerald-500/10 px-3.5 py-2.5 text-xs font-medium text-emerald-700 dark:text-emerald-400">
                <CheckCircle2 className="h-4 w-4 shrink-0" />
                Образец сохранён (всего образцов: {doneCount})
              </div>
            )}

            {err && (
              <div className="rounded-xl border border-danger/35 bg-danger/10 px-3 py-2 text-xs text-danger">
                {err}
              </div>
            )}
          </div>

          <div className="mt-5 flex items-center justify-between gap-2">
            <span className="text-[11px] text-muted">
              {sampleCount > 0 ? `Текущих образцов: ${sampleCount}` : "Образцов пока нет"}
            </span>
            <div className="flex items-center gap-2">
              <Button
                size="sm"
                variant="secondary"
                disabled={enrollMut.isPending}
                onClick={() => onOpenChange(false)}
                className="h-8 rounded-xl px-3.5 text-xs"
              >
                {doneCount !== null ? "Готово" : "Отмена"}
              </Button>
              <Button
                size="sm"
                variant="default"
                disabled={enrollMut.isPending || isRecordingMeeting}
                onClick={() => {
                  setDoneCount(null);
                  setErr(null);
                  enrollMut.mutate();
                }}
                className="h-8 gap-1.5 rounded-xl px-4 text-xs"
              >
                <Mic className="h-3.5 w-3.5" />
                {enrollMut.isPending
                  ? `Слушаю (${secondsLeft ?? 5} с)…`
                  : doneCount !== null
                    ? "Записать ещё образец"
                    : "Начать запись"}
              </Button>
            </div>
          </div>
        </DialogPrimitive.Content>
      </DialogPrimitive.Portal>
    </DialogPrimitive.Root>
  );
}
