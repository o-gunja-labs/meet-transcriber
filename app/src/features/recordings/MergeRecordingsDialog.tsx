import { useEffect, useMemo, useRef, useState } from "react";
import * as DialogPrimitive from "@radix-ui/react-dialog";
import { Combine, X } from "lucide-react";
import { Button } from "../../components/ui/button";
import { Checkbox } from "../../components/ui/checkbox";
import { formatDateTime, formatShortDuration } from "../../lib/format";
import type { RecordingSummary } from "../../lib/types";

interface Props {
  open: boolean;
  recordings: RecordingSummary[];
  pending: boolean;
  onOpenChange: (open: boolean) => void;
  onConfirm: (title: string, keepOriginals: boolean) => void;
}

export function MergeRecordingsDialog({
  open,
  recordings,
  pending,
  onOpenChange,
  onConfirm,
}: Props) {
  const ordered = useMemo(
    () =>
      [...recordings].sort((a, b) => a.started_at.localeCompare(b.started_at)),
    [recordings],
  );

  const totalDuration = useMemo(
    () => ordered.reduce((acc, r) => acc + r.duration_s, 0),
    [ordered],
  );

  const [title, setTitle] = useState("");
  const [keepOriginals, setKeepOriginals] = useState(true);
  const inputRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    if (!open || ordered.length === 0) return;
    setTitle(`${ordered[0].title} (объединённая)`);
    setKeepOriginals(true);
    const raf = requestAnimationFrame(() => {
      inputRef.current?.focus();
      inputRef.current?.select();
    });
    return () => cancelAnimationFrame(raf);
  }, [open, ordered]);

  return (
    <DialogPrimitive.Root
      open={open}
      onOpenChange={(next) => {
        if (!pending) onOpenChange(next);
      }}
    >
      <DialogPrimitive.Portal>
        <DialogPrimitive.Overlay className="meet-fade-in fixed inset-0 z-50 bg-black/45 backdrop-blur-[2px]" />
        <DialogPrimitive.Content className="meet-popover fixed left-1/2 top-1/2 z-50 w-full max-w-md -translate-x-1/2 -translate-y-1/2 rounded-2xl border border-border/80 bg-surface p-5 shadow-2xl outline-none">
          <div className="flex items-start justify-between gap-3">
            <div className="flex items-center gap-2.5">
              <div className="flex h-8 w-8 shrink-0 items-center justify-center rounded-xl bg-accent/15 text-accent">
                <Combine className="h-4 w-4" />
              </div>
              <div>
                <DialogPrimitive.Title className="text-[15px] font-semibold tracking-tight text-foreground">
                  Объединить встречи ({ordered.length})
                </DialogPrimitive.Title>
                <DialogPrimitive.Description className="mt-0.5 text-xs text-muted">
                  Аудиодорожки и расшифровки склеятся по порядку времени
                </DialogPrimitive.Description>
              </div>
            </div>
            <button
              type="button"
              disabled={pending}
              onClick={() => onOpenChange(false)}
              aria-label="Закрыть окно"
              className="rounded-lg p-1 text-muted hover:bg-surface-secondary hover:text-foreground disabled:opacity-40"
            >
              <X className="h-4 w-4" />
            </button>
          </div>

          <form
            className="mt-4 space-y-4"
            onSubmit={(e) => {
              e.preventDefault();
              if (!pending && ordered.length >= 2) {
                onConfirm(title.trim() || ordered[0].title, keepOriginals);
              }
            }}
          >
            <div>
              <label
                htmlFor="merge-title-input"
                className="mb-1.5 block text-xs font-medium text-foreground"
              >
                Название объединённой встречи
              </label>
              <input
                id="merge-title-input"
                ref={inputRef}
                value={title}
                onChange={(e) => setTitle(e.target.value)}
                placeholder="Название новой встречи…"
                className="h-9 w-full rounded-xl border border-border/75 bg-surface-secondary/50 px-3 text-xs text-foreground outline-none placeholder:text-muted focus:border-accent/65 focus:ring-2 focus:ring-accent/25"
              />
            </div>

            <div className="space-y-1.5">
              <div className="flex items-center justify-between text-[11px] font-medium text-muted">
                <span>Порядок склейки</span>
                <span className="font-mono tabular-nums">
                  Итого: {formatShortDuration(totalDuration)}
                </span>
              </div>
              <ol className="max-h-40 space-y-1 overflow-y-auto rounded-xl border border-border/60 bg-surface-secondary/35 p-2 text-xs">
                {ordered.map((r, i) => (
                  <li
                    key={r.id}
                    className="flex items-center justify-between gap-2 rounded-lg px-2 py-1"
                  >
                    <div className="min-w-0 flex-1">
                      <div className="truncate font-medium text-foreground">
                        {i + 1}. {r.title}
                      </div>
                      <div className="text-[10.5px] text-muted">
                        {formatDateTime(r.started_at)}
                      </div>
                    </div>
                    <span className="shrink-0 font-mono text-[11px] tabular-nums text-muted">
                      {formatShortDuration(r.duration_s)}
                    </span>
                  </li>
                ))}
              </ol>
            </div>

            <label className="flex cursor-pointer items-center gap-2 text-xs text-muted hover:text-foreground">
              <Checkbox
                checked={keepOriginals}
                onCheckedChange={(v) => setKeepOriginals(Boolean(v))}
              />
              Сохранить исходные записи в библиотеке
            </label>

            {!keepOriginals && (
              <p className="rounded-xl border border-amber-500/35 bg-amber-500/10 px-3 py-2 text-[11px] text-amber-700 dark:text-amber-300">
                Исходные {ordered.length} записи будут удалены с диска после создания объединённой встречи.
              </p>
            )}

            <div className="flex items-center justify-end gap-2 pt-1">
              <Button
                type="button"
                size="sm"
                variant="secondary"
                disabled={pending}
                onClick={() => onOpenChange(false)}
                className="h-8 rounded-xl px-3.5 text-xs"
              >
                Отмена
              </Button>
              <Button
                type="submit"
                size="sm"
                variant="default"
                disabled={pending || ordered.length < 2}
                className="h-8 gap-1.5 rounded-xl px-4 text-xs"
              >
                <Combine className="h-3.5 w-3.5" />
                {pending ? "Склеиваю…" : `Объединить (${ordered.length})`}
              </Button>
            </div>
          </form>
        </DialogPrimitive.Content>
      </DialogPrimitive.Portal>
    </DialogPrimitive.Root>
  );
}
