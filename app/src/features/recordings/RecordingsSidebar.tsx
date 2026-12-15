import { useEffect, useRef, useState } from "react";
import { Button } from "../../components/ui/button";
import { Kbd } from "../../components/ui/kbd";
import { Spinner } from "../../components/ui/spinner";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { useVirtualizer } from "@tanstack/react-virtual";
import {
  CheckCircle2,
  Filter,
  Plus,
  Search,
  Sparkles,
  Upload,
  X,
} from "lucide-react";
import { api } from "../../lib/ipc";
import {
  categoryLabel,
  formatDateTime,
  formatShortDuration,
} from "../../lib/format";
import { useUiStore } from "../../lib/store";
import type { LibraryStats, RecordingSummary } from "../../lib/types";

interface Props {
  recordings: RecordingSummary[];
  loading: boolean;
  stats: LibraryStats | undefined;
  isMac: boolean;
}

export function RecordingsSidebar({ recordings, loading, stats, isMac }: Props) {
  const selectedId = useUiStore((s) => s.selectedId);
  const selectRecording = useUiStore((s) => s.selectRecording);
  const searchQuery = useUiStore((s) => s.searchQuery);
  const setSearchQuery = useUiStore((s) => s.setSearchQuery);
  const categoryFilter = useUiStore((s) => s.categoryFilter);
  const setCategoryFilter = useUiStore((s) => s.setCategoryFilter);
  const speakerFilter = useUiStore((s) => s.speakerFilter);
  const setSpeakerFilter = useUiStore((s) => s.setSpeakerFilter);

  const [filtersOpen, setFiltersOpen] = useState(false);
  const [dragging, setDragging] = useState(false);
  const listRef = useRef<HTMLDivElement>(null);

  // Нативный Drag & Drop аудиофайлов из Finder / Проводника (Tauri 2)
  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let cancelled = false;
    const supported = /\.(opus|wav|mp3|m4a|ogg|flac|webm)$/i;

    const attach = async () => {
      try {
        const fn = await getCurrentWebview().onDragDropEvent(async (event) => {
          const t = event.payload.type;
          if (t === "enter" || t === "over") {
            setDragging(true);
          } else if (t === "leave") {
            setDragging(false);
          } else if (t === "drop") {
            setDragging(false);
            const paths = event.payload.paths.filter((p) => supported.test(p));
            for (const p of paths) {
              try {
                const imported = await api.importAudioFile(p, true);
                selectRecording(imported.id);
              } catch {
                // Игнорируем неподдерживаемый файл
              }
            }
          }
        });
        if (cancelled) fn();
        else unlisten = fn;
      } catch {
        // Вне Tauri webview
      }
    };
    attach();
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, [selectRecording]);

  const rowVirtualizer = useVirtualizer({
    count: recordings.length,
    getScrollElement: () => listRef.current,
    estimateSize: () => 86,
    overscan: 10,
  });

  // Клавиатурная навигация ↑/↓ и J/K по списку встреч
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      const target = e.target as HTMLElement | null;
      if (
        target &&
        (target.tagName === "INPUT" ||
          target.tagName === "TEXTAREA" ||
          target.isContentEditable)
      ) {
        return;
      }
      if (e.metaKey || e.ctrlKey || e.altKey) return;
      if (recordings.length === 0) return;

      if (e.key === "ArrowDown" || e.key === "j") {
        e.preventDefault();
        const cur = recordings.findIndex((r) => r.id === selectedId);
        const next = cur < recordings.length - 1 ? cur + 1 : 0;
        selectRecording(recordings[next].id);
        rowVirtualizer.scrollToIndex(next, { align: "auto" });
      } else if (e.key === "ArrowUp" || e.key === "k") {
        e.preventDefault();
        const cur = recordings.findIndex((r) => r.id === selectedId);
        const prev = cur > 0 ? cur - 1 : recordings.length - 1;
        selectRecording(recordings[prev].id);
        rowVirtualizer.scrollToIndex(prev, { align: "auto" });
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [recordings, rowVirtualizer, selectRecording, selectedId]);

  const activeFiltersCount =
    (categoryFilter ? 1 : 0) + (speakerFilter ? 1 : 0);

  return (
    <section
      aria-label="Список встреч"
      onDragOver={(e) => {
        e.preventDefault();
        setDragging(true);
      }}
      onDragLeave={(e) => {
        if (e.currentTarget === e.target) setDragging(false);
      }}
      onDrop={(e) => {
        e.preventDefault();
        setDragging(false);
      }}
      className="relative flex h-full w-80 shrink-0 flex-col border-r border-separator/70 bg-surface-secondary/35"
    >
      {/* Шапка сайдбара */}
      <div
        data-tauri-drag-region
        className={`flex flex-col gap-2 px-3 pb-2.5 ${isMac ? "pt-9" : "pt-3"}`}
      >
        <div className="flex items-center justify-between px-0.5">
          <div className="flex items-baseline gap-2">
            <h1 className="text-sm font-semibold tracking-tight">Встречи</h1>
            {stats && (
              <span className="text-xs text-muted">
                {recordings.length === stats.total_recordings
                  ? `${stats.total_recordings}`
                  : `${recordings.length} из ${stats.total_recordings}`}
              </span>
            )}
          </div>
          <div className="flex items-center gap-1">
            <Button
              size="icon-sm"
              variant="ghost"
              aria-label="Импортировать аудиофайл"
              className="h-7 w-7 rounded-lg text-muted hover:text-foreground"
              onClick={async () => {
                const imported = await api.pickAndImportAudio();
                if (imported) selectRecording(imported.id);
              }}
            >
              <Plus className="h-3.5 w-3.5" />
            </Button>
            <Button
              size="sm"
              variant={filtersOpen || activeFiltersCount > 0 ? "secondary" : "ghost"}
              className="h-7 gap-1.5 rounded-lg px-2 text-xs"
              onClick={() => setFiltersOpen((v) => !v)}
            >
              <Filter className="h-3.5 w-3.5" />
              Фильтры
              {activeFiltersCount > 0 && (
                <span className="flex h-4 min-w-4 items-center justify-center rounded-full bg-accent px-1 text-[10px] font-semibold text-accent-foreground">
                  {activeFiltersCount}
                </span>
              )}
            </Button>
          </div>
        </div>

        {/* Поиск по SQLite FTS5 */}
        <div className="flex items-center gap-2 rounded-xl bg-surface px-2.5 py-1.5 shadow-xs ring-1 ring-border/50 focus-within:ring-2 focus-within:ring-accent/60">
          <Search className="h-3.5 w-3.5 shrink-0 text-muted" />
          <input
            value={searchQuery}
            onChange={(e) => setSearchQuery(e.target.value)}
            placeholder="Поиск по встречам и тексту…"
            className="w-full bg-transparent text-xs text-foreground outline-none placeholder:text-muted"
          />
          {searchQuery ? (
            <button
              type="button"
              onClick={() => setSearchQuery("")}
              aria-label="Очистить поиск"
              className="text-muted hover:text-foreground"
            >
              <X className="h-3.5 w-3.5" />
            </button>
          ) : (
            <Kbd className="text-[10px]">{isMac ? "⌘K" : "Ctrl+K"}</Kbd>
          )}
        </div>

        {/* Панель фильтров (раскрывается по клику, не загромождает экран) */}
        {filtersOpen && stats && (
          <div className="space-y-2 rounded-xl bg-surface p-2.5 text-xs shadow-sm ring-1 ring-border/50">
            <div>
              <div className="mb-1 text-[11px] font-medium text-muted">
                Категория
              </div>
              <div className="flex flex-wrap gap-1">
                <button
                  type="button"
                  onClick={() => setCategoryFilter(null)}
                  className={`rounded-lg px-2 py-1 transition-colors ${
                    categoryFilter === null
                      ? "bg-accent text-accent-foreground"
                      : "bg-surface-secondary text-muted hover:text-foreground"
                  }`}
                >
                  Все
                </button>
                {stats.categories.map((cat) => (
                  <button
                    key={cat}
                    type="button"
                    onClick={() =>
                      setCategoryFilter(categoryFilter === cat ? null : cat)
                    }
                    className={`rounded-lg px-2 py-1 transition-colors ${
                      categoryFilter === cat
                        ? "bg-accent text-accent-foreground"
                        : "bg-surface-secondary text-muted hover:text-foreground"
                    }`}
                  >
                    {categoryLabel(cat)}
                  </button>
                ))}
              </div>
            </div>

            {stats.speakers.length > 0 && (
              <div>
                <div className="mb-1 text-[11px] font-medium text-muted">
                  Участник
                </div>
                <select
                  value={speakerFilter ?? ""}
                  onChange={(e) => setSpeakerFilter(e.target.value || null)}
                  className="w-full rounded-lg bg-surface-secondary px-2 py-1.5 text-xs text-foreground outline-none"
                >
                  <option value="">Любой участник</option>
                  {stats.speakers.map((s) => (
                    <option key={s} value={s}>
                      {s}
                    </option>
                  ))}
                </select>
              </div>
            )}
          </div>
        )}
      </div>

      {/* Виртуализованный список записей */}
      <div ref={listRef} className="flex-1 overflow-y-auto px-2 pb-3">
        {loading && recordings.length === 0 ? (
          <div className="flex h-40 items-center justify-center">
            <Spinner size="sm" />
          </div>
        ) : recordings.length === 0 ? (
          <div className="px-4 py-12 text-center text-xs text-muted">
            {searchQuery || activeFiltersCount > 0
              ? "Нет встреч по заданным условиям"
              : "Библиотека пока пуста"}
          </div>
        ) : (
          <div
            style={{
              height: `${rowVirtualizer.getTotalSize()}px`,
              position: "relative",
              width: "100%",
            }}
          >
            {rowVirtualizer.getVirtualItems().map((vRow) => {
              const rec = recordings[vRow.index];
              const active = rec.id === selectedId;
              const cat = categoryLabel(rec.category_id);
              return (
                <div
                  key={rec.id}
                  data-index={vRow.index}
                  ref={rowVirtualizer.measureElement}
                  style={{
                    position: "absolute",
                    top: 0,
                    left: 0,
                    width: "100%",
                    transform: `translateY(${vRow.start}px)`,
                  }}
                  className="pb-1"
                >
                  <button
                    type="button"
                    onClick={() => selectRecording(rec.id)}
                    className={`group flex w-full flex-col gap-1 rounded-xl px-3 py-2.5 text-left transition-colors ${
                      active
                        ? "bg-surface text-foreground shadow-xs"
                        : "text-foreground/90 hover:bg-surface/60"
                    }`}
                  >
                    <div className="flex items-start justify-between gap-2">
                      <span
                        className={`line-clamp-1 text-[13px] leading-snug ${
                          active ? "font-semibold" : "font-medium"
                        }`}
                      >
                        {rec.title}
                      </span>
                      <span className="shrink-0 text-[11px] tabular-nums text-muted">
                        {formatShortDuration(rec.duration_s)}
                      </span>
                    </div>

                    <div className="flex items-center justify-between gap-2 text-[11px] text-muted">
                      <span>{formatDateTime(rec.started_at)}</span>
                      <div className="flex items-center gap-1.5">
                        {cat && (
                          <span className="rounded-md bg-surface-secondary px-1.5 py-0.5 text-[10px] text-muted">
                            {cat}
                          </span>
                        )}
                        {rec.has_summary && (
                          <CheckCircle2
                            className="h-3 w-3 text-emerald-500"
                            aria-label="Есть итоги"
                          />
                        )}
                        {rec.has_analysis && (
                          <Sparkles
                            className="h-3 w-3 text-accent"
                            aria-label="Есть анализ"
                          />
                        )}
                      </div>
                    </div>

                    {rec.snippet && (
                      <p
                        className="line-clamp-2 text-[11px] leading-relaxed text-muted"
                        dangerouslySetInnerHTML={{ __html: rec.snippet }}
                      />
                    )}
                  </button>
                </div>
              );
            })}
          </div>
        )}
      </div>

      {/* Аккуратный overlay при перетаскивании файла вместо постоянной пунктирной коробки */}
      {dragging && (
        <div className="pointer-events-none absolute inset-2 z-20 flex flex-col items-center justify-center gap-2 rounded-2xl bg-surface/95 text-center ring-2 ring-accent">
          <Upload className="h-6 w-6 text-accent" />
          <p className="text-xs font-medium">
            Отпустите аудиофайл для импорта и расшифровки
          </p>
        </div>
      )}
    </section>
  );
}
