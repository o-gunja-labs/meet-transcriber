import { useEffect, useMemo, useRef, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Button } from "../../components/ui/button";
import { Checkbox } from "../../components/ui/checkbox";
import { ConfirmDialog } from "../../components/ui/confirm-dialog";
import { Kbd } from "../../components/ui/kbd";
import { SelectField } from "../../components/ui/select";
import { Spinner } from "../../components/ui/spinner";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { useVirtualizer } from "@tanstack/react-virtual";
import {
  CheckCircle2,
  CheckSquare,
  ChevronDown,
  ChevronRight,
  Combine,
  Filter,
  Plus,
  Search,
  Sparkles,
  Trash2,
  Upload,
  X,
} from "lucide-react";
import { api } from "../../lib/ipc";
import {
  categoryLabel,
  formatDateTime,
  formatShortDuration,
} from "../../lib/format";
import { useUiStore, type PeriodFilter } from "../../lib/store";
import type { LibraryStats, RecordingSummary } from "../../lib/types";

interface Props {
  recordings: RecordingSummary[];
  loading: boolean;
  stats: LibraryStats | undefined;
  isMac: boolean;
}

const SIDEBAR_WIDTH_KEY = "meet.sidebar.width";

function loadInitialWidth(): number {
  try {
    const v = Number(localStorage.getItem(SIDEBAR_WIDTH_KEY));
    if (Number.isFinite(v) && v >= 240 && v <= 460) return v;
  } catch {
    // ignore
  }
  return 320;
}

const PERIOD_OPTIONS: { id: PeriodFilter; label: string }[] = [
  { id: "all", label: "Все" },
  { id: "today", label: "Сегодня" },
  { id: "7d", label: "7 дней" },
  { id: "30d", label: "30 дней" },
];

type SidebarRow =
  | { type: "header"; key: string; label: string; count: number }
  | { type: "item"; rec: RecordingSummary };

const MONTH_NAMES = [
  "Январь",
  "Февраль",
  "Март",
  "Апрель",
  "Май",
  "Июнь",
  "Июль",
  "Август",
  "Сентябрь",
  "Октябрь",
  "Ноябрь",
  "Декабрь",
];

function dateSectionFor(iso: string, now: Date): { key: string; label: string } {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) {
    return { key: "other", label: "Без даты" };
  }
  const startToday = new Date(now.getFullYear(), now.getMonth(), now.getDate());
  const startItem = new Date(d.getFullYear(), d.getMonth(), d.getDate());
  const diffDays = Math.round(
    (startToday.getTime() - startItem.getTime()) / 86_400_000,
  );
  if (diffDays <= 0) return { key: "today", label: "Сегодня" };
  if (diffDays === 1) return { key: "yesterday", label: "Вчера" };
  if (diffDays <= 6) return { key: "week", label: "На этой неделе" };
  if (d.getFullYear() === now.getFullYear() && d.getMonth() === now.getMonth()) {
    return { key: "month", label: "В этом месяце" };
  }
  const ym = `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}`;
  const label =
    d.getFullYear() === now.getFullYear()
      ? MONTH_NAMES[d.getMonth()]
      : `${MONTH_NAMES[d.getMonth()]} ${d.getFullYear()}`;
  return { key: ym, label };
}

