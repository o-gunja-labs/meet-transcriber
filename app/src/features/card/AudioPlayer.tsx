import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Button } from "../../components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "../../components/ui/dropdown-menu";
import { Slider } from "../../components/ui/slider";
import { Tooltip, TooltipContent, TooltipTrigger } from "../../components/ui/tooltip";
import {
  AudioLines,
  Check,
  ChevronRight,
  HelpCircle,
  ListVideo,
  Pause,
  Play,
  RotateCcw,
  RotateCw,
  Sparkles,
  Volume1,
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

interface ChapterSpan {
  index: number;
  title: string;
  fullTitle: string;
  start: number;
  end: number;
  leftPct: number;
  widthPct: number;
}

/**
 * Построить сглаженный SVG-путь «кривой важности» (как график «самые пересматриваемые» на YouTube).
 */
function buildImportanceCurve(
  analysis: Analysis | null,
  segments: Segment[],
  duration: number,
  bins = 64,
): { areaPath: string; linePath: string } | null {
  if (!analysis || segments.length === 0 || duration <= 0) return null;
  const entries = Object.entries(analysis.importance);
  if (entries.length === 0) return null;

  const raw = new Float32Array(bins);
  for (const [idxStr, score] of entries) {
    const seg = segments[Number(idxStr)];
    if (!seg || score <= 0) continue;
    const b0 = Math.max(0, Math.min(bins - 1, Math.floor((seg.start / duration) * bins)));
    const b1 = Math.max(b0, Math.min(bins - 1, Math.floor((seg.end / duration) * bins)));
    for (let b = b0; b <= b1; b++) {
      if (score > raw[b]) raw[b] = score;
    }
  }

  // Лёгкое сглаживание ядром [0.25, 0.5, 0.25]
  const vals = new Float32Array(bins);
  let peak = 0;
  for (let i = 0; i < bins; i++) {
    const l = raw[Math.max(0, i - 1)];
    const c = raw[i];
    const r = raw[Math.min(bins - 1, i + 1)];
    vals[i] = l * 0.25 + c * 0.5 + r * 0.25;
    if (vals[i] > peak) peak = vals[i];
  }
  if (peak < 0.05) return null;

  const W = 1000;
  const H = 34;
  const pts: [number, number][] = [];
  for (let i = 0; i < bins; i++) {
    const x = (i / (bins - 1)) * W;
    const norm = Math.min(1, vals[i] / Math.max(peak, 0.8));
    const y = H - 2 - norm * (H - 6);
    pts.push([x, y]);
  }

  let line = `M ${pts[0][0].toFixed(1)} ${pts[0][1].toFixed(1)}`;
  for (let i = 1; i < pts.length; i++) {
    const prev = pts[i - 1];
    const cur = pts[i];
    const mx = ((prev[0] + cur[0]) * 0.5).toFixed(1);
    const my = ((prev[1] + cur[1]) * 0.5).toFixed(1);
    line += ` Q ${prev[0].toFixed(1)} ${prev[1].toFixed(1)} ${mx} ${my}`;
  }
  const last = pts[pts.length - 1];
  line += ` L ${last[0].toFixed(1)} ${last[1].toFixed(1)}`;

  const area = `${line} L ${W} ${H} L 0 ${H} Z`;
  return { areaPath: area, linePath: line };
}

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
  const commandPaletteOpen = useUiStore((s) => s.commandPaletteOpen);
  const isMac =
    typeof navigator !== "undefined" && /mac/i.test(navigator.platform);

  const audioRef = useRef<HTMLAudioElement>(null);
  const barRef = useRef<HTMLDivElement>(null);
  const pendingRestoreRef = useRef<{ time: number; resume: boolean } | null>(null);
  const currentTime = usePlayTime();

  const [playing, setPlaying] = useState(false);
  const [muted, setMuted] = useState(false);
  const [volume, setVolume] = useState(1);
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

  // Важные интервалы для режима «Только важное»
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
      start: iv.start,
      leftPct: Math.max(0, Math.min(100, (iv.start / duration) * 100)),
      widthPct: Math.max(0.45, ((iv.end - iv.start) / duration) * 100),
    }));
  }, [duration, importantIntervals]);

  // Сегменты глав (с зазорами как на YouTube)
  const chapterSpans = useMemo<ChapterSpan[]>(() => {
    if (!analysis || segments.length === 0 || duration <= 0 || analysis.chapters.length === 0) {
      return [];
    }
    const raw = analysis.chapters
      .map((ch, idx) => {
        const seg = segments[ch.start_i];
        if (!seg) return null;
        return {
          index: idx,
          title: ch.short || ch.title,
          fullTitle: ch.title,
          start: Math.max(0, seg.start),
        };
      })
      .filter((x): x is { index: number; title: string; fullTitle: string; start: number } => x !== null)
      .sort((a, b) => a.start - b.start);

    if (raw.length === 0) return [];

    return raw.map((ch, i) => {
      const start = i === 0 ? 0 : ch.start;
      const end = i < raw.length - 1 ? Math.max(start, raw[i + 1].start) : duration;
      const leftPct = (start / duration) * 100;
      const widthPct = Math.max(0.5, ((end - start) / duration) * 100);
      return { ...ch, start, end, leftPct, widthPct };
    });
  }, [analysis, duration, segments]);

  const activeChapter = useMemo(() => {
    for (let i = chapterSpans.length - 1; i >= 0; i--) {
      if (chapterSpans[i].start <= currentTime + 0.4) {
        return chapterSpans[i];
      }
    }
    return chapterSpans[0] ?? null;
  }, [chapterSpans, currentTime]);

  const importanceCurve = useMemo(
    () => buildImportanceCurve(analysis, segments, duration),
    [analysis, segments, duration],
  );

  // Превью главы и реплики под курсором при наведении на полосу
  const hoverPreview = useMemo(() => {
    if (!hoverInfo) return null;
    const t = hoverInfo.time;
    const ch = chapterSpans.find((c) => t >= c.start && t <= c.end) ?? null;
    const seg =
      segments.find((s) => t >= s.start && t <= s.end + 0.5) ??
      segments.find((s) => s.start >= t) ??
      null;
    return {
      time: t,
      pct: hoverInfo.pct,
      chapter: ch?.title ?? null,
      speaker: seg?.speaker ?? null,
      text: seg?.text ?? null,
    };
  }, [chapterSpans, hoverInfo, segments]);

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

  const applyVolume = useCallback((v: number) => {
    const clamped = Math.max(0, Math.min(1, v));
    setVolume(clamped);
    setMuted(clamped === 0);
    if (audioRef.current) {
      audioRef.current.volume = clamped;
      audioRef.current.muted = clamped === 0;
    }
  }, []);

  const jumpChapter = useCallback(
    (dir: -1 | 1) => {
      if (chapterSpans.length === 0) return;
      const cur = audioRef.current?.currentTime ?? playClock.getTime();
      let idx = 0;
      for (let i = chapterSpans.length - 1; i >= 0; i--) {
        if (chapterSpans[i].start <= cur + 0.5) {
          idx = i;
          break;
        }
      }
      const next = Math.max(0, Math.min(chapterSpans.length - 1, idx + dir));
      const target = chapterSpans[next].start;
      if (audioRef.current) audioRef.current.currentTime = target;
      playClock.setTime(target);
    },
    [chapterSpans],
  );

  const jumpTurn = useCallback(
    (dir: -1 | 1) => {
      if (segments.length === 0) return;
      const cur = audioRef.current?.currentTime ?? playClock.getTime();
      let idx = 0;
      for (let i = segments.length - 1; i >= 0; i--) {
        if (segments[i].start <= cur + 0.25) {
          idx = i;
          break;
        }
      }
      const next = Math.max(0, Math.min(segments.length - 1, idx + dir));
      const target = segments[next].start;
      if (audioRef.current) audioRef.current.currentTime = target;
      playClock.setTime(target);
    },
    [segments],
  );

  // Горячие клавиши плеера (Space/K, J/L, ←/→, Shift+←/→, ⌥/Ctrl+←/→, M, 0..9)
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (commandPaletteOpen) return;
      if (document.querySelector('[role="dialog"], [role="alertdialog"]')) return;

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

      // Соседняя реплика: Option+←/→ на macOS, Ctrl+←/→ на Windows/Linux
      const turnMod = isMac
        ? e.altKey && !e.metaKey && !e.ctrlKey
        : e.ctrlKey && !e.altKey && !e.metaKey;
      if (turnMod && !e.shiftKey && (e.key === "ArrowLeft" || e.key === "ArrowRight")) {
        e.preventDefault();
        jumpTurn(e.key === "ArrowLeft" ? -1 : 1);
        return;
      }

      if (e.metaKey || e.ctrlKey || e.altKey) return;

      if (e.shiftKey && (e.key === "ArrowLeft" || e.key === "ArrowRight")) {
        e.preventDefault();
        jumpChapter(e.key === "ArrowLeft" ? -1 : 1);
        return;
      }

      if (e.shiftKey) return;

      if (e.code === "Space" || e.code === "KeyK") {
        e.preventDefault();
        togglePlay();
      } else if (e.code === "KeyJ") {
        e.preventDefault();
        skip(-10);
      } else if (e.code === "KeyL") {
        e.preventDefault();
        skip(10);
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
  }, [commandPaletteOpen, duration, isMac, jumpChapter, jumpTurn, skip, toggleMute, togglePlay]);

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

  const VolIcon = muted || volume === 0 ? VolumeX : volume < 0.5 ? Volume1 : Volume2;

  return (
    <footer className="@container meet-glass-dock relative z-10 shrink-0 border-t border-separator/80 px-4 pb-3 pt-2 @[640px]:px-6">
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
          el.volume = volume;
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

      {/* Метки важных отрезков (когда включён режим «Только важное») */}
      {onlyImportant && importantRanges.length > 0 && (
        <div className="relative mb-0.5 h-2 w-full">
          {importantRanges.map((r, i) => (
            <button
              key={i}
              type="button"
              onClick={() => playClock.seek(r.start)}
              title={`Важный момент (${formatDuration(r.start)})`}
              style={{ left: `${r.leftPct}%`, width: `${r.widthPct}%` }}
              className="absolute inset-y-0 min-w-[4px] rounded-full bg-amber-400/80 transition-opacity hover:bg-amber-400"
            />
          ))}
        </div>
      )}

      {/* Интерактивный таймлайн с SVG-волной важности, сегментами глав и пузырём-превью */}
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
        onKeyDown={(e) => {
          if (e.key === "Home") {
            e.preventDefault();
            if (audioRef.current) audioRef.current.currentTime = 0;
            playClock.setTime(0);
          } else if (e.key === "End" && duration > 0) {
            e.preventDefault();
            if (audioRef.current) audioRef.current.currentTime = duration;
            playClock.setTime(duration);
          }
        }}
        className="group relative flex h-5 cursor-pointer select-none items-center focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent/60"
      >
        {/* SVG-кривая важности («самые пересматриваемые»), появляется при наведении */}
        {importanceCurve && (
          <svg
            viewBox="0 0 1000 34"
            preserveAspectRatio="none"
            aria-hidden="true"
            className={`pointer-events-none absolute bottom-3 left-0 h-8 w-full transition-opacity duration-200 ${
              hoverInfo || scrubbing || onlyImportant
                ? "opacity-100"
                : "opacity-0 group-hover:opacity-100"
            }`}
          >
            <path d={importanceCurve.areaPath} fill="var(--accent)" fillOpacity="0.14" />
            <path
              d={importanceCurve.linePath}
              fill="none"
              stroke="var(--accent)"
              strokeOpacity="0.55"
              strokeWidth="2"
              vectorEffect="non-scaling-stroke"
            />
          </svg>
        )}

        {/* Пузырь-превью (время, глава и реплика в этой точке) */}
        {hoverPreview && (
          <div
            style={{ left: `${Math.min(86, Math.max(14, hoverPreview.pct))}%` }}
            className="pointer-events-none absolute bottom-full mb-3 w-max max-w-[260px] -translate-x-1/2 rounded-xl border border-border/80 bg-surface/98 px-2.5 py-1.5 shadow-xl backdrop-blur-md"
          >
            <div className="flex items-center gap-1.5 text-[11px]">
              <span className="font-mono font-semibold tabular-nums text-foreground">
                {formatDuration(hoverPreview.time)}
              </span>
              {hoverPreview.chapter && (
                <span className="truncate font-medium text-accent">
                  {hoverPreview.chapter}
                </span>
              )}
            </div>
            {hoverPreview.text && (
              <p className="mt-0.5 line-clamp-2 text-[11px] leading-snug text-muted">
                {hoverPreview.speaker ? `${hoverPreview.speaker}: ` : ""}
                {hoverPreview.text}
              </p>
            )}
          </div>
        )}

        {/* Сама полоса: сегменты глав с зазорами или цельная дорожка */}
        {chapterSpans.length > 1 ? (
          <div className="relative h-1 w-full transition-all group-hover:h-1.5">
            {chapterSpans.map((ch) => {
              const segFill =
                progressPct <= ch.leftPct
                  ? 0
                  : progressPct >= ch.leftPct + ch.widthPct
                    ? 100
                    : ((progressPct - ch.leftPct) / ch.widthPct) * 100;
              const segHover =
                hoverInfo && hoverInfo.pct > ch.leftPct
                  ? Math.min(100, ((hoverInfo.pct - ch.leftPct) / ch.widthPct) * 100)
                  : 0;
              return (
                <div
                  key={ch.index}
                  style={{
                    left: `${ch.leftPct}%`,
                    width: `calc(${ch.widthPct}% - 2px)`,
                  }}
                  className="absolute inset-y-0 overflow-hidden rounded-full bg-surface-tertiary"
                >
                  {segHover > 0 && (
                    <div
                      style={{ width: `${segHover}%` }}
                      className="absolute inset-y-0 left-0 bg-muted/35"
                    />
                  )}
                  {segFill > 0 && (
                    <div
                      style={{ width: `${segFill}%` }}
                      className="absolute inset-y-0 left-0 bg-accent"
                    />
                  )}
                </div>
              );
            })}
          </div>
        ) : (
          <div className="relative h-1 w-full overflow-hidden rounded-full bg-surface-tertiary transition-all group-hover:h-1.5">
            {importantRanges.map((r, i) => (
              <div
                key={i}
                style={{ left: `${r.leftPct}%`, width: `${r.widthPct}%` }}
                className="absolute inset-y-0 bg-amber-400/65"
              />
            ))}
            {hoverInfo && (
              <div
                style={{ width: `${hoverInfo.pct}%` }}
                className="absolute inset-y-0 left-0 bg-muted/30"
              />
            )}
            <div
              style={{ width: `${progressPct}%` }}
              className="absolute inset-y-0 left-0 rounded-full bg-accent"
            />
          </div>
        )}

        {/* Бегунок (thumb) */}
        <div
          style={{ left: `${progressPct}%` }}
          className={`pointer-events-none absolute top-1/2 h-3 w-3 -translate-x-1/2 -translate-y-1/2 rounded-full bg-accent shadow-sm ring-2 ring-surface transition-transform ${
            scrubbing
              ? "scale-125 opacity-100"
              : "scale-75 opacity-0 group-hover:scale-110 group-hover:opacity-100"
          }`}
        />
      </div>

      {/* Нижняя строка управления (как у YouTube / Spotify / 0.6.8) */}
      <div className="mt-1 flex items-center justify-between gap-2 @[640px]:gap-3">
        {/* Левая группа: транспорт, громкость, время, текущая глава */}
        <div className="flex min-w-0 flex-1 items-center gap-1">
          <Button
            size="icon"
            variant="default"
            aria-label={playing ? "Пауза (Пробел)" : "Воспроизвести (Пробел)"}
            className="h-8 w-8 shrink-0 rounded-full shadow-xs active:scale-90"
            onClick={togglePlay}
          >
            {playing ? (
              <Pause className="h-3.5 w-3.5" />
            ) : (
              <Play className="h-3.5 w-3.5 translate-x-[1px]" />
            )}
          </Button>

          <Tooltip>
            <TooltipTrigger asChild>
              <Button
                size="icon-sm"
                variant="ghost"
                aria-label="Назад на 10 секунд"
                className="h-7 w-7 shrink-0 rounded-lg text-muted hover:text-foreground"
                onClick={() => skip(-10)}
              >
                <RotateCcw className="h-3.5 w-3.5" />
              </Button>
            </TooltipTrigger>
            <TooltipContent side="top">Назад 10 с (J)</TooltipContent>
          </Tooltip>
          <Tooltip>
            <TooltipTrigger asChild>
              <Button
                size="icon-sm"
                variant="ghost"
                aria-label="Вперёд на 10 секунд"
                className="h-7 w-7 shrink-0 rounded-lg text-muted hover:text-foreground"
                onClick={() => skip(10)}
              >
                <RotateCw className="h-3.5 w-3.5" />
              </Button>
            </TooltipTrigger>
            <TooltipContent side="top">Вперёд 10 с (L)</TooltipContent>
          </Tooltip>

          {/* Громкость с плавно раскрывающимся слайдером */}
          <div className="group/vol flex shrink-0 items-center">
            <Button
              size="icon-sm"
              variant="ghost"
              aria-label={muted ? "Включить звук (M)" : "Выключить звук (M)"}
              className="h-7 w-7 rounded-lg text-muted hover:text-foreground"
              onClick={toggleMute}
            >
              <VolIcon className={`h-3.5 w-3.5 ${muted ? "text-danger" : ""}`} />
            </Button>
            <div className="hidden w-0 overflow-hidden transition-[width,margin] duration-150 @[600px]:block group-hover/vol:ml-1 group-hover/vol:w-16">
              <Slider
                aria-label="Громкость"
                min={0}
                max={1}
                step={0.05}
                value={[muted ? 0 : volume]}
                onValueChange={([v]) => {
                  if (typeof v === "number") applyVolume(v);
                }}
              />
            </div>
          </div>

          <span className="ml-1 shrink-0 font-mono text-[11.5px] tabular-nums text-muted">
            <span className="text-foreground/90">{formatDuration(currentTime)}</span>
            <span className="mx-1 opacity-45">/</span>
            <span>{formatDuration(duration)}</span>
          </span>

          {/* Текущая глава + выпадающий список всех глав */}
          {chapterSpans.length > 0 && activeChapter && (
            <DropdownMenu>
              <Tooltip>
                <TooltipTrigger asChild>
                  <DropdownMenuTrigger asChild>
                    <button
                      type="button"
                      aria-label="Перейти к главе"
                      className="ml-1 flex min-w-0 items-center gap-1 rounded-lg px-2 py-1 text-xs text-foreground/85 transition-colors hover:bg-surface-secondary"
                    >
                      <ListVideo className="h-3.5 w-3.5 shrink-0 text-muted" />
                      <span className="hidden max-w-[160px] truncate @[700px]:inline @[860px]:max-w-[240px]">
                        {activeChapter.title}
                      </span>
                      <ChevronRight className="hidden h-3 w-3 shrink-0 text-muted @[700px]:inline" />
                    </button>
                  </DropdownMenuTrigger>
                </TooltipTrigger>
                <TooltipContent side="top">
                  Главы встречи ({activeChapter.fullTitle})
                </TooltipContent>
              </Tooltip>
              <DropdownMenuContent side="top" align="start" className="w-72 max-h-72 overflow-y-auto">
                {chapterSpans.map((ch) => (
                  <DropdownMenuItem
                    key={ch.index}
                    onSelect={() => playClock.seek(ch.start)}
                    className="justify-between gap-2"
                  >
                    <span
                      className={`truncate ${
                        ch.index === activeChapter.index
                          ? "font-semibold text-accent"
                          : ""
                      }`}
                    >
                      {ch.index + 1}. {ch.fullTitle}
                    </span>
                    <span className="shrink-0 font-mono text-[10.5px] tabular-nums text-muted">
                      {formatDuration(ch.start)}
                    </span>
                  </DropdownMenuItem>
                ))}
              </DropdownMenuContent>
            </DropdownMenu>
          )}
        </div>

        {/* Правая группа: Только важное, скорость, дорожки, клавиши */}
        <div className="flex shrink-0 items-center gap-1.5">
          {importantRanges.length > 0 && (
            <Tooltip>
              <TooltipTrigger asChild>
                <button
                  type="button"
                  onClick={() => setOnlyImportant(!onlyImportant)}
                  className={`flex items-center gap-1.5 rounded-lg border px-2 py-1 text-[11.5px] font-medium transition-colors @[780px]:px-2.5 ${
                    onlyImportant
                      ? "border-amber-500/40 bg-amber-500/15 text-amber-700 dark:text-amber-300"
                      : "border-border/60 bg-surface-secondary/60 text-muted hover:text-foreground"
                  }`}
                >
                  <Sparkles className="h-3 w-3 shrink-0" />
                  <span className="hidden @[780px]:inline">Только важное</span>
                </button>
              </TooltipTrigger>
              <TooltipContent side="top">Воспроизводить только важные моменты</TooltipContent>
            </Tooltip>
          )}

          <Tooltip>
            <TooltipTrigger asChild>
              <button
                type="button"
                onClick={cycleSpeed}
                className="rounded-lg border border-border/60 bg-surface-secondary/60 px-2 py-1 text-[11.5px] font-medium tabular-nums text-foreground/85 transition-colors hover:bg-surface-secondary"
              >
                {SPEEDS[speedIdx]}×
              </button>
            </TooltipTrigger>
            <TooltipContent side="top">Скорость воспроизведения</TooltipContent>
          </Tooltip>

          {tracks.sys && tracks.mic && (
            <>
              <div className="hidden items-center gap-0.5 rounded-lg border border-border/60 bg-surface-secondary/60 p-0.5 text-[11px] @[540px]:flex">
                {trackButtons
                  .filter((b) => b.available)
                  .map((b) => (
                    <Tooltip key={b.id}>
                      <TooltipTrigger asChild>
                        <button
                          type="button"
                          onClick={() => handleTrackSwitch(b.id)}
                          className={`rounded-md px-1.5 py-0.5 transition-colors @[640px]:px-2 ${
                            trackMode === b.id
                              ? "bg-surface font-medium text-foreground shadow-2xs"
                              : "text-muted hover:text-foreground"
                          }`}
                        >
                          {b.label}
                        </button>
                      </TooltipTrigger>
                      <TooltipContent side="top">
                        {b.id === "both"
                          ? "Слушать всех участников вместе"
                          : b.id === "sys"
                            ? "Слушать только собеседников"
                            : "Слушать только ваш микрофон"}
                      </TooltipContent>
                    </Tooltip>
                  ))}
              </div>
              <div className="@[540px]:hidden">
                <DropdownMenu>
                  <DropdownMenuTrigger asChild>
                    <Button
                      size="icon-sm"
                      variant="outline"
                      aria-label="Выбрать аудиодорожку"
                      className="h-7 w-7 rounded-lg border-border/60 bg-surface-secondary/60 text-muted hover:text-foreground"
                    >
                      <AudioLines className="h-3.5 w-3.5" />
                    </Button>
                  </DropdownMenuTrigger>
                  <DropdownMenuContent side="top" align="end" className="w-40">
                    {trackButtons
                      .filter((b) => b.available)
                      .map((b) => (
                        <DropdownMenuItem
                          key={b.id}
                          onSelect={() => handleTrackSwitch(b.id)}
                        >
                          <span className="flex-1">{b.label}</span>
                          {trackMode === b.id && (
                            <Check className="h-3.5 w-3.5 text-accent" />
                          )}
                        </DropdownMenuItem>
                      ))}
                  </DropdownMenuContent>
                </DropdownMenu>
              </div>
            </>
          )}

          <Tooltip>
            <TooltipTrigger asChild>
              <button
                type="button"
                aria-label="Клавиши плеера"
                className="flex h-7 w-7 items-center justify-center rounded-lg text-muted transition-colors hover:bg-surface-secondary hover:text-foreground"
              >
                <HelpCircle className="h-3.5 w-3.5" />
              </button>
            </TooltipTrigger>
            <TooltipContent side="top" align="end" className="max-w-xs space-y-1 p-2.5 text-[11px] leading-relaxed">
              <div className="font-semibold text-foreground">Клавиши плеера</div>
              <div>Пробел или K — пауза и пуск</div>
              <div>J / L — назад и вперёд на 10 с, ← / → — на 5 с</div>
              <div>Shift+← / → — соседняя глава</div>
              <div>{isMac ? "⌥← / ⌥→" : "Ctrl+← / Ctrl+→"} — соседняя реплика</div>
              <div>M — звук, 0–9 — перейти к 0–90 %</div>
            </TooltipContent>
          </Tooltip>
        </div>
      </div>
    </footer>
  );
}
