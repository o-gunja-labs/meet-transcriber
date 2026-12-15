import { useEffect, useState } from "react";
import * as DialogPrimitive from "@radix-ui/react-dialog";
import { useMutation, useQuery } from "@tanstack/react-query";
import { Check, Play, Scissors, X } from "lucide-react";
import { Button } from "../../components/ui/button";
import { Spinner } from "../../components/ui/spinner";
import { formatDuration, formatShortDuration, speakerBadgeClass } from "../../lib/format";
import { api } from "../../lib/ipc";
import { playClock, useUiStore } from "../../lib/store";
import type { SplitPreview } from "../../lib/types";

interface Props {
  open: boolean;
  recordingId: string;
  speakerName: string | null;
  hasAudio: boolean;
  onOpenChange: (open: boolean) => void;
  onApplied: (message: string) => void;
}

export function SplitSpeakerDialog({
  open,
  recordingId,
  speakerName,
  hasAudio,
  onOpenChange,
  onApplied,
}: Props) {
  const showToast = useUiStore((s) => s.showToast);
  const [names, setNames] = useState<Record<string, string>>({});
  const [err, setErr] = useState<string | null>(null);

  const previewQ = useQuery<SplitPreview>({
    queryKey: ["split-preview", recordingId, speakerName],
    queryFn: () => api.previewSplitSpeaker(recordingId, speakerName!),
    enabled: open && Boolean(speakerName),
    staleTime: 0,
  });

  const { data: voices = [] } = useQuery({
    queryKey: ["voices"],
    queryFn: api.listVoices,
    enabled: open,
  });

  useEffect(() => {
    if (!previewQ.data) return;
    const init: Record<string, string> = {};
    for (const g of previewQ.data.groups) {
      init[g.key] = g.default_name;
    }
    setNames(init);
    setErr(null);
  }, [previewQ.data]);

  const applyMut = useMutation({
    mutationFn: () => {
      const data = previewQ.data;
      if (!data) return Promise.resolve(0);
      const assignments: { index: number; speaker: string }[] = [];
      for (const g of data.groups) {
        const chosen = (names[g.key] ?? g.default_name).trim() || g.default_name;
        for (const idx of g.segment_indices) {
          assignments.push({ index: idx, speaker: chosen });
        }
      }
      return api.applySplitSpeaker(recordingId, assignments);
    },
    onSuccess: () => {
      const data = previewQ.data;
      const a = data?.groups[0]
        ? (names[data.groups[0].key] ?? data.groups[0].default_name).trim()
        : "";
      const b = data?.groups[1]
        ? (names[data.groups[1].key] ?? data.groups[1].default_name).trim()
        : "";
      const msg =
        a && b ? `Разделено на «${a}» и «${b}»` : "Спикер разделён";
      showToast(msg, "success");
      onApplied(msg);
      onOpenChange(false);
    },
    onError: (e) => setErr(String(e)),
  });

  const groups = previewQ.data?.groups ?? [];
  const allNamesValid =
    groups.length >= 2 &&
    groups.every((g) => Boolean((names[g.key] ?? "").trim()));

  return (
    <DialogPrimitive.Root
      open={open}
      onOpenChange={(next) => {
        if (!applyMut.isPending) onOpenChange(next);
      }}
    >
      <DialogPrimitive.Portal>
        <DialogPrimitive.Overlay className="meet-fade-in fixed inset-0 z-50 bg-black/45 backdrop-blur-[2px]" />
        <DialogPrimitive.Content className="meet-popover fixed left-1/2 top-1/2 z-50 flex max-h-[85vh] w-full max-w-xl -translate-x-1/2 -translate-y-1/2 flex-col overflow-hidden rounded-2xl border border-border/80 bg-surface shadow-2xl outline-none">
          <div className="flex items-start justify-between gap-3 border-b border-separator/70 px-5 py-4">
            <div className="flex items-center gap-2.5">
              <div className="flex h-8 w-8 shrink-0 items-center justify-center rounded-xl bg-accent/15 text-accent">
                <Scissors className="h-4 w-4" />
              </div>
              <div>
                <DialogPrimitive.Title className="text-[15px] font-semibold tracking-tight text-foreground">
                  Разделить спикера «{speakerName ?? ""}»
                </DialogPrimitive.Title>
                <DialogPrimitive.Description className="mt-0.5 text-xs text-muted">
                  Прослушайте примеры фраз и задайте имена для каждой группы голосов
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

          <div className="flex-1 space-y-3.5 overflow-y-auto px-5 py-4">
            {previewQ.isLoading ? (
              <div className="flex flex-col items-center justify-center gap-2.5 py-14 text-center">
                <Spinner size="md" />
                <p className="text-xs text-muted">
                  Кластеризую голоса реплик «{speakerName}»…
                </p>
              </div>
            ) : previewQ.error ? (
              <div className="rounded-xl border border-danger/35 bg-danger/10 px-3.5 py-3 text-xs text-danger">
                {String(previewQ.error)}
              </div>
            ) : (
              <>
                {groups.map((g, gi) => {
                  const val = names[g.key] ?? g.default_name;
                  return (
                    <div
                      key={g.key}
                      className="space-y-2.5 rounded-xl border border-border/70 bg-surface-secondary/35 p-3.5"
                    >
                      <div className="flex flex-wrap items-center justify-between gap-2">
                        <span
                          className={`rounded-md px-2 py-0.5 text-xs font-medium ${speakerBadgeClass(
                            val || g.default_name,
                          )}`}
                        >
                          Голос {gi + 1}
                        </span>
                        <span className="font-mono text-[11px] tabular-nums text-muted">
                          {g.share_pct}% ({formatShortDuration(g.duration_s)}, реплик: {g.segment_count})
                        </span>
                      </div>

                      <div className="space-y-1.5">
                        <input
                          value={val}
                          onChange={(e) =>
                            setNames((prev) => ({
                              ...prev,
                              [g.key]: e.target.value,
                            }))
                          }
                          placeholder="Имя спикера…"
                          aria-label={`Имя для группы ${gi + 1}`}
                          className="h-8.5 w-full rounded-xl border border-border/75 bg-surface px-3 text-xs text-foreground outline-none focus:border-accent/65 focus:ring-2 focus:ring-accent/25"
                        />
                        {voices.length > 0 && (
                          <div className="flex flex-wrap gap-1">
                            {voices.slice(0, 6).map((v) => (
                              <button
                                key={v.name}
                                type="button"
                                onClick={() =>
                                  setNames((prev) => ({ ...prev, [g.key]: v.name }))
                                }
                                className={`rounded-md px-2 py-0.5 text-[10.5px] transition-colors ${
                                  val.trim() === v.name
                                    ? "bg-accent text-accent-foreground"
                                    : "bg-surface text-muted ring-1 ring-border/50 hover:text-foreground"
                                }`}
                              >
                                {v.name}
                              </button>
                            ))}
                          </div>
                        )}
                      </div>

                      {g.samples.length > 0 && (
                        <div className="space-y-1.5 pt-0.5">
                          {g.samples.map((smp) => (
                            <div
                              key={smp.index}
                              className="flex items-start gap-2 rounded-lg bg-surface px-2.5 py-1.5 text-[11.5px]"
                            >
                              {hasAudio ? (
                                <button
                                  type="button"
                                  onClick={() => playClock.seek(smp.start)}
                                  aria-label={`Прослушать фрагмент ${formatDuration(smp.start)}`}
                                  className="mt-0.5 flex h-5 w-5 shrink-0 items-center justify-center rounded-full bg-accent/15 text-accent hover:bg-accent hover:text-accent-foreground"
                                >
                                  <Play className="h-2.5 w-2.5 translate-x-[0.5px] fill-current" />
                                </button>
                              ) : null}
                              <span className="mt-0.5 shrink-0 font-mono text-[10.5px] tabular-nums text-muted">
                                {formatDuration(smp.start)}
                              </span>
                              <p className="line-clamp-2 flex-1 leading-relaxed text-foreground/90">
                                «{smp.text}»
                              </p>
                            </div>
                          ))}
                        </div>
                      )}
                    </div>
                  );
                })}

                <p className="text-[11px] text-muted">
                  Изменение сохраняется одним шагом — при необходимости его можно отменить кнопкой «Отменить» в панели «Спикеры».
                </p>

                {err && (
                  <div className="rounded-xl border border-danger/35 bg-danger/10 px-3 py-2 text-xs text-danger">
                    {err}
                  </div>
                )}
              </>
            )}
          </div>

          <div className="flex items-center justify-end gap-2 border-t border-separator/70 bg-surface-secondary/30 px-5 py-3.5">
            <Button
              size="sm"
              variant="secondary"
              disabled={applyMut.isPending}
              onClick={() => onOpenChange(false)}
              className="h-8 rounded-xl px-3.5 text-xs"
            >
              Отмена
            </Button>
            <Button
              size="sm"
              variant="default"
              disabled={previewQ.isLoading || !allNamesValid || applyMut.isPending}
              onClick={() => applyMut.mutate()}
              className="h-8 gap-1.5 rounded-xl px-4 text-xs"
            >
              <Check className="h-3.5 w-3.5" />
              {applyMut.isPending ? "Применяю…" : "Применить разделение"}
            </Button>
          </div>
        </DialogPrimitive.Content>
      </DialogPrimitive.Portal>
    </DialogPrimitive.Root>
  );
}