export function RecordingsSidebar({ recordings, loading, stats, isMac }: Props) {
  const qc = useQueryClient();
  const selectedId = useUiStore((s) => s.selectedId);
  const selectRecording = useUiStore((s) => s.selectRecording);
  const searchQuery = useUiStore((s) => s.searchQuery);
  const setSearchQuery = useUiStore((s) => s.setSearchQuery);
  const categoryFilter = useUiStore((s) => s.categoryFilter);
  const setCategoryFilter = useUiStore((s) => s.setCategoryFilter);
  const groupFilter = useUiStore((s) => s.groupFilter);
  const setGroupFilter = useUiStore((s) => s.setGroupFilter);
  const periodFilter = useUiStore((s) => s.periodFilter);
  const setPeriodFilter = useUiStore((s) => s.setPeriodFilter);
  const speakerFilter = useUiStore((s) => s.speakerFilter);
  const setSpeakerFilter = useUiStore((s) => s.setSpeakerFilter);

  const [filtersOpen, setFiltersOpen] = useState(false);
  const [dragging, setDragging] = useState(false);
  const [sidebarWidth, setSidebarWidth] = useState<number>(loadInitialWidth);
  const [resizing, setResizing] = useState(false);
  const [selectMode, setSelectMode] = useState(false);
  const [checkedIds, setCheckedIds] = useState<string[]>([]);
  const [batchDeleteOpen, setBatchDeleteOpen] = useState(false);
  const [collapsedSections, setCollapsedSections] = useState<Record<string, boolean>>({});
  const listRef = useRef<HTMLDivElement>(null);

  const { data: groups = [] } = useQuery({
    queryKey: ["groups"],
    queryFn: api.listGroups,
    staleTime: 60_000,
  });

  const { data: categories = [] } = useQuery({
    queryKey: ["categories"],
    queryFn: api.listCategories,
    staleTime: 60_000,
  });

  const mergeMut = useMutation({
    mutationFn: (ids: string[]) => api.mergeRecordings(ids),
    onSuccess: (merged) => {
      setSelectMode(false);
      setCheckedIds([]);
      qc.invalidateQueries({ queryKey: ["recordings"] });
      qc.invalidateQueries({ queryKey: ["bootstrap"] });
      selectRecording(merged.id);
    },
  });

  const batchDeleteMut = useMutation({
    mutationFn: async (ids: string[]) => {
      for (const id of ids) {
        await api.deleteRecording(id);
      }
    },
    onSuccess: () => {
      setSelectMode(false);
      setCheckedIds([]);
      qc.invalidateQueries({ queryKey: ["recordings"] });
      qc.invalidateQueries({ queryKey: ["bootstrap"] });
    },
  });

  // Перетаскивание правой границы списка встреч (PaneResizer)
  useEffect(() => {
    if (!resizing) return;
    const onMove = (e: MouseEvent) => {
      // Учитываем ширину левой навигационной полосы AppRail (~56px)
      const next = Math.min(460, Math.max(240, Math.round(e.clientX - 56)));
      setSidebarWidth(next);
    };
    const onUp = () => {
      setResizing(false);
      try {
        localStorage.setItem(SIDEBAR_WIDTH_KEY, String(sidebarWidth));
      } catch {
        // ignore
      }
    };
    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", onUp);
    return () => {
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", onUp);
    };
  }, [resizing, sidebarWidth]);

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

  const rows = useMemo<SidebarRow[]>(() => {
    const now = new Date();
    const groupsMap: { key: string; label: string; items: RecordingSummary[] }[] = [];
    const byKey = new Map<string, { key: string; label: string; items: RecordingSummary[] }>();

    for (const rec of recordings) {
      const sec = dateSectionFor(rec.started_at, now);
      let bucket = byKey.get(sec.key);
      if (!bucket) {
        bucket = { key: sec.key, label: sec.label, items: [] };
        byKey.set(sec.key, bucket);
        groupsMap.push(bucket);
      }
      bucket.items.push(rec);
    }

    const flat: SidebarRow[] = [];
    for (const grp of groupsMap) {
      flat.push({
        type: "header",
        key: grp.key,
        label: grp.label,
        count: grp.items.length,
      });
      if (!collapsedSections[grp.key]) {
        for (const rec of grp.items) {
          flat.push({ type: "item", rec });
        }
      }
    }
    return flat;
  }, [collapsedSections, recordings]);

  const rowVirtualizer = useVirtualizer({
    count: rows.length,
    getScrollElement: () => listRef.current,
    estimateSize: (i) => (rows[i]?.type === "header" ? 30 : 86),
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
        const nextId = recordings[next].id;
        selectRecording(nextId);
        const rowIdx = rows.findIndex((r) => r.type === "item" && r.rec.id === nextId);
        if (rowIdx >= 0) rowVirtualizer.scrollToIndex(rowIdx, { align: "auto" });
      } else if (e.key === "ArrowUp" || e.key === "k") {
        e.preventDefault();
        const cur = recordings.findIndex((r) => r.id === selectedId);
        const prev = cur > 0 ? cur - 1 : recordings.length - 1;
        const prevId = recordings[prev].id;
        selectRecording(prevId);
        const rowIdx = rows.findIndex((r) => r.type === "item" && r.rec.id === prevId);
        if (rowIdx >= 0) rowVirtualizer.scrollToIndex(rowIdx, { align: "auto" });
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [recordings, rows, rowVirtualizer, selectRecording, selectedId]);

  const activeFiltersCount =
    (categoryFilter ? 1 : 0) +
    (groupFilter ? 1 : 0) +
    (periodFilter !== "all" ? 1 : 0) +
    (speakerFilter ? 1 : 0);

  const toggleChecked = (id: string) => {
    setCheckedIds((prev) =>
      prev.includes(id) ? prev.filter((x) => x !== id) : [...prev, id],
    );
  };

  const catLabel = (id: string | null) => {
    if (!id) return null;
    const custom = categories.find((c) => c.id === id);
    return custom ? custom.label : categoryLabel(id);
  };

  const groupLabel = (id: string | null) => {
    if (!id) return null;
    return groups.find((g) => g.id === id)?.name ?? id;
  };

  return (
    <section
      aria-label="Список встреч"
      style={{ width: `${sidebarWidth}px` }}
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
      className="relative flex h-full shrink-0 flex-col border-r border-separator/70 bg-surface-secondary/35"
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
              variant={selectMode ? "secondary" : "ghost"}
              aria-label="Выбрать несколько встреч"
              title="Выбрать несколько встреч для объединения или удаления"
              className="h-7 w-7 rounded-lg text-muted hover:text-foreground"
              onClick={() => {
                setSelectMode((v) => !v);
                setCheckedIds([]);
              }}
            >
              <CheckSquare className="h-3.5 w-3.5" />
            </Button>
            <Button
              size="icon-sm"
              variant="ghost"
              aria-label="Импортировать аудиофайл"
              title="Импортировать аудиофайл"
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
          <div className="space-y-2.5 rounded-xl bg-surface p-2.5 text-xs shadow-sm ring-1 ring-border/50">
            <div>
              <div className="mb-1 text-[11px] font-medium text-muted">
                Период
              </div>
              <div className="flex flex-wrap gap-1">
                {PERIOD_OPTIONS.map((p) => (
                  <button
                    key={p.id}
                    type="button"
                    onClick={() => setPeriodFilter(p.id)}
                    className={`rounded-lg px-2 py-1 transition-colors ${
                      periodFilter === p.id
                        ? "bg-accent text-accent-foreground"
                        : "bg-surface-secondary text-muted hover:text-foreground"
                    }`}
                  >
                    {p.label}
                  </button>
                ))}
              </div>
            </div>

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
                    {catLabel(cat)}
                  </button>
                ))}
              </div>
            </div>

            {groups.length > 0 && (
              <div>
                <div className="mb-1 text-[11px] font-medium text-muted">
                  Группа
                </div>
                <div className="flex flex-wrap gap-1">
                  <button
                    type="button"
                    onClick={() => setGroupFilter(null)}
                    className={`rounded-lg px-2 py-1 transition-colors ${
                      groupFilter === null
                        ? "bg-accent text-accent-foreground"
                        : "bg-surface-secondary text-muted hover:text-foreground"
                    }`}
                  >
                    Все
                  </button>
                  {groups.map((g) => (
                    <button
                      key={g.id}
                      type="button"
                      onClick={() =>
                        setGroupFilter(groupFilter === g.id ? null : g.id)
                      }
                      className={`rounded-lg px-2 py-1 transition-colors ${
                        groupFilter === g.id
                          ? "bg-accent text-accent-foreground"
                          : "bg-surface-secondary text-muted hover:text-foreground"
                      }`}
                    >
                      {g.name}
                    </button>
                  ))}
                </div>
              </div>
            )}

            {stats.speakers.length > 0 && (
              <div>
                <div className="mb-1 text-[11px] font-medium text-muted">
                  Участник
                </div>
                <SelectField
                  compact
                  aria-label="Фильтр по участнику"
                  value={speakerFilter ?? ""}
                  onValueChange={(v) => setSpeakerFilter(v || null)}
                  options={[
                    { value: "", label: "Любой участник" },
                    ...stats.speakers.map((s) => ({ value: s, label: s })),
                  ]}
                  className="w-full"
                />
              </div>
            )}

            {activeFiltersCount > 0 && (
              <button
                type="button"
                onClick={() => {
                  setPeriodFilter("all");
                  setCategoryFilter(null);
                  setGroupFilter(null);
                  setSpeakerFilter(null);
                }}
                className="text-[11px] font-medium text-accent hover:underline"
              >
                Сбросить все фильтры
              </button>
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
              const row = rows[vRow.index];
              if (!row) return null;

              if (row.type === "header") {
                const isCollapsed = Boolean(collapsedSections[row.key]);
                return (
                  <div
                    key={`h-${row.key}`}
                    data-index={vRow.index}
                    ref={rowVirtualizer.measureElement}
                    style={{
                      position: "absolute",
                      top: 0,
                      left: 0,
                      width: "100%",
                      transform: `translateY(${vRow.start}px)`,
                    }}
                    className="pb-1 pt-2 first:pt-0.5"
                  >
                    <button
                      type="button"
                      onClick={() =>
                        setCollapsedSections((prev) => ({
                          ...prev,
                          [row.key]: !prev[row.key],
                        }))
                      }
                      className="flex w-full items-center justify-between rounded-lg px-2 py-1 text-[11px] font-semibold tracking-tight text-muted transition-colors hover:bg-surface/60 hover:text-foreground"
                    >
                      <span className="flex items-center gap-1">
                        {isCollapsed ? (
                          <ChevronRight className="h-3 w-3" />
                        ) : (
                          <ChevronDown className="h-3 w-3" />
                        )}
                        {row.label}
                      </span>
                      <span className="font-mono text-[10px] font-normal tabular-nums text-muted/80">
                        {row.count}
                      </span>
                    </button>
                  </div>
                );
              }

              const rec = row.rec;
              const active = rec.id === selectedId;
              const isChecked = checkedIds.includes(rec.id);
              const cat = catLabel(rec.category_id);
              const grp = groupLabel(rec.group_id);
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
                    onClick={() => {
                      if (selectMode) {
                        toggleChecked(rec.id);
                      } else {
                        selectRecording(rec.id);
                      }
                    }}
                    className={`group relative flex w-full flex-col gap-1 rounded-xl px-3 py-2.5 text-left transition-all ${
                      selectMode && isChecked
                        ? "bg-accent/12 text-foreground ring-1 ring-accent/45"
                        : active
                          ? "bg-surface text-foreground shadow-xs ring-1 ring-border/70"
                          : "text-foreground/90 hover:bg-surface/65"
                    }`}
                  >
                    {active && !selectMode && (
                      <span
                        aria-hidden="true"
                        className="absolute bottom-2.5 left-1 top-2.5 w-[2.5px] rounded-full bg-accent"
                      />
                    )}
                    <div className="flex items-start justify-between gap-2">
                      <div className="flex min-w-0 items-center gap-2">
                        {selectMode && (
                          <span
                            onClick={(e) => e.stopPropagation()}
                            className="flex shrink-0 items-center"
                          >
                            <Checkbox
                              checked={isChecked}
                              onCheckedChange={() => toggleChecked(rec.id)}
                            />
                          </span>
                        )}
                        <span
                          className={`line-clamp-1 text-[13px] leading-snug ${
                            active ? "font-semibold" : "font-medium"
                          }`}
                        >
                          {rec.title}
                        </span>
                      </div>
                      <span className="shrink-0 text-[11px] tabular-nums text-muted">
                        {formatShortDuration(rec.duration_s)}
                      </span>
                    </div>

                    <div className="flex items-center justify-between gap-2 text-[11px] text-muted">
                      <span>{formatDateTime(rec.started_at)}</span>
                      <div className="flex items-center gap-1.5">
                        {grp && (
                          <span className="rounded-md bg-accent/10 px-1.5 py-0.5 text-[10px] text-accent">
                            {grp}
                          </span>
                        )}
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

      {/* Нижняя панель массовых действий (Объединить / Удалить) */}
      {selectMode && (
        <div className="flex items-center justify-between gap-1.5 border-t border-separator/70 bg-surface px-3 py-2 text-xs">
          <span className="text-[11px] text-muted">
            Выбрано: {checkedIds.length}
          </span>
          <div className="flex items-center gap-1">
            <Button
              size="sm"
              variant="default"
              disabled={checkedIds.length < 2 || mergeMut.isPending}
              className="h-7 gap-1 rounded-lg px-2 text-[11px]"
              onClick={() => mergeMut.mutate(checkedIds)}
            >
              <Combine className="h-3 w-3" />
              {mergeMut.isPending ? "Склеиваю…" : "Объединить"}
            </Button>
            <Button
              size="icon-sm"
              variant="ghost"
              aria-label="Удалить выбранные"
              disabled={checkedIds.length === 0 || batchDeleteMut.isPending}
              className="h-7 w-7 rounded-lg text-muted hover:text-danger"
              onClick={() => setBatchDeleteOpen(true)}
            >
              <Trash2 className="h-3.5 w-3.5" />
            </Button>
          </div>
        </div>
      )}

      <ConfirmDialog
        open={batchDeleteOpen}
        onOpenChange={setBatchDeleteOpen}
        title={`Удалить выбранные встречи (${checkedIds.length})?`}
        description="Все выбранные встречи, их аудиодорожки и расшифровки будут удалены с диска без возможности восстановления."
        confirmLabel={`Удалить (${checkedIds.length})`}
        destructive
        pending={batchDeleteMut.isPending}
        onConfirm={() => batchDeleteMut.mutate(checkedIds)}
      />

      {/* Аккуратный overlay при перетаскивании файла вместо постоянной пунктирной коробки */}
      {dragging && (
        <div className="pointer-events-none absolute inset-2 z-20 flex flex-col items-center justify-center gap-2 rounded-2xl bg-surface/95 text-center ring-2 ring-accent">
          <Upload className="h-6 w-6 text-accent" />
          <p className="text-xs font-medium">
            Отпустите аудиофайл для импорта и расшифровки
          </p>
        </div>
      )}

      {/* Ручка изменения ширины панели списка (PaneResizer) */}
      <div
        role="separator"
        aria-orientation="vertical"
        aria-label="Изменить ширину списка встреч"
        onMouseDown={(e) => {
          e.preventDefault();
          setResizing(true);
        }}
        className={`absolute right-0 top-0 z-10 h-full w-1.5 cursor-col-resize transition-colors ${
          resizing ? "bg-accent/60" : "hover:bg-accent/35"
        }`}
      />
    </section>
  );
}
