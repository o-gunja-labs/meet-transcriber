import { useEffect, useId, useRef, useState, type KeyboardEvent } from "react";
import * as DialogPrimitive from "@radix-ui/react-dialog";
import { Check } from "lucide-react";
import { Button } from "../../components/ui/button";
import type { GroupDef } from "../../lib/types";

export const GROUP_COLORS: { color: string; label: string }[] = [
  { color: "#3b82f6", label: "Синий" },
  { color: "#8b5cf6", label: "Фиолетовый" },
  { color: "#10b981", label: "Изумрудный" },
  { color: "#06b6d4", label: "Бирюзовый" },
  { color: "#f59e0b", label: "Янтарный" },
  { color: "#ef4444", label: "Красный" },
  { color: "#ec4899", label: "Розовый" },
  { color: "#64748b", label: "Серый" },
];

export interface GroupDialogProps {
  open: boolean;
  mode: "create" | "edit";
  initial?: GroupDef | null;
  existing: GroupDef[];
  pending?: boolean;
  onOpenChange: (open: boolean) => void;
  onSubmit: (name: string, color: string) => void;
}

export function GroupDialog({
  open,
  mode,
  initial,
  existing,
  pending = false,
  onOpenChange,
  onSubmit,
}: GroupDialogProps) {
  const [name, setName] = useState("");
  const [color, setColor] = useState(GROUP_COLORS[0].color);
  const [error, setError] = useState<string | null>(null);
  const inputRef = useRef<HTMLInputElement>(null);
  const errorId = useId();
  const colorLabelId = useId();

  useEffect(() => {
    if (!open) return;
    setName(initial?.name ?? "");
    setColor(initial?.color ?? GROUP_COLORS[existing.length % GROUP_COLORS.length].color);
    setError(null);
    const raf = requestAnimationFrame(() => {
      inputRef.current?.focus();
      inputRef.current?.select();
    });
    return () => cancelAnimationFrame(raf);
  }, [existing.length, initial, open]);

  const handleSubmit = () => {
    const trimmed = name.trim();
    if (!trimmed) {
      setError("Введите название группы");
      inputRef.current?.focus();
      return;
    }
    if (trimmed.length > 48) {
      setError("Название не длиннее 48 символов");
      inputRef.current?.focus();
      return;
    }
    const lower = trimmed.toLowerCase();
    const duplicate = existing.some(
      (g) => g.id !== initial?.id && g.name.trim().toLowerCase() === lower,
    );
    if (duplicate) {
      setError("Группа с таким названием уже есть");
      inputRef.current?.focus();
      return;
    }
    onSubmit(trimmed, color);
  };

  const handlePaletteKey = (e: KeyboardEvent<HTMLDivElement>) => {
    const idx = GROUP_COLORS.findIndex(
      (c) => c.color.toLowerCase() === color.toLowerCase(),
    );
    let next = -1;
    if (e.key === "ArrowRight" || e.key === "ArrowDown") {
      next = (idx + 1 + GROUP_COLORS.length) % GROUP_COLORS.length;
    } else if (e.key === "ArrowLeft" || e.key === "ArrowUp") {
      next = (idx - 1 + GROUP_COLORS.length) % GROUP_COLORS.length;
    } else if (e.key === "Home") {
      next = 0;
    } else if (e.key === "End") {
      next = GROUP_COLORS.length - 1;
    }
    if (next >= 0) {
      e.preventDefault();
      setColor(GROUP_COLORS[next].color);
      const buttons = e.currentTarget.querySelectorAll<HTMLButtonElement>("[role=radio]");
      buttons[next]?.focus();
    }
  };

  return (
    <DialogPrimitive.Root open={open} onOpenChange={onOpenChange}>
      <DialogPrimitive.Portal>
        <DialogPrimitive.Overlay className="meet-fade-in fixed inset-0 z-50 bg-black/45 backdrop-blur-[2px]" />
        <DialogPrimitive.Content className="meet-popover fixed left-1/2 top-1/2 z-50 w-full max-w-sm -translate-x-1/2 -translate-y-1/2 rounded-2xl border border-border/80 bg-surface p-5 shadow-2xl outline-none">
          <DialogPrimitive.Title className="text-[15px] font-semibold tracking-tight text-foreground">
            {mode === "create" ? "Новая группа" : "Изменить группу"}
          </DialogPrimitive.Title>
          <DialogPrimitive.Description className="mt-1 text-xs text-muted">
            Группы помогают разделять встречи по проектам и командам.
          </DialogPrimitive.Description>

          <form
            className="mt-4 space-y-4"
            onSubmit={(e) => {
              e.preventDefault();
              handleSubmit();
            }}
          >
            <div>
              <label
                htmlFor="group-name-input"
                className="mb-1.5 block text-xs font-medium text-foreground"
              >
                Название
              </label>
              <input
                id="group-name-input"
                ref={inputRef}
                value={name}
                maxLength={48}
                aria-invalid={error ? true : undefined}
                aria-describedby={error ? errorId : undefined}
                onChange={(e) => {
                  setName(e.target.value);
                  setError(null);
                }}
                placeholder="Например, Проект Альфа"
                className="h-9 w-full rounded-xl border border-border/80 bg-surface-secondary/50 px-3 text-xs text-foreground outline-none transition-colors placeholder:text-muted focus:border-accent/70 focus:ring-2 focus:ring-accent/30"
              />
              {error && (
                <p
                  id={errorId}
                  role="alert"
                  className="mt-1.5 text-[11px] text-danger"
                >
                  {error}
                </p>
              )}
            </div>

            <div>
              <div
                id={colorLabelId}
                className="mb-2 text-xs font-medium text-foreground"
              >
                Цвет
              </div>
              <div
                role="radiogroup"
                aria-labelledby={colorLabelId}
                onKeyDown={handlePaletteKey}
                className="flex flex-wrap items-center gap-2"
              >
                {GROUP_COLORS.map((item) => {
                  const selected =
                    item.color.toLowerCase() === color.toLowerCase();
                  return (
                    <button
                      key={item.color}
                      type="button"
                      role="radio"
                      aria-checked={selected}
                      aria-label={item.label}
                      tabIndex={selected ? 0 : -1}
                      onClick={() => setColor(item.color)}
                      style={{ backgroundColor: item.color }}
                      className={`flex h-7 w-7 items-center justify-center rounded-full text-white transition-transform hover:scale-105 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent focus-visible:ring-offset-2 focus-visible:ring-offset-surface ${
                        selected ? "scale-105 ring-2 ring-foreground/70 ring-offset-2 ring-offset-surface" : ""
                      }`}
                    >
                      {selected && <Check className="h-3.5 w-3.5 stroke-[2.5]" />}
                    </button>
                  );
                })}
              </div>
            </div>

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
                disabled={pending}
                className="h-8 rounded-xl px-3.5 text-xs"
              >
                {mode === "create" ? "Создать" : "Сохранить"}
              </Button>
            </div>
          </form>
        </DialogPrimitive.Content>
      </DialogPrimitive.Portal>
    </DialogPrimitive.Root>
  );
}
