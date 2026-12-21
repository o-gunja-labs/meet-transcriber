import { useEffect, useState } from "react";
import * as DialogPrimitive from "@radix-ui/react-dialog";
import { useMutation } from "@tanstack/react-query";
import { Check, Pencil, Play, Sparkles, Wand2, X } from "lucide-react";
import { Button } from "../../components/ui/button";
import { Checkbox } from "../../components/ui/checkbox";
import { Spinner } from "../../components/ui/spinner";
import {
  AiModelPickerSection,
  type AiRunTarget,
} from "../../components/AiModelRunMenu";
import { formatDuration, speakerBadgeClass } from "../../lib/format";
import { trackActivity } from "../../lib/activityStore";
import { api } from "../../lib/ipc";
import { playClock, useUiStore } from "../../lib/store";
import type { ImproveEdit } from "../../lib/types";

interface Props {
  open: boolean;
  recordingId: string;
  hasAudio: boolean;
  onOpenChange: (open: boolean) => void;
  onApplied: () => void;
}

type Phase = "setup" | "loading" | "review";

interface DraftEdit extends ImproveEdit {
  checked: boolean;
}

export function ImproveDialog({
  open,
  recordingId,
  hasAudio,
  onOpenChange,
  onApplied,
}: Props) {
  const showToast = useUiStore((s) => s.showToast);

  const [phase, setPhase] = useState<Phase>("setup");
  const [scope, setScope] = useState<"terms" | "all">("terms");
  const [runTarget, setRunTarget] = useState<AiRunTarget>({
    provider: null,
    model: null,
  });
  const [edits, setEdits] = useState<DraftEdit[]>([]);
  const [editingIdx, setEditingIdx] = useState<number | null>(null);
  const [err, setErr] = useState<string | null>(null);

  useEffect(() => {
    if (!open) {
      setPhase("setup");
      setEdits([]);
      setEditingIdx(null);
      setErr(null);
    }
  }, [open]);

  const previewMut = useMutation({
    mutationFn: (chosenScope: "terms" | "all") =>
      trackActivity(
        {
          id: `improve-preview-${recordingId}`,
          label: runTarget.label
            ? `Проверяю термины (${runTarget.label})`
            : "Проверяю термины и ошибки",
          recordingId,
        },
        () =>
          api.previewImproveTranscript(
            recordingId,
            chosenScope,
            runTarget.provider,
            runTarget.model,
          ),
      ),
    onMutate: () => {
      setErr(null);
      setPhase("loading");
    },
    onSuccess: (items) => {
      setEdits(items.map((e) => ({ ...e, checked: true })));
      setPhase("review");
    },
    onError: (e) => {
      setErr(String(e));
      setPhase("setup");
    },
  });

  const applyMut = useMutation({
    mutationFn: () => {
      const selected = edits
        .filter((e) => e.checked && e.new_text.trim() && e.new_text.trim() !== e.old_text)
        .map((e) => ({ index: e.index, new_text: e.new_text.trim() }));
      return trackActivity(
        {
          id: `improve-apply-${recordingId}`,
          label: "Применяю правки расшифровки",
          recordingId,
        },
        () => api.applyImproveEdits(recordingId, selected),
      );
    },
    onSuccess: (count) => {
      onApplied();
      showToast(
        count > 0
          ? `Улучшено реплик: ${count}`
          : "Правки не потребовались",
        "success",
      );
      onOpenChange(false);
    },
    onError: (e) => setErr(String(e)),
  });

  const selectedCount = edits.filter((e) => e.checked).length;
  const allChecked = edits.length > 0 && selectedCount === edits.length;

  return (
    <DialogPrimitive.Root
      open={open}
      onOpenChange={(next) => {
        if (!applyMut.isPending) onOpenChange(next);
      }}
    >
      <DialogPrimitive.Portal>
        <DialogPrimitive.Overlay className="meet-fade-in fixed inset-0 z-50 bg-black/45 backdrop-blur-[2px]" />
        <DialogPrimitive.Content className="meet-popover fixed left-1/2 top-1/2 z-50 flex max-h-[85vh] w-full max-w-2xl -translate-x-1/2 -translate-y-1/2 flex-col overflow-hidden rounded-2xl border border-border/80 bg-surface shadow-2xl outline-none">
          <div className="flex items-start justify-between gap-3 border-b border-separator/70 px-5 py-4">
            <div className="flex items-center gap-2.5">
              <div className="flex h-8 w-8 shrink-0 items-center justify-center rounded-xl bg-accent/15 text-accent">
                <Wand2 className="h-4 w-4" />
              </div>
              <div>
                <DialogPrimitive.Title className="text-[15px] font-semibold tracking-tight text-foreground">
                  Улучшить расшифровку
                </DialogPrimitive.Title>
                <DialogPrimitive.Description className="mt-0.5 text-xs text-muted">
                  ИИ предложит исправления — вы проверите каждую реплику перед применением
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

          <div className="flex-1 space-y-4 overflow-y-auto px-5 py-4">
            {phase === "setup" && (
              <>
                <div className="space-y-2">
                  <div className="text-xs font-medium text-foreground">Что проверять</div>
                  <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
                    <button
                      type="button"
                      onClick={() => setScope("terms")}
                      className={`rounded-xl border p-3 text-left transition-colors ${
                        scope === "terms"
                          ? "border-accent/65 bg-accent/8"
                          : "border-border/70 bg-surface-secondary/35 hover:bg-surface-secondary/65"
                      }`}
                    >
                      <div className="text-xs font-semibold text-foreground">
                        Только термины и имена
                      </div>
                      <p className="mt-1 text-[11px] leading-snug text-muted">
                        Названия технологий, аббревиатуры, сервисы и имена с учётом вашего словаря
                      </p>
                    </button>
                    <button
                      type="button"
                      onClick={() => setScope("all")}
                      className={`rounded-xl border p-3 text-left transition-colors ${
                        scope === "all"
                          ? "border-accent/65 bg-accent/8"
                          : "border-border/70 bg-surface-secondary/35 hover:bg-surface-secondary/65"
                      }`}
                    >
                      <div className="text-xs font-semibold text-foreground">
                        Термины и ошибки речи
                      </div>
                      <p className="mt-1 text-[11px] leading-snug text-muted">
                        Исправляет явные ошибки распознавания в обычных словах, не меняя смысл фраз
                      </p>
                    </button>
                  </div>
                </div>

                <div className="rounded-xl border border-border/60 bg-surface-secondary/25 p-3">
                  <AiModelPickerSection
                    value={runTarget}
                    onChange={setRunTarget}
                  />
                </div>

                {err && (
                  <div className="rounded-xl border border-danger/35 bg-danger/10 px-3 py-2 text-xs text-danger">
                    {err}
                  </div>
                )}
              </>
            )}

            {phase === "loading" && (
              <div className="flex flex-col items-center justify-center gap-3 py-14 text-center">
                <Spinner size="md" />
                <div className="space-y-1">
                  <p className="text-xs font-medium text-foreground">
                    ИИ анализирует расшифровку…
                  </p>
                  <p className="text-[11px] text-muted">
                    Ищем искажённые термины и ошибки распознавания
                  </p>
                </div>
              </div>
            )}

            {phase === "review" && (
              <>
                {edits.length === 0 ? (
                  <div className="flex flex-col items-center justify-center gap-2 py-12 text-center">
                    <Sparkles className="h-6 w-6 text-emerald-500" />
                    <p className="text-sm font-medium text-foreground">
                      Расшифровка уже аккуратная
                    </p>
                    <p className="max-w-sm text-xs text-muted">
                      ИИ не нашёл терминов или слов, требующих исправления в этой встрече.
                    </p>
                  </div>
                ) : (
                  <div className="space-y-3">
                    <div className="flex items-center justify-between gap-2 text-xs">
                      <label className="flex cursor-pointer items-center gap-2 font-medium text-foreground">
                        <Checkbox
                          checked={
                            allChecked
                              ? true
                              : selectedCount > 0
                                ? "indeterminate"
                                : false
                          }
                          onCheckedChange={() => {
                            const next = !allChecked;
                            setEdits((prev) =>
                              prev.map((e) => ({ ...e, checked: next })),
                            );
                          }}
                        />
                        Выбрано правок: {selectedCount} из {edits.length}
                      </label>
                      <button
                        type="button"
                        onClick={() => previewMut.mutate(scope)}
                        className="text-[11px] font-medium text-accent hover:underline"
                      >
                        Проверить заново
                      </button>
                    </div>

                    <ul className="space-y-2.5">
                      {edits.map((item) => {
                        const isEditing = editingIdx === item.index;
                        return (
                          <li
                            key={item.index}
                            className={`rounded-xl border p-3 text-xs transition-colors ${
                              item.checked
                                ? "border-border/75 bg-surface-secondary/35"
                                : "border-border/45 bg-surface-secondary/15 opacity-60"
                            }`}
                          >
                            <div className="mb-2 flex items-center justify-between gap-2">
                              <div className="flex items-center gap-2">
                                <Checkbox
                                  checked={item.checked}
                                  onCheckedChange={(v) =>
                                    setEdits((prev) =>
                                      prev.map((e) =>
                                        e.index === item.index
                                          ? { ...e, checked: Boolean(v) }
                                          : e,
                                      ),
                                    )
                                  }
                                />
                                <span
                                  className={`rounded-md px-1.5 py-0.5 text-[10.5px] font-medium ${speakerBadgeClass(
                                    item.speaker || "Собеседник",
                                  )}`}
                                >
                                  {item.speaker || "Собеседник"}
                                </span>
                                {hasAudio ? (
                                  <button
                                    type="button"
                                    onClick={() => playClock.seek(item.start)}
                                    className="inline-flex items-center gap-1 rounded-md bg-accent/12 px-1.5 py-0.5 font-mono text-[10.5px] tabular-nums text-accent hover:bg-accent/22"
                                  >
                                    <Play className="h-2.5 w-2.5 fill-current" />
                                    {formatDuration(item.start)}
                                  </button>
                                ) : (
                                  <span className="font-mono text-[10.5px] tabular-nums text-muted">
                                    {formatDuration(item.start)}
                                  </span>
                                )}
                              </div>
                              <button
                                type="button"
                                onClick={() =>
                                  setEditingIdx(isEditing ? null : item.index)
                                }
                                className="inline-flex items-center gap-1 rounded-md px-1.5 py-0.5 text-[11px] text-muted hover:bg-surface hover:text-foreground"
                              >
                                {isEditing ? (
                                  <>
                                    <Check className="h-3 w-3 text-emerald-500" />
                                    Готово
                                  </>
                                ) : (
                                  <>
                                    <Pencil className="h-3 w-3" />
                                    Править
                                  </>
                                )}
                              </button>
                            </div>

                            <div className="space-y-1.5 pl-6">
                              <div className="rounded-lg bg-danger/8 px-2.5 py-1.5 text-[11.5px] leading-relaxed text-muted line-through">
                                {item.old_text}
                              </div>
                              {isEditing ? (
                                <textarea
                                  rows={2}
                                  autoFocus
                                  value={item.new_text}
                                  onChange={(e) => {
                                    const val = e.target.value;
                                    setEdits((prev) =>
                                      prev.map((x) =>
                                        x.index === item.index
                                          ? { ...x, new_text: val, checked: true }
                                          : x,
                                      ),
                                    );
                                  }}
                                  className="w-full resize-none rounded-lg border border-accent/65 bg-surface px-2.5 py-1.5 text-xs leading-relaxed text-foreground outline-none ring-2 ring-accent/20"
                                />
                              ) : (
                                <div className="rounded-lg bg-emerald-500/10 px-2.5 py-1.5 text-xs leading-relaxed text-foreground">
                                  {item.new_text}
                                </div>
                              )}
                            </div>
                          </li>
                        );
                      })}
                    </ul>
                  </div>
                )}

                <div className="rounded-xl border border-border/60 bg-surface-secondary/25 p-3">
                  <AiModelPickerSection
                    value={runTarget}
                    onChange={setRunTarget}
                  />
                </div>

                {err && (
                  <div className="rounded-xl border border-danger/35 bg-danger/10 px-3 py-2 text-xs text-danger">
                    {err}
                  </div>
                )}
              </>
            )}
          </div>

          <div className="flex items-center justify-end gap-2 border-t border-separator/70 bg-surface-secondary/30 px-5 py-3.5">
            {phase === "setup" && (
              <>
                <Button
                  size="sm"
                  variant="secondary"
                  onClick={() => onOpenChange(false)}
                  className="h-8 rounded-xl px-3.5 text-xs"
                >
                  Отмена
                </Button>
                <Button
                  size="sm"
                  variant="default"
                  onClick={() => previewMut.mutate(scope)}
                  className="h-8 gap-1.5 rounded-xl px-4 text-xs"
                >
                  <Sparkles className="h-3.5 w-3.5" />
                  Найти исправления
                </Button>
              </>
            )}
            {phase === "loading" && (
              <Button
                size="sm"
                variant="secondary"
                onClick={() => onOpenChange(false)}
                className="h-8 rounded-xl px-4 text-xs"
              >
                Закрыть
              </Button>
            )}
            {phase === "review" && (
              <>
                <Button
                  size="sm"
                  variant="secondary"
                  disabled={applyMut.isPending}
                  onClick={() => onOpenChange(false)}
                  className="h-8 rounded-xl px-3.5 text-xs"
                >
                  {edits.length === 0 ? "Закрыть" : "Отмена"}
                </Button>
                {edits.length > 0 && (
                  <Button
                    size="sm"
                    variant="default"
                    disabled={selectedCount === 0 || applyMut.isPending}
                    onClick={() => applyMut.mutate()}
                    className="h-8 gap-1.5 rounded-xl px-4 text-xs"
                  >
                    <Check className="h-3.5 w-3.5" />
                    {applyMut.isPending
                      ? "Применяю…"
                      : `Применить выбранные (${selectedCount})`}
                  </Button>
                )}
              </>
            )}
          </div>
        </DialogPrimitive.Content>
      </DialogPrimitive.Portal>
    </DialogPrimitive.Root>
  );
}
