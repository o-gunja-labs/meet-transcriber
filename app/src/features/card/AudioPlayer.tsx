import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Button } from "../../components/ui/button";
import {
  Pause,
  Play,
  RotateCcw,
  RotateCw,
  Sparkles,
  Volume2,
  VolumeX,
} from "lucide-react";
import { formatDuration } from "../../lib/format";
import { audioUrl } from "../../lib/ipc";
import { playClock, usePlayTime, useUiStore, type TrackMode } from "../../lib/store";
import type { Analysis, AvailableTracks, Segment } from "../../lib/types";

interface Props {
  recordingId: string;
  durationFallback: number;
  tracks: AvailableTracks;
  mediaPort: number;
  mediaToken: string;
  analysis: Analysis | null;
  segments: Segment[];
}

const SPEEDS = [0.75, 1, 1.25, 1.5, 2];

export function AudioPlayer({
  recordingId,
  durationFallback,
  tracks,
  mediaPort,
  mediaToken,
  analysis,
  segments,
}: Props) {
  const trackMode = useUiStore((s) => s.trackMode);
  const setTrackMode = useUiStore((s) => s.setTrackMode);
  const onlyImportant = useUiStore((s) => s.onlyImportant);
  const setOnlyImportant = useUiStore((s) => s.setOnlyImportant);

  const audioRef = useRef<HTMLAudioElement>(null);
  const barRef = useRef<HTMLDivElement>(null);
  const pendingRestoreRef = useRef<{ time: number; resume: boolean } | null>(null);
  const currentTime = usePlayTime();
  const [playing, setPlaying] = useState(false);
  const [muted, setMuted] = useState(false);
  const [duration, setDuration] = useState(durationFallback);
  const [speedIdx, setSpeedIdx] = useState(1); // 1x
  const [scrubbing, setScrubbing] = useState(false);
  const [hoverInfo, setHoverInfo] = useState<{ pct: number; time: number } | null>(null);

  const src = useMemo(
    () => audioUrl(mediaPort, mediaToken, recordingId, trackMode),
    [mediaPort, mediaToken, recordingId, trackMode],
  );

  useEffect(() => {
    setDuration(durationFallback);
    setPlaying(false);
    pendingRestoreRef.current = null;
    playClock.reset();
  }, [recordingId, durationFallback]);

  useEffect(() => {
    return playClock.onSeek((sec) => {
      const el = audioRef.current;
      if (!el) return;
      el.currentTime = Math.max(0, sec);
      playClock.setTime(el.currentTime);
      if (el.paused) {
        el.play().catch(() => {});
      }
    });
  }, []);

  const seekFromClientX = useCallback(
    (clientX: number) => {
      const bar = barRef.current;
      if (!bar || duration <= 0) return;
      const rect = bar.getBoundingClientRect();
      const ratio = Math.max(0, Math.min(1, (clientX - rect.left) / rect.width));
      const target = ratio * duration;
      if (audioRef.current) audioRef.current.currentTime = target;
      playClock.setTime(target);
      setHoverInfo({ pct: ratio * 100, time: target });
    },
    [duration],
  );

  // Плавное перетаскивание ползунка мышью (drag scrubbing)
  useEffect(() => {
    if (!scrubbing) return;
    const onMove = (e: MouseEvent) => seekFromClientX(e.clientX);
    const onUp = () => setScrubbing(false);
    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", onUp);
    return () => {
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", onUp);
    };
  }, [scrubbing, seekFromClientX]);

  // Важные интервалы для подсветки на полосе и пропуска неважного (importance >= 0.65)
  const importantIntervals = useMemo(() => {
    if (!analysis || segments.length === 0) return [];
    const list: { start: number; end: number }[] = [];
    for (const [idxStr, score] of Object.entries(analysis.importance)) {
      if (score < 0.65) continue;
      const seg = segments[Number(idxStr)];
      if (!seg) continue;
      list.push({ start: seg.start, end: seg.end });
    }
    list.sort((a, b) => a.start - b.start);
    return list;
  }, [analysis, segments]);

  const importantRanges = useMemo(() => {
    if (duration <= 0) return [];
    return importantIntervals.map((iv) => ({
      leftPct: Math.max(0, Math.min(100, (iv.start / duration) * 100)),
      widthPct: Math.max(0.4, ((iv.end - iv.start) / duration) * 100),
    }));
  }, [duration, importantIntervals]);

  // Границы глав на полосе плеера
  const chapterMarkers = useMemo(() => {
    if (!analysis || segments.length === 0 || duration <= 0) return [];
    return analysis.chapters
      .map((ch) => {
        const seg = segments[ch.start_i];
        if (!seg) return null;
        return {
          title: ch.short || ch.title,
          fullTitle: ch.title,
          pct: Math.max(0, Math.min(100, (seg.start / duration) * 100)),
          start: seg.start,
        };
      })
      .filter(
        (x): x is { title: string; fullTitle: string; pct: number; start: number } =>
          x !== null,
      );
  }, [analysis, duration, segments]);

  const activeChapter = useMemo(() => {
    let current: (typeof chapterMarkers)[number] | null = null;
    for (const ch of chapterMarkers) {
      if (ch.start <= currentTime + 0.5) {
        current = ch;
      } else {
        break;
      }
    }
    return current;
  }, [chapterMarkers, currentTime]);

  const togglePlay = useCallback(() => {
    const el = audioRef.current;
    if (!el) return;
    if (el.paused) {
      el.play().catch(() => {});
    } else {
      el.pause();
    }
  }, []);

  const skip = useCallback(
    (delta: number) => {
      const el = audioRef.current;
      if (!el) return;
      el.currentTime = Math.max(0, Math.min(duration || 0, el.currentTime + delta));
      playClock.setTime(el.currentTime);
    },
    [duration],
  );

  const toggleMute = useCallback(() => {
    const el = audioRef.current;
    if (!el) return;
    el.muted = !el.muted;
    setMuted(el.muted);
  }, []);

  // Горячие клавиши плеера (Space, ←/→, M, 0..9)
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      const target = e.target as HTMLElement | null;
      if (
        target &&
        (target.tagName === "INPUT" ||
          target.tagName === "TEXTAREA" ||
          target.tagName === "SELECT" ||
          target.getAttribute("role") === "combobox" ||
          target.isContentEditable)
      ) {
        return;
      }
      if (e.metaKey || e.ctrlKey || e.altKey) return;

      if (e.code === "Space") {
        e.preventDefault();
        togglePlay();
      } else if (e.key === "ArrowLeft") {
        e.preventDefault();
        skip(-5);
      } else if (e.key === "ArrowRight") {
        e.preventDefault();
        skip(5);
      } else if (e.code === "KeyM") {
        e.preventDefault();
        toggleMute();
      } else if (e.key >= "0" && e.key <= "9" && duration > 0) {
        const el = audioRef.current;
        if (!el) return;
        const pct = Number(e.key) / 10;
        el.currentTime = pct * duration;
        playClock.setTime(el.currentTime);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [duration, skip, toggleMute, togglePlay]);

  const cycleSpeed = () => {
    const next = (speedIdx + 1) % SPEEDS.length;
    setSpeedIdx(next);
    if (audioRef.current) {
      audioRef.current.playbackRate = SPEEDS[next];
    }
  };

  const handleTrackSwitch = (mode: TrackMode) => {
    if (mode === trackMode) return;
    const el = audioRef.current;
    if (el) {
      pendingRestoreRef.current = {
        time: el.currentTime,
        resume: !el.paused,
      };
    }
    setTrackMode(mode);
  };

  const progressPct = duration > 0 ? Math.min(100, (currentTime / duration) * 100) : 0;

  const trackButtons: { id: TrackMode; label: string; available: boolean }[] = [
    { id: "both", label: "Обе", available: tracks.playback || (tracks.sys && tracks.mic) },
    { id: "sys", label: "Собеседники", available: tracks.sys || tracks.source },
    { id: "mic", label: "Вы", available: tracks.mic },
  ];

  return (
    <div className="flex flex-col gap-2 rounded-2xl border border-border/60 bg-surface-secondary/50 px-3.5 py-2.5 shadow-2xs">
      <audio
        ref={audioRef}
        src={src}
        preload="metadata"
        onPlay={() => setPlaying(true)}
        onPause={() => setPlaying(false)}
        onEnded={() => setPlaying(false)}
        onLoadedMetadata={(e) => {
          const el = e.currentTarget;
          const d = el.duration;
          if (Number.isFinite(d) && d > 0) setDuration(d);
          el.playbackRate = SPEEDS[speedIdx];
          el.muted = muted;
          if (pendingRestoreRef.current) {
            const { time, resume } = pendingRestoreRef.current;
            pendingRestoreRef.current = null;
            el.currentTime = Math.min(time, Number.isFinite(d) ? d : time);
            if (resume) el.play().catch(() => {});
          }
        }}
        onTimeUpdate={(e) => {
          const el = e.currentTarget;
          const t = el.currentTime;
          if (onlyImportant && !el.paused && importantIntervals.length > 0) {
            const inside = importantIntervals.some(
              (iv) => t >= iv.start - 0.3 && t <= iv.end + 0.4,
            );
            if (!inside) {
              const next = importantIntervals.find((iv) => iv.start > t + 0.1);
              if (next) {
                el.currentTime = next.start;
                playClock.setTime(next.start);
                return;
              }
            }
          }
          playClock.setTime(t);
        }}
      />

      {/* Быстрые главы */}
      {chapterMarkers.length > 0 && (
        <div className="flex items-center gap-1 overflow-x-auto pb-0.5">
          {chapterMarkers.map((ch, i) => {
            const isCur = activeChapter?.start === ch.start;
            return (
              <button
                key={i}
                type="button"
                title={ch.fullTitle}
                onClick={() => playClock.seek(ch.start)}
                className={`shrink-0 rounded-lg px-2 py-0.5 text-[11px] transition-colors ${
                  isCur
                    ? "bg-accent/15 font-medium text-accent"
                    : "bg-surface/80 text-muted hover:bg-surface hover:text-foreground"
                }`}
              >
                {ch.title}
              </button>
            );
          })}
        </div>
      )}

      {/* Интерактивный таймлайн с ползунком и превью времени */}
      <div
        ref={barRef}
        role="slider"
        tabIndex={0}
        aria-label="Позиция воспроизведения"
        aria-valuemin={0}
        aria-valuemax={Math.round(duration)}
        aria-valuenow={Math.round(currentTime)}
        onMouseDown={(e) => {
          e.preventDefault();
          setScrubbing(true);
          seekFromClientX(e.clientX);
        }}
        onMouseMove={(e) => {
          if (!barRef.current || duration <= 0) return;
          const rect = barRef.current.getBoundingClientRect();
          const ratio = Math.max(0, Math.min(1, (e.clientX - rect.left) / rect.width));
          setHoverInfo({ pct: ratio * 100, time: ratio * duration });
        }}
        onMouseLeave={() => {
          if (!scrubbing) setHoverInfo(null);
        }}
        className="group relative flex h-5 cursor-pointer select-none items-center"
      >
        {hoverInfo && (
          <div
            style={{ left: `${Math.min(96, Math.max(4, hoverInfo.pct))}%` }}
            className="pointer-events-none absolute -top-6 -translate-x-1/2 rounded-md border border-border/70 bg-surface px-1.5 py-0.5 font-mono text-[10px] tabular-nums text-foreground shadow-sm"
          >
            {formatDuration(hoverInfo.time)}
          </div>
        )}

        <div className="relative h-1.5 w-full overflow-hidden rounded-full bg-surface-tertiary transition-all group-hover:h-2">
          {importantRanges.map((r, i) => (
            <div
              key={i}
              style={{ left: `${r.leftPct}%`, width: `${r.widthPct}%` }}
              className="absolute inset-y-0 bg-amber-400/75"
            />
          ))}
          <div
            style={{ width: `${progressPct}%` }}
            className="absolute inset-y-0 left-0 rounded-full bg-accent"
          />
          {chapterMarkers.map((m, i) => (
            <div
              key={i}
              title={m.fullTitle}
              style={{ left: `${m.pct}%` }}
              className="absolute inset-y-0 w-0.5 bg-background/85"
            />
          ))}
        </div>

        {/* Тактильный ползунок (thumb) */}
        <div
          style={{ left: `${progressPct}%` }}
          className={`pointer-events-none absolute top-1/2 h-3.5 w-3.5 -translate-x-1/2 -translate-y-1/2 rounded-full border-2 border-accent bg-surface shadow-sm transition-transform ${
            scrubbing
              ? "scale-115 opacity-100"
              : "scale-75 opacity-0 group-hover:scale-100 group-hover:opacity-100"
          }`}
        />
      </div>

      {/* Нижняя строка управления */}
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex items-center gap-1">
          <Button
            size="icon"
            variant="default"
            aria-label={playing ? "Пауза (Пробел)" : "Воспроизвести (Пробел)"}
            className="h-8 w-8 rounded-full shadow-xs"
            onClick={togglePlay}
          >
            {playing ? (
              <Pause className="h-3.5 w-3.5" />
            ) : (
              <Play className="h-3.5 w-3.5 translate-x-[1px]" />
            )}
          </Button>
          <Button
            size="icon-sm"
            variant="ghost"
            aria-label="Назад на 10 секунд"
            className="h-7 w-7 rounded-lg text-muted hover:text-foreground"
            onClick={() => skip(-10)}
          >
            <RotateCcw className="h-3.5 w-3.5" />
          </Button>
          <Button
            size="icon-sm"
            variant="ghost"
            aria-label="Вперёд на 10 секунд"
            className="h-7 w-7 rounded-lg text-muted hover:text-foreground"
            onClick={() => skip(10)}
          >
            <RotateCw className="h-3.5 w-3.5" />
          </Button>
          <Button
            size="icon-sm"
            variant="ghost"
            aria-label={muted ? "Включить звук (M)" : "Выключить звук (M)"}
            className="h-7 w-7 rounded-lg text-muted hover:text-foreground"
            onClick={toggleMute}
          >
            {muted ? (
              <VolumeX className="h-3.5 w-3.5 text-danger" />
            ) : (
              <Volume2 className="h-3.5 w-3.5" />
            )}
          </Button>
          <button
            type="button"
            onClick={cycleSpeed}
            title="Скорость воспроизведения"
            className="ml-1 rounded-lg border border-border/60 bg-surface px-2 py-0.5 text-[11px] font-medium tabular-nums text-foreground/85 transition-colors hover:bg-surface-tertiary"
          >
            {SPEEDS[speedIdx]}×
          </button>
          <span className="ml-1.5 font-mono text-[11.5px] tabular-nums text-muted">
            <span className="text-foreground/90">{formatDuration(currentTime)}</span>
            <span className="mx-1 opacity-50">/</span>
            <span>{formatDuration(duration)}</span>
          </span>
        </div>

        <div className="flex flex-wrap items-center gap-1.5">
          {importantRanges.length > 0 && (
            <button
              type="button"
              onClick={() => setOnlyImportant(!onlyImportant)}
              className={`flex items-center gap-1.5 rounded-lg border px-2.5 py-1 text-[11.5px] font-medium transition-colors ${
                onlyImportant
                  ? "border-amber-500/35 bg-amber-500/15 text-amber-700 dark:text-amber-300"
                  : "border-border/60 bg-surface text-muted hover:text-foreground"
              }`}
            >
              <Sparkles className="h-3 w-3" />
              Только важное
            </button>
          )}

          {tracks.sys && tracks.mic && (
            <div className="flex items-center gap-0.5 rounded-lg border border-border/60 bg-surface p-0.5 text-[11.5px]">
              {trackButtons
                .filter((b) => b.available)
                .map((b) => (
                  <button
                    key={b.id}
                    type="button"
                    onClick={() => handleTrackSwitch(b.id)}
                    className={`rounded-md px-2 py-0.5 transition-colors ${
                      trackMode === b.id
                        ? "bg-surface-secondary font-medium text-foreground shadow-2xs"
                        : "text-muted hover:text-foreground"
                    }`}
                  >
                    {b.label}
                  </button>
                ))}
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
