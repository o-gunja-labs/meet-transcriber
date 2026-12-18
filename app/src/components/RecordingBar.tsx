import { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { Button } from "./ui/button";
import { MeetRingMark } from "./MeetRingMark";
import { ConfirmDialog } from "./ui/confirm-dialog";
import { Tooltip, TooltipContent, TooltipTrigger } from "./ui/tooltip";
import { AlertTriangle, BellOff, BookmarkCheck, Mic, Sparkles, Square, Trash2, Volume2 } from "lucide-react";
import { api } from "../lib/ipc";
import { useRecordingStore } from "../lib/recordingStore";
import { LiveTrackMeter, RecordingElapsed } from "./RecordingLiveTelemetry";

interface Props {
  onStopped: (recordingId: string | null) => void;
  onOpenActiveView?: () => void;
}

export function RecordingBar({ onStopped, onOpenActiveView }: Props) {
  const rec = useRecordingStore((s) => s.recording);
  const [title, setTitle] = useState(rec.title ?? "");
  const [busy, setBusy] = useState(false);
  const [discardOpen, setDiscardOpen] = useState(false);
  const [dnd, setDnd] = useState(false);

  useEffect(() => {
    setTitle(rec.title ?? "");
  }, [rec.id, rec.title]);

  useEffect(() => {
    if (!rec.active) {
      setDnd(false);
      return;
    }
    let cancelled = false;
    api
      .getLiveDnd()
      .then((v) => {
        if (!cancelled) setDnd(v);
      })
      .catch(() => {});
    let unlisten: (() => void) | null = null;
    listen<boolean>("live:dnd_updated", (e) => {
      if (!cancelled) setDnd(Boolean(e.payload));
    })
      .then((fn) => {
        if (cancelled) fn();
        else unlisten = fn;
      })
      .catch(() => {});
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, [rec.active, rec.id]);

  if (!rec.active) return null;

  const handleStop = async (discard: boolean) => {
    if (busy) return;
    setBusy(true);
    try {
      if (!discard) {
        const trimmed = title.trim() || null;
        if (trimmed !== (rec.title ?? null)) {
          await api.setRecordingTitle(trimmed).catch(() => {});
        }
      }
      const finished = await api.stopRecording(discard);
      const snap = await api.getRecordingStatus().catch(() => null);
      if (snap) useRecordingStore.getState().setRecording(snap);
      onStopped(finished.discarded ? null : finished.id);
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="flex shrink-0 flex-wrap items-center justify-between gap-3 border-b border-rose-500/25 bg-rose-500/[0.07] px-4 py-2">
      <div className="flex min-w-0 flex-1 items-center gap-2.5">
        <MeetRingMark variant="ring" size={20} recording alt="Идёт запись" />

        <RecordingElapsed className="shrink-0 font-mono text-xs font-semibold tabular-nums text-rose-600 dark:text-rose-400" />

        <input
          value={title}
          onChange={(e) => setTitle(e.target.value)}
          onBlur={() => api.setRecordingTitle(title.trim() || null)}
          onKeyDown={(e) => {
            if (e.key === "Enter") {
              (e.currentTarget as HTMLInputElement).blur();
            }
          }}
          placeholder={
            rec.call_app ? `Звонок (${rec.call_app})` : "Название встречи…"
          }
          className="min-w-[140px] max-w-xs flex-1 rounded-lg bg-surface/80 px-2.5 py-1 text-xs text-foreground outline-none ring-1 ring-border/40 focus:ring-2 focus:ring-accent/50"
        />

        {rec.temporary && (
          <div className="flex shrink-0 items-center gap-1.5">
            <span className="rounded-full bg-amber-500/15 px-2 py-0.5 text-[11px] font-medium text-amber-700 dark:text-amber-300">
              Временная
            </span>
            <Tooltip>
              <TooltipTrigger asChild>
                <Button
                  size="sm"
                  variant="secondary"
                  disabled={busy}
                  onClick={async () => {
                    const snap = await api.keepTemporaryRecording().catch(() => null);
                    if (snap) useRecordingStore.getState().setRecording(snap);
                  }}
                  className="h-6 gap-1 rounded-lg px-2 text-[11px]"
                >
                  <BookmarkCheck className="h-3 w-3 text-emerald-500" />
                  Сохранить
                </Button>
              </TooltipTrigger>
              <TooltipContent side="bottom">
                Перевести в обычную запись, чтобы она осталась в библиотеке после остановки
              </TooltipContent>
            </Tooltip>
          </div>
        )}

        {dnd && (
          <span className="inline-flex shrink-0 items-center gap-1 rounded-full bg-surface px-2 py-0.5 text-[11px] font-medium text-muted ring-1 ring-border/60">
            <BellOff className="h-3 w-3" />
            Без ассистента
          </span>
        )}

        {rec.auto_started && rec.call_app && (
          <span className="hidden rounded-full bg-surface px-2 py-0.5 text-[11px] text-muted sm:inline-block">
            Автозапись: {rec.call_app}
          </span>
        )}
      </div>

      {/* Индикаторы уровня дорожек */}
      <div className="flex items-center gap-4">
        <div className="hidden md:flex">
          <LiveTrackMeter
            kind="mic"
            icon={<Mic className="h-3.5 w-3.5" />}
            label="Вы"
            ok={rec.mic_ok}
            barWidthClass="w-14"
          />
        </div>
        <div className="hidden md:flex">
          <LiveTrackMeter
            kind="sys"
            icon={<Volume2 className="h-3.5 w-3.5" />}
            label="Собеседники"
            ok={rec.sys_ok}
            barWidthClass="w-14"
          />
        </div>

        {rec.warnings.length > 0 && (
          <Tooltip>
            <TooltipTrigger asChild>
              <span className="flex cursor-default items-center gap-1 rounded-lg bg-amber-500/15 px-2 py-1 text-[11px] text-amber-700 dark:text-amber-300">
                <AlertTriangle className="h-3.5 w-3.5 shrink-0" />
                <span className="max-w-[180px] truncate">{rec.warnings[0]}</span>
              </span>
            </TooltipTrigger>
            <TooltipContent side="bottom" className="max-w-xs space-y-1">
              {rec.warnings.map((w, i) => (
                <div key={i}>{w}</div>
              ))}
            </TooltipContent>
          </Tooltip>
        )}

        <div className="flex items-center gap-1.5">
          {onOpenActiveView && (
            <Button
              size="sm"
              variant="secondary"
              onClick={onOpenActiveView}
              className="h-7 rounded-lg px-2.5 text-xs"
            >
              Экран записи
            </Button>
          )}
          <Button
            size="sm"
            variant="secondary"
            onClick={() => api.openLiveHud().catch(() => {})}
            className="h-7 rounded-lg px-2.5 text-xs"
          >
            <Sparkles className="h-3 w-3 text-accent" />
            HUD
          </Button>
          <Button
            size="sm"
            variant="destructive"
            disabled={busy}
            onClick={() => handleStop(false)}
            className="h-7 rounded-lg px-3 text-xs font-medium"
          >
            <Square className="h-3 w-3 fill-current" />
            Остановить
          </Button>
          <Tooltip>
            <TooltipTrigger asChild>
              <Button
                size="icon-sm"
                variant="ghost"
                disabled={busy}
                aria-label="Удалить без сохранения"
                onClick={() => setDiscardOpen(true)}
                className="h-7 w-7 rounded-lg text-muted hover:text-rose-500"
              >
                <Trash2 className="h-3.5 w-3.5" />
              </Button>
            </TooltipTrigger>
            <TooltipContent side="bottom">
              Остановить и удалить запись без сохранения
            </TooltipContent>
          </Tooltip>
        </div>
      </div>

      <ConfirmDialog
        open={discardOpen}
        onOpenChange={setDiscardOpen}
        title="Остановить запись без сохранения?"
        description="Текущая запись остановится и удалится без сохранения."
        confirmLabel="Удалить запись"
        destructive
        pending={busy}
        onConfirm={() => handleStop(true)}
      />
    </div>
  );
}
