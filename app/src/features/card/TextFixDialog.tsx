import { useEffect, useMemo, useRef, useState } from "react";
import * as DialogPrimitive from "@radix-ui/react-dialog";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { ArrowRight, Play, Replace, X } from "lucide-react";
import { Button } from "../../components/ui/button";
import { Checkbox } from "../../components/ui/checkbox";
import { formatDuration } from "../../lib/format";
import { api } from "../../lib/ipc";
import { playClock, useUiStore } from "../../lib/store";
import type { Segment } from "../../lib/types";

interface Props {
  open: boolean;
  recordingId: string;
  segments: Segment[];
  hasAudio: boolean;
  initialFind?: string;
  targetSegIdx?: number | null;
  onOpenChange: (open: boolean) => void;
  onApplied: () => void;
}

function escapeRegExp(s: string): string {
  return s.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

function replaceFirstWordOrExact(text: string, find: string, replace: string): string {
  const idx = text.toLowerCase().indexOf(find.toLowerCase());
  if (idx === -1) return text;
  return text.slice(0, idx) + replace + text.slice(idx + find.length);
}

export function TextFixDialog({
  open,
  recordingId,
  segments,
  hasAudio,
  initialFind = "",
  targetSegIdx = null,
  onOpenChange,
  onApplied,
}: Props) {
  const qc = useQueryClient();
  const showToast = useUiStore((s) => s.showToast);

  const [find, setFind] = useState("");
  const [replace, setReplace] = useState("");
  const [scope, setScope] = useState<"one" | "all">(
    targetSegIdx !== null ? "one" : "all",
  );
  const [saveRule, setSaveRule] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const findRef = useRef<HTMLInputElement>(null);
  const replaceRef = useRef<HTMLInputElement>(null);

  const targetSeg =
    targetSegIdx !== null && targetSegIdx >= 0 && targetSegIdx < segments.length
      ? segments[targetSegIdx]
      : null;

  useEffect(() => {
    if (!open) return;
    setFind(initialFind);
    setReplace("");
    setScope(targetSegIdx !== null ? "one" : "all");
    setSaveRule(false);
    setErr(null);
    const raf = requestAnimationFrame(() => {
      if (initialFind.trim()) {
        replaceRef.current?.focus();
      } else {
        findRef.current?.focus();
      }
    });
    return () => cancelAnimationFrame(raf);
  }, [initialFind, open, targetSegIdx]);

  const matches = useMemo(() => {
    const q = find.trim();
    if (!q) return [];
    const wordRe = /[\p{L}\p{N}_]/u;
    const checkLeft = wordRe.test(q[0] ?? "");
    const checkRight = wordRe.test(q[q.length - 1] ?? "");
    const lower = q.toLowerCase();
    const out: { idx: number; seg: Segment; count: number }[] = [];
    for (let i = 0; i < segments.length; i++) {
      const seg = segments[i];
      const textLow = seg.text.toLowerCase();
      let pos = 0;
      let count = 0;
      while (pos <= textLow.length - lower.length) {
        const hit = textLow.indexOf(lower, pos);
        if (hit === -1) break;
        const leftOk = !checkLeft || hit === 0 || !wordRe.test(textLow[hit - 1] ?? "");
        const endPos = hit + lower.length;
        const rightOk =
          !checkRight || endPos >= textLow.length || !wordRe.test(textLow[endPos] ?? "");
        if (leftOk && rightOk) {
          count++;
          pos = endPos;
        } else {
          pos = hit + 1;
        }
      }
      if (count > 0) out.push({ idx: i, seg, count });
    }
    return out;
  }, [find, segments]);

  const totalOccurrences = useMemo(
    () => matches.reduce((acc, m) => acc + m.count, 0),
    [matches],
  );

  const effectiveScope: "one" | "all" =
    scope === "one" && targetSeg && targetSegIdx !== null ? "one" : "all";

  const canApplyOne =
    Boolean(targetSeg) &&
    Boolean(find.trim()) &&
    targetSeg!.text.toLowerCase().includes(find.trim().toLowerCase());

  const applyMut = useMutation({
    mutationFn: async () => {
      const q = find.trim();
      if (effectiveScope === "one" && targetSeg && targetSegIdx !== null) {
        const updated = replaceFirstWordOrExact(targetSeg.text, q, replace);
        if (updated === targetSeg.text) return 0;
        const ok = await api.editSegmentText(recordingId, targetSegIdx, updated);
        if (ok && saveRule && q) {
          const rules = await api.getReplacements().catch(() => []);
          const key = q.toLowerCase().replace(/ё/g, "е");
          if (!rules.some((r) => r.find.trim().toLowerCase().replace(/ё/g, "е") === key)) {
            await api.saveReplacements([
              ...rules,
              { find: q, replace, case_sensitive: false },
            ]);
          }
        }
        return ok ? 1 : 0;
      }
      return api.applyTextFix(recordingId, q, replace, saveRule);
    },
    onSuccess: (count) => {
      if (saveRule) {
        qc.invalidateQueries({ queryKey: ["replacements"] });
      }
      if (count > 0) {
        onApplied();
        showToast(
          effectiveScope === "one"
            ? "Фрагмент исправлен в этой реплике"
            : `Заменено в репликах: ${count}`,
          "success",
        );
        onOpenChange(false);
      } else {
        setErr("Совпадений в этой расшифровке не найдено");
      }
    },
    onError: (e) => setErr(String(e)),
  });

  const renderPreviewLine = (text: string) => {
    const q = find.trim();
    if (!q) return text;
    const re = new RegExp(`(${escapeRegExp(q)})`, "gi");
    const parts = text.split(re);
    return parts.map((p, i) => {
      if (p.toLowerCase() === q.toLowerCase()) {
        return (
          <span key={i} className="inline-flex items-baseline gap-1">
            <span className="rounded bg-danger/15 px-1 text-danger line-through">
              {p}
            </span>
            {replace && (
              <span className="rounded bg-emerald-500/15 px-1 font-medium text-emerald-700 dark:text-emerald-400">
                {replace}
              </span>
            )}
          </span>
        );
      }
      return <span key={i}>{p}</span>;
    });
  };

  return (
    <DialogPrimitive.Root open={open} onOpenChange={onOpenChange}>
      <DialogPrimitive.Portal>
        <DialogPrimitive.Overlay className="meet-fade-in fixed inset-0 z-50 bg-black/45 backdrop-blur-[2px]" />
        <DialogPrimitive.Content className="meet-popover fixed left-1/2 top-1/2 z-50 flex max-h-[82vh] w-full max-w-xl -translate-x-1/2 -translate-y-1/2 flex-col overflow-hidden rounded-2xl border border-border/80 bg-surface shadow-2xl outline-none">
          <div className="flex items-start justify-between gap-3 border-b border-separator/70 px-5 py-4">
            <div className="flex items-center gap-2.5">
              <div className="flex h-8 w-8 shrink-0 items-center justify-center rounded-xl bg-accent/15 text-accent">
                <Replace className="h-4 w-4" />
              </div>
              <div>
                <DialogPrimitive.Title className="text-[15px] font-semibold tracking-tight text-foreground">
                  {targetSeg ? "Исправить фрагмент" : "Заменить слово в расшифровке"}
                </DialogPrimitive.Title>
                <DialogPrimitive.Description className="mt-0.5 text-xs text-muted">
                  {targetSeg
                    ? "Исправьте только в этой реплике или замените сразу во всей встрече"
                    : "Найдёт все вхождения во встрече и покажет превью перед заменой"}
                </DialogPrimitive.Description>
              </div>
            </div>
            <div className="flex items-center gap-1">
              {targetSeg && hasAudio && (
                <button
                  type="button"
                  onClick={() => playClock.seek(targetSeg.start)}
                  className="inline-flex items-center gap-1 rounded-lg bg-accent/12 px-2 py-1 font-mono text-[11px] tabular-nums text-accent hover:bg-accent/22"
                >
                  <Play className="h-3 w-3 fill-current" />
                  {formatDuration(targetSeg.start)}
                </button>
              )}
              <button
                type="button"
                onClick={() => onOpenChange(false)}
                aria-label="Закрыть окно"
                className="rounded-lg p-1 text-muted hover:bg-surface-secondary hover:text-foreground"
              >
                <X className="h-4 w-4" />
              </button>
            </div>
          </div>

          <form
            className="flex min-h-0 flex-1 flex-col"
            onSubmit={(e) => {
              e.preventDefault();
              const canSubmit =
                effectiveScope === "one" ? canApplyOne : matches.length > 0;
              if (find.trim() && canSubmit && !applyMut.isPending) {
                applyMut.mutate();
              }
            }}
          >
            <div className="space-y-3 border-b border-separator/60 px-5 py-4">
              <div className="grid grid-cols-1 items-center gap-2 sm:grid-cols-[1fr_auto_1fr]">
                <input
                  ref={findRef}
                  value={find}
                  onChange={(e) => {
                    setFind(e.target.value);
                    setErr(null);
                  }}
                  placeholder="Найти слово или фразу…"
                  aria-label="Найти слово или фразу"
                  className="h-9 rounded-xl border border-border/75 bg-surface-secondary/50 px-3 text-xs text-foreground outline-none placeholder:text-muted focus:border-accent/65 focus:ring-2 focus:ring-accent/25"
                />
                <ArrowRight className="hidden h-4 w-4 text-muted sm:block" />
                <input
                  ref={replaceRef}
                  value={replace}
                  onChange={(e) => {
                    setReplace(e.target.value);
                    setErr(null);
                  }}
                  placeholder="Заменить на…"
                  aria-label="Заменить на"
                  className="h-9 rounded-xl border border-border/75 bg-surface-secondary/50 px-3 text-xs text-foreground outline-none placeholder:text-muted focus:border-accent/65 focus:ring-2 focus:ring-accent/25"
                />
              </div>

              {targetSeg && (
                <div className="inline-flex w-full rounded-xl bg-surface-secondary/70 p-0.5 text-xs sm:w-auto">
                  <button
                    type="button"
                    onClick={() => setScope("one")}
                    className={`flex-1 rounded-lg px-3 py-1 font-medium transition-colors sm:flex-none ${
                      effectiveScope === "one"
                        ? "bg-surface text-foreground shadow-2xs"
                        : "text-muted hover:text-foreground"
                    }`}
                  >
                    Только в этой реплике
                  </button>
                  <button
                    type="button"
                    onClick={() => setScope("all")}
                    className={`flex-1 rounded-lg px-3 py-1 font-medium transition-colors sm:flex-none ${
                      effectiveScope === "all"
                        ? "bg-surface text-foreground shadow-2xs"
                        : "text-muted hover:text-foreground"
                    }`}
                  >
                    Во всей встрече{totalOccurrences > 0 ? ` (${totalOccurrences})` : ""}
                  </button>
                </div>
              )}

              <div className="flex flex-wrap items-center justify-between gap-2">
                <label className="flex cursor-pointer items-center gap-2 text-xs text-muted hover:text-foreground">
                  <Checkbox
                    checked={saveRule}
                    onCheckedChange={(v) => setSaveRule(Boolean(v))}
                  />
                  Запомнить в автозаменах для будущих встреч
                </label>
                {find.trim() && (
                  <span className="font-mono text-[11px] tabular-nums text-muted">
                    Совпадений: {totalOccurrences} (реплик: {matches.length})
                  </span>
                )}
              </div>

              {err && (
                <div className="rounded-xl border border-danger/35 bg-danger/10 px-3 py-2 text-xs text-danger">
                  {err}
                </div>
              )}
            </div>

            <div className="min-h-[140px] flex-1 overflow-y-auto px-5 py-3">
              {!find.trim() ? (
                <p className="py-10 text-center text-xs text-muted">
                  Введите слово или выделите его в расшифровке, чтобы увидеть все совпадения
                </p>
              ) : effectiveScope === "one" && targetSeg && targetSegIdx !== null ? (
                <div className="rounded-xl border border-accent/40 bg-surface-secondary/35 px-3 py-2.5 text-xs">
                  <div className="mb-1 flex items-center justify-between gap-2">
                    <span className="font-medium text-foreground">
                      {targetSeg.speaker || "Собеседник"}
                    </span>
                    <span className="font-mono text-[10.5px] tabular-nums text-muted">
                      {formatDuration(targetSeg.start)}
                    </span>
                  </div>
                  <p className="leading-relaxed text-foreground/90">
                    {renderPreviewLine(targetSeg.text)}
                  </p>
                </div>
              ) : matches.length === 0 ? (
                <p className="py-10 text-center text-xs text-muted">
                  По запросу «{find.trim()}» в этой расшифровке ничего не найдено
                </p>
              ) : (
                <ul className="space-y-2">
                  {matches.slice(0, 40).map(({ idx, seg }) => (
                    <li
                      key={idx}
                      className="rounded-xl border border-border/60 bg-surface-secondary/35 px-3 py-2 text-xs"
                    >
                      <div className="mb-1 flex items-center justify-between gap-2">
                        <span className="font-medium text-foreground">
                          {seg.speaker || "Собеседник"}
                        </span>
                        {hasAudio ? (
                          <button
                            type="button"
                            onClick={() => playClock.seek(seg.start)}
                            className="inline-flex items-center gap-1 rounded-md bg-accent/12 px-1.5 py-0.5 font-mono text-[10.5px] tabular-nums text-accent hover:bg-accent/22"
                          >
                            <Play className="h-2.5 w-2.5 fill-current" />
                            {formatDuration(seg.start)}
                          </button>
                        ) : (
                          <span className="font-mono text-[10.5px] tabular-nums text-muted">
                            {formatDuration(seg.start)}
                          </span>
                        )}
                      </div>
                      <p className="leading-relaxed text-foreground/90">
                        {renderPreviewLine(seg.text)}
                      </p>
                    </li>
                  ))}
                  {matches.length > 40 && (
                    <li className="py-1 text-center text-[11px] text-muted">
                      Показаны первые 40 из {matches.length} реплик
                    </li>
                  )}
                </ul>
              )}
            </div>

            <div className="flex items-center justify-end gap-2 border-t border-separator/70 bg-surface-secondary/30 px-5 py-3.5">
              <Button
                type="button"
                size="sm"
                variant="secondary"
                onClick={() => onOpenChange(false)}
                className="h-8 rounded-xl px-3.5 text-xs"
              >
                Отмена
              </Button>
              <Button
                type="submit"
                size="sm"
                variant="default"
                disabled={
                  !find.trim() ||
                  (effectiveScope === "one" ? !canApplyOne : matches.length === 0) ||
                  applyMut.isPending
                }
                className="h-8 rounded-xl px-4 text-xs"
              >
                {applyMut.isPending
                  ? "Заменяю…"
                  : effectiveScope === "one"
                    ? "Исправить здесь"
                    : matches.length > 0
                      ? `Заменить (${totalOccurrences})`
                      : "Заменить"}
              </Button>
            </div>
          </form>
        </DialogPrimitive.Content>
      </DialogPrimitive.Portal>
    </DialogPrimitive.Root>
  );
}
