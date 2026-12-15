import { useEffect, useMemo, useRef, useState } from "react";
import { Button } from "@heroui/react";
import {
  Pause,
  Play,
  RotateCcw,
  RotateCw,
  Sparkles,
  Volume2,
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

const SPEEDS = [1, 1.25, 1.5, 2];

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
  const currentTime = usePlayTime();
  const [playing, setPlaying] = useState(false);
  const [duration, setDuration] = useState(durationFallback);
  const [speedIdx, setSpeedIdx] = useState(0);

  const src = useMemo(
    () => audioUrl(mediaPort, mediaToken, recordingId, trackMode),
    [mediaPort, mediaToken, recordingId, trackMode],
  );

  useEffect(() => {
    setDuration(durationFallback);
    setPlaying(false);
    playClock.reset();
  }, [recordingId, durationFallback]);

  useEffect(() => {
    return playClock.onSeek((sec) => {
      const el = audioRef.current;
      if (!el) return;
      el.currentTime = Math.max(0, sec);
      if (el.paused) {
        el.play().catch(() => {});
      }
    });
  }, []);

  // Важные интервалы для подсветки на полосе (importance >= 0.65)
  const importantRanges = useMemo(() => {
    if (!analysis || segments.length === 0 || duration <= 0) return [];
    const ranges: { leftPct: number; widthPct: number }[] = [];
    for (const [idxStr, score] of Object.entries(analysis.importance)) {
      if (score < 0.65) continue;
      const seg = segments[Number(idxStr)];
      if (!seg) continue;
      const leftPct = Math.max(0, Math.min(100, (seg.start / duration) * 100));
      const widthPct = Math.max(0.4, ((seg.end - seg.start) / duration) * 100);
      ranges.push({ leftPct, widthPct });
    }
    return ranges;
  }, [analysis, duration, segments]);

  // Границы глав на полосе плеера
  const chapterMarkers = useMemo(() => {
    if (!analysis || segments.length === 0 || duration <= 0) return [];
    return analysis.chapters
      .map((ch) => {
        const seg = segments[ch.start_i];
        if (!seg) return null;
        return {
          title: ch.short || ch.title,
          pct: Math.max(0, Math.min(100, (seg.start / duration) * 100)),
          start: seg.start,
        };
      })
      .filter((x): x is { title: string; pct: number; start: number } => x !== null);
  }, [analysis, duration, segments]);

  const togglePlay = () => {
    const el = audioRef.current;
    if (!el) return;
    if (el.paused) {
      el.play().catch(() => {});
    } else {
      el.pause();
    }
  };

  const skip = (delta: number) => {
    const el = audioRef.current;
    if (!el) return;
    el.currentTime = Math.max(0, Math.min(duration || 0, el.currentTime + delta));
    playClock.setTime(el.currentTime);
  };

  const cycleSpeed = () => {
    const next = (speedIdx + 1) % SPEEDS.length;
    setSpeedIdx(next);
    if (audioRef.current) {
      audioRef.current.playbackRate = SPEEDS[next];
    }
  };

  const progressPct = duration > 0 ? Math.min(100, (currentTime / duration) * 100) : 0;

  const trackButtons: { id: TrackMode; label: string; available: boolean }[] = [
    { id: "both", label: "Обе", available: tracks.playback || (tracks.sys && tracks.mic) },
    { id: "sys", label: "Собеседники", available: tracks.sys || tracks.source },
    { id: "mic", label: "Вы", available: tracks.mic },
  ];

  return (
    <div className="flex flex-col gap-2 rounded-2xl bg-surface-secondary/60 px-4 py-3">
      <audio
        ref={audioRef}
        src={src}
        preload="metadata"
        onPlay={() => setPlaying(true)}
        onPause={() => setPlaying(false)}
        onEnded={() => setPlaying(false)}
        onLoadedMetadata={(e) => {
          const d = e.currentTarget.duration;
          if (Number.isFinite(d) && d > 0) setDuration(d);
          e.currentTarget.playbackRate = SPEEDS[speedIdx];
        }}
        onTimeUpdate={(e) => playClock.setTime(e.currentTarget.currentTime)}
      />

      {/* Интерактивная полоса с главами и важными отрезками */}
      <div
        role="slider"
        tabIndex={0}
        aria-label="Позиция воспроизведения"
        aria-valuemin={0}
        aria-valuemax={Math.round(duration)}
        aria-valuenow={Math.round(currentTime)}
        onClick={(e) => {
          const rect = e.currentTarget.getBoundingClientRect();
          const ratio = Math.max(0, Math.min(1, (e.clientX - rect.left) / rect.width));
          const target = ratio * duration;
          if (audioRef.current) audioRef.current.currentTime = target;
          playClock.setTime(target);
        }}
        className="group relative flex h-5 cursor-pointer items-center"
      >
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
              title={m.title}
              style={{ left: `${m.pct}%` }}
              className="absolute inset-y-0 w-0.5 bg-background/80"
            />
          ))}
        </div>
      </div>

      {/* Управление воспроизведением и дорожками */}
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex items-center gap-1.5">
          <Button
            isIconOnly
            size="sm"
            variant="primary"
            aria-label={playing ? "Пауза" : "Воспроизвести"}
            className="h-8 w-8 rounded-full"
            onPress={togglePlay}
          >
            {playing ? (
              <Pause className="h-3.5 w-3.5" />
            ) : (
              <Play className="h-3.5 w-3.5 translate-x-[1px]" />
            )}
          </Button>
          <Button
            isIconOnly
            size="sm"
            variant="ghost"
            aria-label="Назад на 10 секунд"
            className="h-7 w-7 rounded-lg text-muted hover:text-foreground"
            onPress={() => skip(-10)}
          >
            <RotateCcw className="h-3.5 w-3.5" />
          </Button>
          <Button
            isIconOnly
            size="sm"
            variant="ghost"
            aria-label="Вперёд на 10 секунд"
            className="h-7 w-7 rounded-lg text-muted hover:text-foreground"
            onPress={() => skip(10)}
          >
            <RotateCw className="h-3.5 w-3.5" />
          </Button>
          <button
            type="button"
            onClick={cycleSpeed}
            className="ml-1 rounded-lg bg-surface px-2 py-1 text-xs font-medium tabular-nums text-foreground/85 hover:bg-surface-tertiary"
          >
            {SPEEDS[speedIdx]}×
          </button>
          <span className="ml-2 font-mono text-xs tabular-nums text-muted">
            {formatDuration(currentTime)} / {formatDuration(duration)}
          </span>
        </div>

        <div className="flex flex-wrap items-center gap-2">
          {importantRanges.length > 0 && (
            <button
              type="button"
              onClick={() => setOnlyImportant(!onlyImportant)}
              className={`flex items-center gap-1.5 rounded-lg px-2.5 py-1 text-xs font-medium transition-colors ${
                onlyImportant
                  ? "bg-amber-500/20 text-amber-700 dark:text-amber-300"
                  : "bg-surface text-muted hover:text-foreground"
              }`}
            >
              <Sparkles className="h-3.5 w-3.5" />
              Только важное
            </button>
          )}

          {tracks.sys && tracks.mic && (
            <div className="flex items-center gap-0.5 rounded-lg bg-surface p-0.5 text-xs">
              <Volume2 className="mx-1.5 h-3.5 w-3.5 text-muted" />
              {trackButtons
                .filter((b) => b.available)
                .map((b) => (
                  <button
                    key={b.id}
                    type="button"
                    onClick={() => setTrackMode(b.id)}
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
