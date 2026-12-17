import { useEffect, useState } from "react";
import { createPortal } from "react-dom";
import {
  Camera,
  ChevronLeft,
  ChevronRight,
  Maximize2,
  Play,
  Sparkles,
  X,
} from "lucide-react";
import { formatDuration } from "../../lib/format";
import { slideUrl } from "../../lib/ipc";
import type { SlideCapture } from "../../lib/types";

interface Props {
  slides: SlideCapture[];
  recordingId: string;
  mediaPort: number;
  mediaToken: string;
  onSeek?: (atS: number) => void;
  onAskAboutSlide?: (slide: SlideCapture) => void;
  compact?: boolean;
}

/**
 * Компактная лента снятых слайдов/экранов встречи с лайтбоксом просмотра
 * и переходом к таймкоду.
 */
export function SlidesStrip({
  slides,
  recordingId,
  mediaPort,
  mediaToken,
  onSeek,
  onAskAboutSlide,
  compact = false,
}: Props) {
  const [lightboxIdx, setLightboxIdx] = useState<number | null>(null);

  useEffect(() => {
    if (lightboxIdx === null) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setLightboxIdx(null);
      else if (e.key === "ArrowLeft")
        setLightboxIdx((i) => (i === null ? null : Math.max(0, i - 1)));
      else if (e.key === "ArrowRight")
        setLightboxIdx((i) => (i === null ? null : Math.min(slides.length - 1, i + 1)));
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [lightboxIdx, slides.length]);

  if (slides.length === 0) return null;

  const activeSlide = lightboxIdx !== null ? slides[lightboxIdx] : null;

  return (
    <>
      <div className="space-y-1.5">
        <div className="flex items-center justify-between text-[11px] text-muted">
          <span className="inline-flex items-center gap-1.5 font-medium text-foreground/85">
            <Camera className="h-3.5 w-3.5 text-accent" />
            Слайды и экраны ({slides.length})
          </span>
          <span>Нажмите на кадр, чтобы увеличить</span>
        </div>

        <div className="flex gap-2 overflow-x-auto pb-1">
          {slides.map((s, idx) => {
            const url = slideUrl(mediaPort, mediaToken, recordingId, s.filename);
            return (
              <div
                key={s.id}
                className={`group relative shrink-0 overflow-hidden rounded-xl border border-border/75 bg-surface transition-all hover:border-accent/50 ${
                  compact ? "w-[136px]" : "w-[176px]"
                }`}
              >
                <button
                  type="button"
                  onClick={() => setLightboxIdx(idx)}
                  className="relative block aspect-video w-full overflow-hidden bg-surface-secondary"
                >
                  <img
                    src={url}
                    alt={s.caption || `Слайд на ${formatDuration(s.at_s)}`}
                    loading="lazy"
                    className="h-full w-full object-cover transition-transform duration-200 group-hover:scale-[1.03]"
                  />
                  <span className="absolute right-1.5 top-1.5 flex h-5 w-5 items-center justify-center rounded-md bg-black/55 text-white opacity-0 transition-opacity group-hover:opacity-100">
                    <Maximize2 className="h-3 w-3" />
                  </span>
                  <span className="absolute bottom-1 left-1 rounded bg-black/65 px-1.5 py-0.5 font-mono text-[10px] font-medium text-white">
                    {formatDuration(s.at_s)}
                  </span>
                </button>

                <div className="flex items-center justify-between gap-1 px-2 py-1">
                  <span className="truncate text-[10px] text-muted" title={s.caption ?? undefined}>
                    {s.caption || (s.manual ? "Снимок экрана" : "Автослайд")}
                  </span>
                  <div className="flex shrink-0 items-center gap-0.5">
                    {onSeek && (
                      <button
                        type="button"
                        onClick={() => onSeek(s.at_s)}
                        title="Перейти к этому моменту в аудио"
                        className="rounded p-0.5 text-accent hover:bg-accent/15"
                      >
                        <Play className="h-2.5 w-2.5 fill-current" />
                      </button>
                    )}
                    {onAskAboutSlide && (
                      <button
                        type="button"
                        onClick={() => onAskAboutSlide(s)}
                        title="Спросить ассистента об этом кадре"
                        className="rounded p-0.5 text-muted hover:bg-accent/15 hover:text-accent"
                      >
                        <Sparkles className="h-2.5 w-2.5" />
                      </button>
                    )}
                  </div>
                </div>
              </div>
            );
          })}
        </div>
      </div>

      {/* Лайтбокс рендерится в document.body, чтобы не обрезаться backdrop-filter шапки */}
      {activeSlide &&
        lightboxIdx !== null &&
        typeof document !== "undefined" &&
        createPortal(
          <div
            role="dialog"
            aria-modal="true"
            className="fixed inset-0 z-50 flex items-center justify-center bg-black/80 p-6 backdrop-blur-sm"
            onClick={() => setLightboxIdx(null)}
          >
            <div
              className="relative flex max-h-[90vh] max-w-[92vw] flex-col overflow-hidden rounded-2xl border border-white/15 bg-surface shadow-2xl"
              onClick={(e) => e.stopPropagation()}
            >
              <div className="flex items-center justify-between gap-4 border-b border-separator/70 px-4 py-2.5 text-xs">
                <div className="flex min-w-0 items-center gap-2">
                  <span className="rounded-md bg-accent/15 px-2 py-0.5 font-mono text-[11px] font-semibold text-accent">
                    {formatDuration(activeSlide.at_s)}
                  </span>
                  <span className="truncate font-medium">
                    {activeSlide.caption || (activeSlide.manual ? "Снимок экрана" : "Автослайд")}
                  </span>
                  <span className="shrink-0 text-muted">
                    ({lightboxIdx + 1} из {slides.length})
                  </span>
                </div>
                <div className="flex items-center gap-1.5">
                  {onSeek && (
                    <button
                      type="button"
                      onClick={() => {
                        onSeek(activeSlide.at_s);
                        setLightboxIdx(null);
                      }}
                      className="inline-flex items-center gap-1 rounded-lg bg-accent/15 px-2.5 py-1 text-xs font-medium text-accent hover:bg-accent/25"
                    >
                      <Play className="h-3 w-3 fill-current" />
                      Перейти к моменту
                    </button>
                  )}
                  <button
                    type="button"
                    onClick={() => setLightboxIdx(null)}
                    aria-label="Закрыть просмотр"
                    className="rounded-lg p-1 text-muted hover:bg-surface-secondary hover:text-foreground"
                  >
                    <X className="h-4 w-4" />
                  </button>
                </div>
              </div>

              <div className="relative flex items-center justify-center bg-black/90 p-3">
                {lightboxIdx > 0 && (
                  <button
                    type="button"
                    aria-label="Предыдущий слайд"
                    onClick={() =>
                      setLightboxIdx((i) => (i === null ? null : Math.max(0, i - 1)))
                    }
                    className="absolute left-3 rounded-full bg-black/60 p-2 text-white transition-colors hover:bg-black/85"
                  >
                    <ChevronLeft className="h-5 w-5" />
                  </button>
                )}
                <img
                  src={slideUrl(mediaPort, mediaToken, recordingId, activeSlide.filename)}
                  alt={activeSlide.caption || "Слайд встречи"}
                  className="max-h-[76vh] max-w-[85vw] rounded-lg object-contain"
                />
                {lightboxIdx < slides.length - 1 && (
                  <button
                    type="button"
                    aria-label="Следующий слайд"
                    onClick={() =>
                      setLightboxIdx((i) =>
                        i === null ? null : Math.min(slides.length - 1, i + 1),
                      )
                    }
                    className="absolute right-3 rounded-full bg-black/60 p-2 text-white transition-colors hover:bg-black/85"
                  >
                    <ChevronRight className="h-5 w-5" />
                  </button>
                )}
              </div>
            </div>
          </div>,
          document.body,
        )}
    </>
  );
}
