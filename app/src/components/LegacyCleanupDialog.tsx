import { useEffect, useMemo, useState } from "react";
import * as DialogPrimitive from "@radix-ui/react-dialog";
import { AlertTriangle, HardDrive, ShieldCheck, Trash2, X } from "lucide-react";
import { Button } from "./ui/button";
import { Checkbox } from "./ui/checkbox";
import { Spinner } from "./ui/spinner";
import type { LegacyCleanupReport } from "../lib/types";

interface Props {
  open: boolean;
  report: LegacyCleanupReport | null;
  busy: boolean;
  onOpenChange: (open: boolean) => void;
  onConfirm: (selectedIds: string[]) => void;
}

export function formatStorageBytes(bytes: number): string {
  if (bytes >= 1024 * 1024 * 1024) {
    return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} ГБ`;
  }
  if (bytes >= 1024 * 1024) {
    return `${(bytes / (1024 * 1024)).toFixed(1)} МБ`;
  }
  if (bytes >= 1024) {
    return `${Math.round(bytes / 1024)} КБ`;
  }
  return `${bytes} Б`;
}

export interface CleanupRow {
  key: string;
  ids: string[];
  label: string;
  bytes: number;
  detail?: string;
  warning?: string | null;
  defaultSelected: boolean;
}

export function buildCleanupRows(report: LegacyCleanupReport | null): CleanupRow[] {
  if (!report) return [];
  const major: CleanupRow[] = [];
  const miscIds: string[] = [];
  let miscBytes = 0;

  for (const item of report.items) {
    if (item.is_dir || item.bytes >= 1024 * 1024) {
      major.push({
        key: item.id,
        ids: [item.id],
        label: item.label,
        bytes: item.bytes,
        detail: item.path,
        warning: item.warning ?? null,
        defaultSelected: item.default_selected !== false,
      });
    } else {
      miscIds.push(item.id);
      miscBytes += item.bytes;
    }
  }

  if (miscIds.length > 0) {
    major.push({
      key: "misc-files",
      ids: miscIds,
      label: `Служебные файлы и логи 0.6.x (${miscIds.length} шт.)`,
      bytes: miscBytes,
      defaultSelected: true,
    });
  }
  return major;
}

export function LegacyCleanupDialog({
  open,
  report,
  busy,
  onOpenChange,
  onConfirm,
}: Props) {
  const rows = useMemo(() => buildCleanupRows(report), [report]);
  const [checkedKeys, setCheckedKeys] = useState<Set<string>>(new Set());

  useEffect(() => {
    if (!open) return;
    setCheckedKeys(
      new Set(rows.filter((r) => r.defaultSelected).map((r) => r.key)),
    );
  }, [open, rows]);

  const toggleKey = (key: string) => {
    setCheckedKeys((prev) => {
      const next = new Set(prev);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      return next;
    });
  };

  const selectedBytes = useMemo(
    () =>
      rows
        .filter((r) => checkedKeys.has(r.key))
        .reduce((acc, r) => acc + r.bytes, 0),
    [rows, checkedKeys],
  );

  const selectedIds = useMemo(
    () => rows.filter((r) => checkedKeys.has(r.key)).flatMap((r) => r.ids),
    [rows, checkedKeys],
  );

  const selectedLabel = formatStorageBytes(selectedBytes);

  return (
    <DialogPrimitive.Root
      open={open}
      onOpenChange={(next: boolean) => !busy && onOpenChange(next)}
    >
      <DialogPrimitive.Portal>
        <DialogPrimitive.Overlay className="meet-fade-in fixed inset-0 z-50 bg-black/50 backdrop-blur-[2px]" />
        <DialogPrimitive.Content className="meet-dialog-in fixed left-1/2 top-1/2 z-50 w-[min(92vw,34rem)] -translate-x-1/2 -translate-y-1/2 rounded-2xl border border-border/80 bg-surface p-5 shadow-2xl outline-none">
          <div className="flex items-start justify-between gap-3">
            <div>
              <DialogPrimitive.Title className="flex items-center gap-2 text-[15px] font-semibold tracking-tight text-foreground">
                <HardDrive className="h-4 w-4 text-accent" />
                Очистить файлы прошлой версии 0.6.x
              </DialogPrimitive.Title>
              <DialogPrimitive.Description className="mt-1.5 text-xs leading-relaxed text-muted">
                Отметьте, какие файлы прошлой версии удалить. Выбрано{" "}
                <span className="font-mono font-medium text-foreground">
                  {selectedLabel}
                </span>{" "}
                из{" "}
                <span className="font-mono text-foreground">
                  {formatStorageBytes(report?.total_bytes ?? 0)}
                </span>
                .
              </DialogPrimitive.Description>
            </div>
            <button
              type="button"
              disabled={busy}
              onClick={() => onOpenChange(false)}
              aria-label="Закрыть"
              className="rounded-lg p-1 text-muted transition-colors hover:bg-surface-secondary hover:text-foreground disabled:opacity-40"
            >
              <X className="h-4 w-4" />
            </button>
          </div>

          <div className="mt-4 max-h-60 space-y-1.5 overflow-y-auto rounded-xl border border-border/70 bg-surface-secondary/50 p-2.5">
            {rows.map((row) => {
              const checked = checkedKeys.has(row.key);
              return (
                <label
                  key={row.key}
                  className="flex cursor-pointer items-start gap-2.5 rounded-lg bg-surface/85 px-2.5 py-2 text-xs transition-colors hover:bg-surface"
                >
                  <Checkbox
                    checked={checked}
                    disabled={busy}
                    onCheckedChange={() => toggleKey(row.key)}
                    className="mt-0.5"
                  />
                  <div className="min-w-0 flex-1">
                    <div className="font-medium text-foreground">{row.label}</div>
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

          <div className="mt-3.5 flex items-start gap-2 rounded-xl border border-emerald-500/20 bg-emerald-500/5 px-3 py-2.5 text-xs text-muted">
            <ShieldCheck className="mt-0.5 h-4 w-4 shrink-0 text-emerald-500" />
            <div className="leading-relaxed">
              Записи встреч, база голосов, настройки и модели Meet 1.0 останутся на
              месте. Если позже решите вернуться на 0.6.8, ему понадобится скачать
              Python-движок заново.
            </div>
          </div>

          <div className="mt-5 flex items-center justify-end gap-2">
            <Button
              size="sm"
              variant="secondary"
              disabled={busy}
              onClick={() => onOpenChange(false)}
              className="h-8 rounded-xl px-3.5 text-xs"
            >
              Отмена
            </Button>
            <Button
              size="sm"
              variant="destructive"
              disabled={busy || selectedIds.length === 0}
              className="h-8 gap-1.5 rounded-xl px-3.5 text-xs"
              onClick={() => onConfirm(selectedIds)}
            >
              {busy ? <Spinner size="sm" /> : <Trash2 className="h-3.5 w-3.5" />}
              Удалить выбранное ({selectedLabel})
            </Button>
          </div>
        </DialogPrimitive.Content>
      </DialogPrimitive.Portal>
    </DialogPrimitive.Root>
  );
}
