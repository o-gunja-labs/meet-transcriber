import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import {
  BookOpen,
  Check,
  CheckCircle2,
  CheckSquare,
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  ChevronsDownUp,
  ChevronsUpDown,
  Combine,
  Filter,
  FolderInput,
  FolderOpen,
  MoreHorizontal,
  Pencil,
  Plus,
  Search,
  Sparkles,
  Tag,
  Trash2,
  Upload,
  X,
} from "lucide-react";
import { Button } from "../../components/ui/button";
import { MeetRingMark } from "../../components/MeetRingMark";
import { RecordingElapsed } from "../../components/RecordingLiveTelemetry";
import { SafeSnippet } from "../../components/SafeSnippet";
import { Checkbox } from "../../components/ui/checkbox";
import { ConfirmDialog } from "../../components/ui/confirm-dialog";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "../../components/ui/dropdown-menu";
import { Kbd } from "../../components/ui/kbd";
import { SelectField } from "../../components/ui/select";
import { Tooltip, TooltipContent, TooltipTrigger } from "../../components/ui/tooltip";
import {
  CATEGORY_LABELS,
  categoryLabel,
  formatDateTime,
  formatShortDuration,
  speakerBadgeClass,
} from "../../lib/format";
import { trackActivity } from "../../lib/activityStore";
import { api } from "../../lib/ipc";
import { useJobsStore } from "../../lib/jobsStore";
import { useRecordingStore } from "../../lib/recordingStore";
import { getRecordingBadge, recordingBadgeClass } from "../../lib/recordingStatus";
import {
  ACTIVE_RECORDING_ID,
  NO_GROUP_FILTER,
  useUiStore,
  type DurationFilter,
  type HasFilter,
  type PeriodFilter,
} from "../../lib/store";
import type { GroupDef, LibraryStats, RecordingSummary } from "../../lib/types";
import { GroupDialog } from "./GroupDialog";
import { MergeRecordingsDialog } from "./MergeRecordingsDialog";

interface Props {
  recordings: RecordingSummary[];
  allRecordings: RecordingSummary[];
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

const HAS_OPTIONS: { id: HasFilter; label: string }[] = [
  { id: "summary", label: "Итоги" },
  { id: "analysis", label: "Анализ" },
  { id: "transcript", label: "Расшифровка" },
  { id: "no_transcript", label: "Без текста" },
  { id: "kb", label: "В базе знаний" },
];

const DURATION_OPTIONS: { id: DurationFilter; label: string }[] = [
  { id: "all", label: "Любая" },
  { id: "short", label: "До 5 мин" },
  { id: "medium", label: "5–30 мин" },
  { id: "long", label: "От 30 мин" },
];

type SidebarRow =
  | { type: "header"; key: string; label: string; count: number; itemIds: string[] }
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

function makeGroupId(name: string, existing: GroupDef[]): string {
  const base =
    name
      .toLowerCase()
      .replace(/[^a-zа-яё0-9]+/gi, "_")
      .replace(/^_+|_+$/g, "")
      .slice(0, 24) || "group";
  let candidate = `${base}_${Date.now().toString(36).slice(-4)}`;
  while (existing.some((g) => g.id === candidate)) {
    candidate = `${base}_${Math.random().toString(36).slice(2, 6)}`;
  }
  return candidate;
}

export function RecordingsSidebar({
  recordings,
  allRecordings,
  loading,
  stats,
  isMac,
}: Props) {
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
  const hasFilter = useUiStore((s) => s.hasFilter);
  const setHasFilter = useUiStore((s) => s.setHasFilter);
  const durationFilter = useUiStore((s) => s.durationFilter);
  const setDurationFilter = useUiStore((s) => s.setDurationFilter);
  const speakerFilter = useUiStore((s) => s.speakerFilter);
  const setSpeakerFilter = useUiStore((s) => s.setSpeakerFilter);
  const resetFilters = useUiStore((s) => s.resetFilters);
  const commandPaletteOpen = useUiStore((s) => s.commandPaletteOpen);
  const showToast = useUiStore((s) => s.showToast);

  const jobs = useJobsStore((s) => s.jobs);
  const activeRecording = useRecordingStore((s) => s.recording);

  const [filtersOpen, setFiltersOpen] = useState(false);
  const [searchDraft, setSearchDraft] = useState(searchQuery);
  const [dragging, setDragging] = useState(false);

  useEffect(() => {
    setSearchDraft(searchQuery);
  }, [searchQuery]);

  useEffect(() => {
    const t = window.setTimeout(() => {
      if (searchDraft !== searchQuery) setSearchQuery(searchDraft);
    }, 150);
    return () => window.clearTimeout(t);
  }, [searchDraft, searchQuery, setSearchQuery]);
  const [sidebarWidth, setSidebarWidth] = useState<number>(loadInitialWidth);
  const [resizing, setResizing] = useState(false);
  const [selectMode, setSelectMode] = useState(false);
  const [checkedIds, setCheckedIds] = useState<string[]>([]);
  const [mergeDialogOpen, setMergeDialogOpen] = useState(false);
  const [batchDeleteOpen, setBatchDeleteOpen] = useState(false);
  const [deleteTarget, setDeleteTarget] = useState<RecordingSummary | null>(null);
  const [menuOpenId, setMenuOpenId] = useState<string | null>(null);
  const [menuSubMode, setMenuSubMode] = useState<"main" | "category" | "group">("main");
  const [renamingId, setRenamingId] = useState<string | null>(null);
  const [renameDraft, setRenameDraft] = useState("");
  const [collapsedSections, setCollapsedSections] = useState<Record<string, boolean>>({});
  const [groupDialog, setGroupDialog] = useState<
    { mode: "create" } | { mode: "edit"; group: GroupDef } | null
  >(null);
  const [deleteGroupTarget, setDeleteGroupTarget] = useState<GroupDef | null>(null);
  const [groupMenuOpenId, setGroupMenuOpenId] = useState<string | null>(null);

  const sidebarRef = useRef<HTMLElement>(null);
  const sidebarWidthRef = useRef(sidebarWidth);
  sidebarWidthRef.current = sidebarWidth;
  const listRef = useRef<HTMLDivElement>(null);
  const renameInputRef = useRef<HTMLInputElement>(null);
  const renameCancelledRef = useRef(false);
  const focusRenameRef = useRef(false);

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

  const saveGroupsMut = useMutation({
    mutationFn: (next: GroupDef[]) => api.saveGroups(next),
    onSuccess: (_data, next) => {
      qc.setQueryData(["groups"], next);
      qc.invalidateQueries({ queryKey: ["groups"] });
      qc.invalidateQueries({ queryKey: ["recordings"] });
    },
    onError: (err) => {
      showToast(`Не удалось сохранить группы: ${String(err)}`, "error");
    },
  });

  const mergeMut = useMutation({
    mutationFn: (p: { ids: string[]; title: string; keepOriginals: boolean }) =>
      trackActivity(
        { id: "merge-recordings", label: "Объединяю встречи", detail: p.title },
        () => api.mergeRecordings(p.ids, p.title, p.keepOriginals),
      ),
    onSuccess: (merged) => {
      setMergeDialogOpen(false);
      setSelectMode(false);
      setCheckedIds([]);
      qc.invalidateQueries({ queryKey: ["recordings"] });
      qc.invalidateQueries({ queryKey: ["bootstrap"] });
      selectRecording(merged.id);
      showToast("Встречи объединены", "success");
    },
    onError: (err) => {
      showToast(`Не удалось объединить встречи: ${String(err)}`, "error");
    },
  });

  const batchDeleteMut = useMutation({
    mutationFn: async (ids: string[]) => {
      for (const id of ids) {
        await api.deleteRecording(id);
      }
      return ids;
    },
    onSuccess: (deletedIds) => {
      setSelectMode(false);
      setCheckedIds([]);
      if (selectedId && deletedIds.includes(selectedId)) {
        selectRecording(null);
      }
      qc.invalidateQueries({ queryKey: ["recordings"] });
      qc.invalidateQueries({ queryKey: ["recordings-for-voices"] });
      qc.invalidateQueries({ queryKey: ["action-items"] });
      qc.invalidateQueries({ queryKey: ["bootstrap"] });
      showToast(`Удалено встреч: ${deletedIds.length}`, "success");
    },
    onError: (err) => {
      showToast(`Ошибка при удалении: ${String(err)}`, "error");
    },
  });

  const batchGroupMut = useMutation({
    mutationFn: async ({ ids, groupId }: { ids: string[]; groupId: string | null }) => {
      for (const id of ids) {
        await api.setRecordingGroup(id, groupId);
      }
      return ids.length;
    },
    onSuccess: (count) => {
      setSelectMode(false);
      setCheckedIds([]);
      qc.invalidateQueries({ queryKey: ["recordings"] });
      qc.invalidateQueries({ queryKey: ["action-items"] });
      showToast(`Обновлена группа для встреч: ${count}`, "success");
    },
    onError: (err) => {
      showToast(`Не удалось сменить группу: ${String(err)}`, "error");
    },
  });

  const batchExportKbMut = useMutation({
    mutationFn: async (ids: string[]) => {
      let ok = 0;
      for (const id of ids) {
        await api.exportToKb(id, false);
        ok++;
      }
      return ok;
    },
    onSuccess: (count) => {
      setSelectMode(false);
      setCheckedIds([]);
      qc.invalidateQueries({ queryKey: ["recordings"] });
      showToast(`Выгружено в базу знаний: ${count}`, "success");
    },
    onError: (err) => {
      showToast(`Ошибка выгрузки в базу знаний: ${String(err)}`, "error");
    },
  });

  const renameMut = useMutation({
    mutationFn: ({ id, title }: { id: string; title: string }) =>
      api.renameRecording(id, title),
    onSuccess: (_data, vars) => {
      qc.invalidateQueries({ queryKey: ["recordings"] });
      qc.invalidateQueries({ queryKey: ["recording-detail", vars.id] });
      qc.invalidateQueries({ queryKey: ["bootstrap"] });
    },
    onError: (err) => {
      showToast(`Не удалось переименовать: ${String(err)}`, "error");
    },
  });

  const setCategoryMut = useMutation({
    mutationFn: ({ id, categoryId }: { id: string; categoryId: string | null }) =>
      api.setRecordingCategory(id, categoryId),
    onSuccess: (_data, vars) => {
      qc.invalidateQueries({ queryKey: ["recordings"] });
      qc.invalidateQueries({ queryKey: ["recording-detail", vars.id] });
      qc.invalidateQueries({ queryKey: ["bootstrap"] });
    },
    onError: (err) => {
      showToast(`Не удалось обновить категорию: ${String(err)}`, "error");
    },
  });

  const setGroupMut = useMutation({
    mutationFn: ({ id, groupId }: { id: string; groupId: string | null }) =>
      api.setRecordingGroup(id, groupId),
    onSuccess: (_data, vars) => {
      qc.invalidateQueries({ queryKey: ["recordings"] });
      qc.invalidateQueries({ queryKey: ["recording-detail", vars.id] });
      qc.invalidateQueries({ queryKey: ["bootstrap"] });
    },
    onError: (err) => {
      showToast(`Не удалось переместить в группу: ${String(err)}`, "error");
    },
  });

  const exportKbMut = useMutation({
    mutationFn: (id: string) => api.exportToKb(id, false),
    onSuccess: (res, id) => {
      qc.invalidateQueries({ queryKey: ["recordings"] });
      qc.invalidateQueries({ queryKey: ["recording-detail", id] });
      const written = res?.written_files?.length ?? 0;
      showToast(
        written > 0 ? "Выгружено в базу знаний" : "База знаний уже актуальна",
        "success",
      );
    },
    onError: (err) => {
      showToast(`Не удалось выгрузить в базу знаний: ${String(err)}`, "error");
    },
  });

  const deleteOneMut = useMutation({
    mutationFn: (id: string) => api.deleteRecording(id),
    onSuccess: (_data, id) => {
      if (selectedId === id) {
        selectRecording(null);
      }
      setDeleteTarget(null);
      qc.invalidateQueries({ queryKey: ["recordings"] });
      qc.invalidateQueries({ queryKey: ["recording-detail", id] });
      qc.invalidateQueries({ queryKey: ["bootstrap"] });
      showToast("Встреча удалена", "success");
    },
    onError: (err) => {
      showToast(`Не удалось удалить встречу: ${String(err)}`, "error");
    },
  });

  const categoryOptions = useMemo(() => {
    if (categories.length > 0) {
      return categories.map((c) => ({ id: c.id, label: c.label }));
    }
    return Object.entries(CATEGORY_LABELS).map(([id, label]) => ({ id, label }));
  }, [categories]);

  const groupCounts = useMemo(() => {
    const counts = new Map<string, number>();
    let withoutGroup = 0;
    for (const r of allRecordings) {
      if (r.group_id) {
        counts.set(r.group_id, (counts.get(r.group_id) ?? 0) + 1);
      } else {
        withoutGroup += 1;
      }
    }
    return { counts, withoutGroup, total: allRecordings.length };
  }, [allRecordings]);

  useEffect(() => {
    if (!renamingId) return;
    const raf = requestAnimationFrame(() => {
      renameInputRef.current?.focus();
      renameInputRef.current?.select();
    });
    return () => cancelAnimationFrame(raf);
  }, [renamingId]);

  const startRename = (rec: RecordingSummary) => {
    focusRenameRef.current = true;
    renameCancelledRef.current = false;
    setRenamingId(rec.id);
    setRenameDraft(rec.title);
    setMenuOpenId(null);
    setMenuSubMode("main");
  };

  const commitRename = (rec: RecordingSummary) => {
    if (renamingId !== rec.id) return;
    if (renameCancelledRef.current) {
      renameCancelledRef.current = false;
      setRenamingId(null);
      return;
    }
    const trimmed = renameDraft.trim();
    setRenamingId(null);
    if (trimmed && trimmed !== rec.title) {
      renameMut.mutate({ id: rec.id, title: trimmed });
    }
  };

  // Перетаскивание правой границы списка встреч без 60 Гц ререндеров списка
  useEffect(() => {
    if (!resizing) return;
    const onMove = (e: MouseEvent) => {
      const left = sidebarRef.current?.getBoundingClientRect().left ?? 58;
      const next = Math.min(460, Math.max(240, Math.round(e.clientX - left)));
      sidebarWidthRef.current = next;
      if (sidebarRef.current) {
        sidebarRef.current.style.width = `${next}px`;
      }
    };
    const onUp = () => {
      setResizing(false);
      setSidebarWidth(sidebarWidthRef.current);
      try {
        localStorage.setItem(SIDEBAR_WIDTH_KEY, String(sidebarWidthRef.current));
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
  }, [resizing]);

  // Нативный Drag & Drop аудио- и видеофайлов из Finder / Проводника (Tauri 2)
  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let cancelled = false;
    const supported = /\.(opus|wav|mp3|m4a|ogg|flac|webm|mp4|mov|mkv)$/i;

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
                const imported = await trackActivity(
                  { id: `import-${p}`, label: "Импортирую аудиофайл" },
                  () => api.importAudioFile(p, true),
                );
                selectRecording(imported.id);
              } catch (err) {
                showToast(`Не удалось импортировать файл: ${String(err)}`, "error");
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
  }, [selectRecording, showToast]);

  const { rows, sectionKeys } = useMemo(() => {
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
        itemIds: grp.items.map((i) => i.id),
      });
      if (!collapsedSections[grp.key]) {
        for (const rec of grp.items) {
          flat.push({ type: "item", rec });
        }
      }
    }
    return { rows: flat, sectionKeys: groupsMap.map((g) => g.key) };
  }, [collapsedSections, recordings]);

  const scrollToRecording = useCallback((id: string) => {
    const container = listRef.current;
    if (!container) return;
    const escaped =
      typeof CSS !== "undefined" && typeof CSS.escape === "function"
        ? CSS.escape(id)
        : id.replace(/"/g, '\\"');
    const el = container.querySelector<HTMLElement>(`[data-rec-id="${escaped}"]`);
    el?.scrollIntoView({ block: "nearest" });
  }, []);

  const anyOverlayOpen =
    commandPaletteOpen ||
    mergeDialogOpen ||
    groupDialog !== null ||
    deleteGroupTarget !== null ||
    deleteTarget !== null ||
    batchDeleteOpen ||
    menuOpenId !== null ||
    groupMenuOpenId !== null;

  // Клавиатурная навигация ↑/↓ и J/K по списку встреч, Esc для выхода из выбора
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape" && selectMode && !anyOverlayOpen) {
        e.preventDefault();
        setSelectMode(false);
        setCheckedIds([]);
        return;
      }

      if (anyOverlayOpen || renamingId) return;
      const target = e.target as HTMLElement | null;
      if (
        target &&
        (target.tagName === "INPUT" ||
          target.tagName === "TEXTAREA" ||
          target.isContentEditable ||
          target.closest('[role="dialog"]'))
      ) {
        return;
      }
      if (e.metaKey || e.ctrlKey || e.altKey) return;
      if (recordings.length === 0) return;

      // Стрелки переключают встречи только когда фокус внутри самого сайдбара (J/K принадлежат плееру!)
      const inSidebar =
        e.target instanceof Node && Boolean(sidebarRef.current?.contains(e.target));
      if (!inSidebar) return;

      if (e.key === "ArrowDown") {
        e.preventDefault();
        const cur = recordings.findIndex((r) => r.id === selectedId);
        const next = cur < recordings.length - 1 ? cur + 1 : 0;
        const nextId = recordings[next].id;
        selectRecording(nextId);
        scrollToRecording(nextId);
      } else if (e.key === "ArrowUp") {
        e.preventDefault();
        const cur = recordings.findIndex((r) => r.id === selectedId);
        const prev = cur > 0 ? cur - 1 : recordings.length - 1;
        const prevId = recordings[prev].id;
        selectRecording(prevId);
        scrollToRecording(prevId);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [
    anyOverlayOpen,
    recordings,
    renamingId,
    scrollToRecording,
    selectMode,
    selectRecording,
    selectedId,
  ]);

  const activeFiltersCount =
    (categoryFilter ? 1 : 0) +
    (groupFilter ? 1 : 0) +
    (periodFilter !== "all" ? 1 : 0) +
    (hasFilter ? 1 : 0) +
    (durationFilter !== "all" ? 1 : 0) +
    (speakerFilter ? 1 : 0);

  const toggleChecked = (id: string) => {
    setCheckedIds((prev) =>
      prev.includes(id) ? prev.filter((x) => x !== id) : [...prev, id],
    );
  };

  const toggleSectionChecked = (ids: string[]) => {
    setCheckedIds((prev) => {
      const allSelected = ids.every((id) => prev.includes(id));
      if (allSelected) {
        const drop = new Set(ids);
        return prev.filter((id) => !drop.has(id));
      }
      const next = new Set(prev);
      ids.forEach((id) => next.add(id));
      return [...next];
    });
  };

  const collapseAll = () => {
    const next: Record<string, boolean> = {};
    for (const key of sectionKeys) next[key] = true;
    setCollapsedSections(next);
  };

  const expandAll = () => {
    setCollapsedSections({});
  };

  const allCollapsed =
    sectionKeys.length > 0 && sectionKeys.every((k) => Boolean(collapsedSections[k]));

  const checkedSet = useMemo(() => new Set(checkedIds), [checkedIds]);
  const categoryMap = useMemo(() => {
    const m = new Map<string, string>();
    for (const c of categories) m.set(c.id, c.label);
    return m;
  }, [categories]);
  const groupMap = useMemo(() => {
    const m = new Map<string, GroupDef>();
    for (const g of groups) m.set(g.id, g);
    return m;
  }, [groups]);

  const catLabel = (id: string | null) => {
    if (!id) return null;
    return categoryMap.get(id) ?? categoryLabel(id);
  };

  const groupObj = (id: string | null) => {
    if (!id) return null;
    return groupMap.get(id) ?? null;
  };

  const handleSaveGroupDialog = (name: string, color: string) => {
    if (!groupDialog) return;
    if (groupDialog.mode === "create") {
      const newGroup: GroupDef = {
        id: makeGroupId(name, groups),
        name,
        color,
      };
      saveGroupsMut.mutate([...groups, newGroup], {
        onSuccess: () => {
          setGroupDialog(null);
          showToast(`Группа «${name}» создана`, "success");
        },
      });
    } else {
      const targetId = groupDialog.group.id;
      const next = groups.map((g) =>
        g.id === targetId ? { ...g, name, color } : g,
      );
      saveGroupsMut.mutate(next, {
        onSuccess: () => {
          setGroupDialog(null);
          showToast(`Группа «${name}» обновлена`, "success");
        },
      });
    }
  };

  const handleDeleteGroup = async (grp: GroupDef) => {
    const next = groups.filter((g) => g.id !== grp.id);
    if (groupFilter === grp.id) {
      setGroupFilter(null);
    }
    const affected = allRecordings.filter((r) => r.group_id === grp.id);
    for (const r of affected) {
      await api.setRecordingGroup(r.id, null).catch(() => {});
    }
    saveGroupsMut.mutate(next, {
      onSuccess: () => {
        setDeleteGroupTarget(null);
        showToast(`Группа «${grp.name}» удалена`, "success");
      },
    });
  };

  const activeChips: { key: string; label: string; onRemove: () => void }[] = [];
  if (periodFilter !== "all") {
    const p = PERIOD_OPTIONS.find((x) => x.id === periodFilter);
    if (p) {
      activeChips.push({
        key: "period",
        label: p.label,
        onRemove: () => setPeriodFilter("all"),
      });
    }
  }
  if (hasFilter) {
    const h = HAS_OPTIONS.find((x) => x.id === hasFilter);
    if (h) {
      activeChips.push({
        key: "has",
        label: h.label,
        onRemove: () => setHasFilter(null),
      });
    }
  }
  if (durationFilter !== "all") {
    const d = DURATION_OPTIONS.find((x) => x.id === durationFilter);
    if (d) {
      activeChips.push({
        key: "duration",
        label: d.label,
        onRemove: () => setDurationFilter("all"),
      });
    }
  }
  if (categoryFilter) {
    activeChips.push({
      key: "category",
      label: catLabel(categoryFilter) ?? categoryFilter,
      onRemove: () => setCategoryFilter(null),
    });
  }
  if (speakerFilter) {
    activeChips.push({
      key: "speaker",
      label: speakerFilter,
      onRemove: () => setSpeakerFilter(null),
    });
  }

  return (
    <section
      ref={sidebarRef}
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
            <h1 className="text-sm font-semibold tracking-tight">
              <Tooltip>
                <TooltipTrigger asChild>
                  <button
                    type="button"
                    onClick={() => selectRecording(null)}
                    className="rounded text-left transition-colors hover:text-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent/60"
                  >
                    Встречи
                  </button>
                </TooltipTrigger>
                <TooltipContent side="bottom">Вернуться на главную</TooltipContent>
              </Tooltip>
            </h1>
            {stats && (
              <span className="font-mono text-[11px] tabular-nums text-muted">
                {recordings.length === stats.total_recordings
                  ? `${stats.total_recordings}`
                  : `${recordings.length} из ${stats.total_recordings}`}
              </span>
            )}
          </div>
          <div className="flex items-center gap-1">
            <Tooltip>
              <TooltipTrigger asChild>
                <Button
                  size="icon-sm"
                  variant={selectMode ? "secondary" : "ghost"}
                  aria-label="Выбрать несколько встреч"
                  className="h-7 w-7 rounded-lg text-muted hover:text-foreground"
                  onClick={() => {
                    setSelectMode((v) => !v);
                    setCheckedIds([]);
                  }}
                >
                  <CheckSquare className="h-3.5 w-3.5" />
                </Button>
              </TooltipTrigger>
              <TooltipContent side="bottom">
                {selectMode
                  ? "Выйти из режима выбора (Esc)"
                  : "Выбрать встречи для объединения или удаления"}
              </TooltipContent>
            </Tooltip>

            <Tooltip>
              <TooltipTrigger asChild>
                <Button
                  size="icon-sm"
                  variant="ghost"
                  aria-label="Импортировать аудиофайл"
                  className="h-7 w-7 rounded-lg text-muted hover:text-foreground"
                  onClick={async () => {
                    try {
                      const imported = await trackActivity(
                        { id: "import-audio", label: "Импортирую аудиофайл" },
                        () => api.pickAndImportAudio(),
                      );
                      if (imported) selectRecording(imported.id);
                    } catch (err) {
                      showToast(`Не удалось импортировать файл: ${String(err)}`, "error");
                    }
                  }}
                >
                  <Plus className="h-3.5 w-3.5" />
                </Button>
              </TooltipTrigger>
              <TooltipContent side="bottom">Импортировать аудиофайл</TooltipContent>
            </Tooltip>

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
            value={searchDraft}
            onChange={(e) => setSearchDraft(e.target.value)}
            placeholder="Поиск по встречам и тексту…"
            className="w-full bg-transparent text-xs text-foreground outline-none placeholder:text-muted"
          />
          {searchDraft ? (
            <button
              type="button"
              onClick={() => {
                setSearchDraft("");
                setSearchQuery("");
              }}
              aria-label="Очистить поиск"
              className="text-muted hover:text-foreground"
            >
              <X className="h-3.5 w-3.5" />
            </button>
          ) : (
            <Kbd className="text-[10px]">{isMac ? "⌘K" : "Ctrl+K"}</Kbd>
          )}
        </div>

        {/* Быстрый фильтр и управление группами */}
        <div className="flex items-center gap-1">
          <div
            role="tablist"
            aria-label="Группы встреч"
            onWheel={(e) => {
              if (Math.abs(e.deltaY) > Math.abs(e.deltaX)) {
                e.currentTarget.scrollLeft += e.deltaY;
              }
            }}
            style={{
              maskImage:
                "linear-gradient(to right, black 0%, black calc(100% - 14px), transparent 100%)",
              WebkitMaskImage:
                "linear-gradient(to right, black 0%, black calc(100% - 14px), transparent 100%)",
            }}
            className="flex min-w-0 flex-1 items-center gap-1 overflow-x-auto pb-0.5 pr-3 [scrollbar-width:none] [&::-webkit-scrollbar]:hidden"
          >
            <button
              type="button"
              role="tab"
              aria-selected={groupFilter === null}
              onClick={() => setGroupFilter(null)}
              className={`flex shrink-0 items-center gap-1 rounded-lg px-2 py-1 text-[11px] font-medium transition-colors ${
                groupFilter === null
                  ? "bg-accent text-accent-foreground shadow-2xs"
                  : "bg-surface text-muted ring-1 ring-border/50 hover:bg-surface-secondary hover:text-foreground"
              }`}
            >
              <span>Все</span>
              {groupCounts.total > 0 && (
                <span
                  className={`font-mono text-[10px] tabular-nums ${
                    groupFilter === null ? "opacity-80" : "text-muted/75"
                  }`}
                >
                  {groupCounts.total}
                </span>
              )}
            </button>

            {groups.map((g) => {
              const isSelected = groupFilter === g.id;
              const count = groupCounts.counts.get(g.id) ?? 0;
              return (
                <DropdownMenu
                  key={g.id}
                  open={groupMenuOpenId === g.id}
                  onOpenChange={(open) => {
                    // Меню группы открываем только по ПКМ (onContextMenu); обычный клик фильтрует список
                    if (!open) setGroupMenuOpenId(null);
                  }}
                >
                  <DropdownMenuTrigger asChild>
                    <button
                      type="button"
                      role="tab"
                      aria-selected={isSelected}
                      onPointerDown={(e) => {
                        if (e.button === 0) e.preventDefault();
                      }}
                      onClick={(e) => {
                        e.preventDefault();
                        setGroupFilter(isSelected ? null : g.id);
                      }}
                      onKeyDown={(e) => {
                        if (e.key === "Enter" || e.key === " ") {
                          e.preventDefault();
                          setGroupFilter(isSelected ? null : g.id);
                        }
                      }}
                      onContextMenu={(e) => {
                        e.preventDefault();
                        setGroupMenuOpenId(g.id);
                      }}
                      className={`flex shrink-0 items-center gap-1.5 rounded-lg px-2 py-1 text-[11px] font-medium transition-colors ${
                        isSelected
                          ? "bg-accent text-accent-foreground shadow-2xs"
                          : "bg-surface text-muted ring-1 ring-border/50 hover:bg-surface-secondary hover:text-foreground"
                      }`}
                    >
                      {g.color && (
                        <span
                          aria-hidden="true"
                          className="h-1.5 w-1.5 shrink-0 rounded-full"
                          style={{
                            backgroundColor: isSelected ? "currentColor" : g.color,
                          }}
                        />
                      )}
                      <span className="max-w-[110px] truncate">{g.name}</span>
                      <span
                        className={`font-mono text-[10px] tabular-nums ${
                          isSelected ? "opacity-80" : "text-muted/75"
                        }`}
                      >
                        {count}
                      </span>
                    </button>
                  </DropdownMenuTrigger>
                  <DropdownMenuContent align="start" className="w-44">
                    <DropdownMenuLabel className="truncate">{g.name}</DropdownMenuLabel>
                    <DropdownMenuItem
                      onSelect={() => setGroupDialog({ mode: "edit", group: g })}
                    >
                      <Pencil className="h-3.5 w-3.5 text-muted" />
                      Изменить…
                    </DropdownMenuItem>
                    <DropdownMenuSeparator />
                    <DropdownMenuItem
                      destructive
                      onSelect={() => setDeleteGroupTarget(g)}
                    >
                      <Trash2 className="h-3.5 w-3.5" />
                      Удалить группу…
                    </DropdownMenuItem>
                  </DropdownMenuContent>
                </DropdownMenu>
              );
            })}

            {(groupCounts.withoutGroup > 0 || groupFilter === NO_GROUP_FILTER) &&
              groups.length > 0 && (
                <button
                  type="button"
                  role="tab"
                  aria-selected={groupFilter === NO_GROUP_FILTER}
                  onClick={() =>
                    setGroupFilter(
                      groupFilter === NO_GROUP_FILTER ? null : NO_GROUP_FILTER,
                    )
                  }
                  className={`flex shrink-0 items-center gap-1 rounded-lg px-2 py-1 text-[11px] font-medium transition-colors ${
                    groupFilter === NO_GROUP_FILTER
                      ? "bg-accent text-accent-foreground shadow-2xs"
                      : "bg-surface text-muted ring-1 ring-border/50 hover:bg-surface-secondary hover:text-foreground"
                  }`}
                >
                  <span>Без группы</span>
                  <span
                    className={`font-mono text-[10px] tabular-nums ${
                      groupFilter === NO_GROUP_FILTER ? "opacity-80" : "text-muted/75"
                    }`}
                  >
                    {groupCounts.withoutGroup}
                  </span>
                </button>
              )}
          </div>

          <Tooltip>
            <TooltipTrigger asChild>
              <Button
                size="icon-sm"
                variant="ghost"
                aria-label="Новая группа"
                onClick={() => setGroupDialog({ mode: "create" })}
                className="h-6 w-6 shrink-0 rounded-lg text-muted hover:text-foreground"
              >
                <Plus className="h-3 w-3" />
              </Button>
            </TooltipTrigger>
            <TooltipContent side="bottom">Создать группу (ПКМ по группе для правки)</TooltipContent>
          </Tooltip>
        </div>

        {/* Активные чипы фильтров */}
        {activeChips.length > 0 && (
          <div className="flex flex-wrap items-center gap-1 pt-0.5">
            {activeChips.map((chip) => (
              <span
                key={chip.key}
                className="inline-flex items-center gap-1 rounded-md bg-accent/12 px-2 py-0.5 text-[10.5px] font-medium text-accent"
              >
                <span className="max-w-[120px] truncate">{chip.label}</span>
                <button
                  type="button"
                  onClick={chip.onRemove}
                  aria-label={`Снять фильтр «${chip.label}»`}
                  className="rounded hover:bg-accent/20"
                >
                  <X className="h-2.5 w-2.5" />
                </button>
              </span>
            ))}
            <button
              type="button"
              onClick={resetFilters}
              className="px-1 text-[10.5px] font-medium text-muted transition-colors hover:text-foreground"
            >
              Сбросить
            </button>
          </div>
        )}

        {/* Панель фильтров (раскрывается по клику) */}
        {filtersOpen && stats && (
          <div className="meet-slide-down space-y-2.5 rounded-xl bg-surface p-2.5 text-xs shadow-sm ring-1 ring-border/50">
            <div>
              <div className="mb-1 text-[11px] font-medium text-muted">Период</div>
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
              <div className="mb-1 text-[11px] font-medium text-muted">Есть</div>
              <div className="flex flex-wrap gap-1">
                {HAS_OPTIONS.map((h) => (
                  <button
                    key={h.id}
                    type="button"
                    onClick={() => setHasFilter(hasFilter === h.id ? null : h.id)}
                    className={`rounded-lg px-2 py-1 transition-colors ${
                      hasFilter === h.id
                        ? "bg-accent text-accent-foreground"
                        : "bg-surface-secondary text-muted hover:text-foreground"
                    }`}
                  >
                    {h.label}
                  </button>
                ))}
              </div>
            </div>

            <div>
              <div className="mb-1 text-[11px] font-medium text-muted">Длительность</div>
              <div className="flex flex-wrap gap-1">
                {DURATION_OPTIONS.map((d) => (
                  <button
                    key={d.id}
                    type="button"
                    onClick={() => setDurationFilter(d.id)}
                    className={`rounded-lg px-2 py-1 transition-colors ${
                      durationFilter === d.id
                        ? "bg-accent text-accent-foreground"
                        : "bg-surface-secondary text-muted hover:text-foreground"
                    }`}
                  >
                    {d.label}
                  </button>
                ))}
              </div>
            </div>

            {stats.categories.length > 0 && (
              <div>
                <div className="mb-1 text-[11px] font-medium text-muted">Категория</div>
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
            )}

            {stats.speakers.length > 0 && (
              <div>
                <div className="mb-1 text-[11px] font-medium text-muted">Участник</div>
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
              <div className="flex justify-end pt-0.5">
                <button
                  type="button"
                  onClick={resetFilters}
                  className="text-[11px] font-medium text-accent hover:underline"
                >
                  Сбросить все фильтры
                </button>
              </div>
            )}
          </div>
        )}
      </div>

      {/* Виртуализованный список записей */}
      <div ref={listRef} className="flex-1 overflow-y-auto px-2 pb-3">
        {activeRecording.active && (
          <div className="mb-1.5 pt-0.5">
            <button
              type="button"
              onClick={() => selectRecording(ACTIVE_RECORDING_ID)}
              className={`group/active flex w-full items-center gap-2.5 rounded-xl border px-3 py-2.5 text-left transition-all ${
                selectedId === ACTIVE_RECORDING_ID
                  ? "border-rose-500/45 bg-rose-500/12 text-foreground shadow-2xs"
                  : "border-rose-500/25 bg-rose-500/[0.06] text-foreground hover:bg-rose-500/10"
              }`}
            >
              <MeetRingMark variant="ring" size={20} recording alt="Идёт запись" />
              <div className="min-w-0 flex-1">
                <div className="flex items-center justify-between gap-2">
                  <span className="truncate text-[12.5px] font-semibold text-foreground">
                    {activeRecording.title?.trim() ||
                      (activeRecording.call_app
                        ? `Звонок (${activeRecording.call_app})`
                        : "Идёт запись встречи")}
                  </span>
                  <RecordingElapsed className="shrink-0 font-mono text-[11px] font-semibold tabular-nums text-rose-600 dark:text-rose-400" />
                </div>
                <div className="mt-0.5 flex items-center gap-1.5 text-[10.5px] text-muted">
                  <span className="h-1.5 w-1.5 animate-pulse rounded-full bg-rose-500" />
                  <span>
                    {activeRecording.temporary
                      ? "Временная запись"
                      : "Живая расшифровка и ассистент"}
                  </span>
                </div>
              </div>
            </button>
          </div>
        )}
        {loading && recordings.length === 0 ? (
          <div className="space-y-2 px-1 pt-2" aria-busy="true" aria-label="Загрузка встреч">
            {[74, 58, 68, 52, 64].map((w, i) => (
              <div
                key={i}
                className="space-y-2 rounded-xl border border-border/40 bg-surface/60 px-3 py-3"
              >
                <div
                  className="h-3 animate-pulse rounded bg-surface-tertiary"
                  style={{ width: `${w}%` }}
                />
                <div className="h-2.5 w-2/5 animate-pulse rounded bg-surface-secondary" />
              </div>
            ))}
          </div>
        ) : recordings.length === 0 ? (
          <div className="flex flex-col items-center gap-2.5 px-4 py-12 text-center">
            <p className="text-xs text-muted">
              {searchQuery || activeFiltersCount > 0
                ? "Нет встреч по заданным условиям"
                : "Библиотека пока пуста"}
            </p>
            {(searchQuery || activeFiltersCount > 0) && (
              <Button
                size="sm"
                variant="secondary"
                className="h-7 rounded-lg px-3 text-[11px]"
                onClick={() => {
                  setSearchQuery("");
                  resetFilters();
                }}
              >
                Сбросить поиск и фильтры
              </Button>
            )}
          </div>
        ) : (
          <div className="flex w-full flex-col">
            {rows.map((row) => {
              if (row.type === "header") {
                const isCollapsed = Boolean(collapsedSections[row.key]);
                const selectedInSection = row.itemIds.filter((id) =>
                  checkedIds.includes(id),
                ).length;
                const sectionChecked: boolean | "indeterminate" =
                  selectedInSection === 0
                    ? false
                    : selectedInSection === row.itemIds.length
                      ? true
                      : "indeterminate";

                return (
                  <div
                    key={`h-${row.key}`}
                    className="group/sec pb-1 pt-2 first:pt-0.5"
                  >
                    <div className="flex items-center gap-1 rounded-lg px-1.5 py-0.5 transition-colors hover:bg-surface/60">
                      {selectMode && (
                        <Checkbox
                          checked={sectionChecked}
                          onCheckedChange={() => toggleSectionChecked(row.itemIds)}
                          aria-label={`Выбрать секцию «${row.label}»`}
                        />
                      )}
                      <button
                        type="button"
                        onClick={() =>
                          setCollapsedSections((prev) => ({
                            ...prev,
                            [row.key]: !prev[row.key],
                          }))
                        }
                        className="flex min-w-0 flex-1 items-center justify-between py-0.5 text-[11px] font-semibold tracking-tight text-muted transition-colors hover:text-foreground"
                      >
                        <span className="flex items-center gap-1 truncate">
                          <ChevronDown
                            className={`h-3 w-3 shrink-0 transition-transform duration-200 ease-out ${
                              isCollapsed ? "-rotate-90" : "rotate-0"
                            }`}
                          />
                          <span className="truncate">{row.label}</span>
                        </span>
                        <span className="font-mono text-[10px] font-normal tabular-nums text-muted/80">
                          {row.count}
                        </span>
                      </button>
                      {sectionKeys.length > 1 && (
                        <Tooltip>
                          <TooltipTrigger asChild>
                            <button
                              type="button"
                              aria-label={allCollapsed ? "Развернуть все секции" : "Свернуть все секции"}
                              onClick={() => (allCollapsed ? expandAll() : collapseAll())}
                              className="flex h-5 w-5 shrink-0 items-center justify-center rounded text-muted opacity-0 transition-opacity hover:bg-surface-secondary hover:text-foreground group-hover/sec:opacity-100 focus-visible:opacity-100"
                            >
                              {allCollapsed ? (
                                <ChevronsUpDown className="h-3 w-3" />
                              ) : (
                                <ChevronsDownUp className="h-3 w-3" />
                              )}
                            </button>
                          </TooltipTrigger>
                          <TooltipContent side="right">
                            {allCollapsed ? "Развернуть все секции" : "Свернуть все секции"}
                          </TooltipContent>
                        </Tooltip>
                      )}
                    </div>
                  </div>
                );
              }

              const rec = row.rec;
              const active = rec.id === selectedId;
              const isChecked = checkedSet.has(rec.id);
              const isRenaming = renamingId === rec.id;
              const menuOpen = menuOpenId === rec.id;
              const cat = catLabel(rec.category_id);
              const grp = groupObj(rec.group_id);
              const statusBadge = getRecordingBadge(rec, jobs[rec.id], activeRecording);

              return (
                <div
                  key={`r-${rec.id}`}
                  data-rec-id={rec.id}
                  className="meet-cv-item pb-1"
                >
                  <div className="group/row relative">
                    <div
                      role="button"
                      tabIndex={0}
                      onClick={() => {
                        if (isRenaming) return;
                        if (selectMode) {
                          toggleChecked(rec.id);
                        } else {
                          selectRecording(rec.id);
                        }
                      }}
                      onContextMenu={(e) => {
                        if (selectMode || isRenaming) return;
                        e.preventDefault();
                        e.stopPropagation();
                        setMenuSubMode("main");
                        setMenuOpenId(rec.id);
                      }}
                      onKeyDown={(e) => {
                        if (isRenaming) return;
                        if (e.key === "Enter" || e.key === " ") {
                          e.preventDefault();
                          if (selectMode) {
                            toggleChecked(rec.id);
                          } else {
                            selectRecording(rec.id);
                          }
                        }
                      }}
                      className={`relative flex w-full cursor-pointer flex-col gap-1.5 rounded-xl border px-3 py-2.5 text-left outline-none transition-all duration-150 ease-out active:scale-[0.99] focus-visible:ring-2 focus-visible:ring-accent/60 ${
                        selectMode && isChecked
                          ? "border-accent/45 bg-accent/12 text-foreground"
                          : active
                            ? "border-border/90 bg-surface text-foreground shadow-2xs"
                            : "border-transparent text-foreground/90 hover:bg-surface/65"
                      }`}
                    >
                      <div className="flex items-start justify-between gap-2">
                        <div className="flex min-w-0 flex-1 items-center gap-2">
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
                          {isRenaming ? (
                            <input
                              ref={renameInputRef}
                              value={renameDraft}
                              onChange={(e) => setRenameDraft(e.target.value)}
                              onClick={(e) => e.stopPropagation()}
                              onKeyDown={(e) => {
                                e.stopPropagation();
                                if (e.key === "Enter") {
                                  e.preventDefault();
                                  commitRename(rec);
                                } else if (e.key === "Escape") {
                                  e.preventDefault();
                                  renameCancelledRef.current = true;
                                  setRenamingId(null);
                                }
                              }}
                              onBlur={() => commitRename(rec)}
                              aria-label="Новое название встречи"
                              className="h-6 w-full min-w-0 rounded-md border border-accent/70 bg-surface px-1.5 text-[13px] font-medium text-foreground outline-none ring-2 ring-accent/25"
                            />
                          ) : (
                            <span
                              className={`line-clamp-1 text-[13px] leading-snug ${
                                active ? "font-semibold" : "font-medium"
                              }`}
                            >
                              {rec.title}
                            </span>
                          )}
                        </div>
                        {!isRenaming && (
                          <span
                            className={`shrink-0 font-mono text-[11px] tabular-nums text-muted transition-opacity ${
                              !selectMode
                                ? menuOpen
                                  ? "opacity-0"
                                  : "group-hover/row:opacity-0"
                                : ""
                            }`}
                          >
                            {formatShortDuration(rec.duration_s)}
                          </span>
                        )}
                      </div>

                      <div className="flex items-center justify-between gap-2 text-[11px] text-muted">
                        <span className="shrink-0">{formatDateTime(rec.started_at)}</span>
                        <div className="flex shrink-0 items-center gap-1.5">
                          {rec.speakers.length > 0 && (
                            <span
                              className="flex shrink-0 items-center -space-x-1"
                              title={rec.speakers.join(", ")}
                            >
                              {rec.speakers.slice(0, 3).map((spk) => (
                                <span
                                  key={spk}
                                  className={`flex h-4 w-4 items-center justify-center rounded-full text-[8.5px] font-semibold ring-1 ring-surface ${speakerBadgeClass(
                                    spk,
                                  )}`}
                                >
                                  {spk.slice(0, 1).toUpperCase()}
                                </span>
                              ))}
                              {rec.speakers.length > 3 && (
                                <span className="flex h-4 min-w-4 items-center justify-center rounded-full bg-surface-secondary px-1 text-[8.5px] font-medium text-muted ring-1 ring-surface">
                                  +{rec.speakers.length - 3}
                                </span>
                              )}
                            </span>
                          )}
                          {rec.has_summary && (
                            <Tooltip>
                              <TooltipTrigger asChild>
                                <span className="inline-flex shrink-0">
                                  <CheckCircle2
                                    className="h-3 w-3 text-emerald-500"
                                    aria-label="Готовы итоги"
                                  />
                                </span>
                              </TooltipTrigger>
                              <TooltipContent side="top">Готовы итоги</TooltipContent>
                            </Tooltip>
                          )}
                          {rec.has_analysis && (
                            <Tooltip>
                              <TooltipTrigger asChild>
                                <span className="inline-flex shrink-0">
                                  <Sparkles
                                    className="h-3 w-3 text-accent"
                                    aria-label="Есть главы и важные моменты"
                                  />
                                </span>
                              </TooltipTrigger>
                              <TooltipContent side="top">Есть главы и важные моменты</TooltipContent>
                            </Tooltip>
                          )}
                        </div>
                      </div>

                      {(statusBadge || grp || cat) && (
                        <div className="flex flex-wrap items-center gap-1.5">
                          {statusBadge && (
                            <span
                              className={`max-w-[160px] truncate rounded-md px-1.5 py-0.5 text-[10px] font-medium ${recordingBadgeClass(
                                statusBadge.tone,
                              )}`}
                            >
                              {statusBadge.text}
                            </span>
                          )}
                          {grp && (
                            <span
                              title={grp.name}
                              className="inline-flex max-w-[150px] items-center gap-1 rounded-md bg-accent/10 px-1.5 py-0.5 text-[10px] text-accent"
                            >
                              {grp.color && (
                                <span
                                  aria-hidden="true"
                                  className="h-1.5 w-1.5 shrink-0 rounded-full"
                                  style={{ backgroundColor: grp.color }}
                                />
                              )}
                              <span className="truncate whitespace-nowrap">
                                {grp.name}
                              </span>
                            </span>
                          )}
                          {cat && (
                            <span
                              title={cat}
                              className="max-w-[130px] truncate whitespace-nowrap rounded-md bg-surface-secondary px-1.5 py-0.5 text-[10px] text-muted"
                            >
                              {cat}
                            </span>
                          )}
                        </div>
                      )}

                      {rec.snippet && (
                        <p className="line-clamp-2 text-[11px] leading-relaxed text-muted">
                          <SafeSnippet snippet={rec.snippet} />
                        </p>
                      )}
                    </div>

                    {!selectMode && !isRenaming && (
                      <DropdownMenu
                        open={menuOpen}
                        onOpenChange={(open) => {
                          setMenuOpenId(open ? rec.id : null);
                          if (!open) setMenuSubMode("main");
                        }}
                      >
                        <DropdownMenuTrigger asChild>
                          <Button
                            size="icon-sm"
                            variant="ghost"
                            aria-label={`Действия для «${rec.title}»`}
                            onClick={(e) => e.stopPropagation()}
                            className={`absolute right-2 top-2 h-6 w-6 rounded-lg text-muted transition-opacity hover:bg-surface-secondary hover:text-foreground ${
                              menuOpen
                                ? "opacity-100"
                                : "opacity-0 group-hover/row:opacity-100 focus-visible:opacity-100"
                            }`}
                          >
                            <MoreHorizontal className="h-3.5 w-3.5" />
                          </Button>
                        </DropdownMenuTrigger>
                        <DropdownMenuContent
                          align="end"
                          className="w-52"
                          onClick={(e) => e.stopPropagation()}
                          onCloseAutoFocus={(e) => {
                            if (focusRenameRef.current) {
                              e.preventDefault();
                              focusRenameRef.current = false;
                            }
                          }}
                        >
                          {menuSubMode === "main" && (
                            <>
                              <DropdownMenuItem onSelect={() => startRename(rec)}>
                                <Pencil className="h-3.5 w-3.5 text-muted" />
                                Переименовать
                              </DropdownMenuItem>
                              <DropdownMenuItem
                                onSelect={(e) => {
                                  e.preventDefault();
                                  setMenuSubMode("category");
                                }}
                              >
                                <Tag className="h-3.5 w-3.5 text-muted" />
                                <span className="flex-1">Категория</span>
                                <ChevronRight className="h-3 w-3 text-muted" />
                              </DropdownMenuItem>
                              <DropdownMenuItem
                                onSelect={(e) => {
                                  e.preventDefault();
                                  setMenuSubMode("group");
                                }}
                              >
                                <FolderInput className="h-3.5 w-3.5 text-muted" />
                                <span className="flex-1">Переместить в группу</span>
                                <ChevronRight className="h-3 w-3 text-muted" />
                              </DropdownMenuItem>
                              <DropdownMenuItem
                                disabled={exportKbMut.isPending}
                                onSelect={() => exportKbMut.mutate(rec.id)}
                              >
                                <BookOpen className="h-3.5 w-3.5 text-muted" />
                                В базу знаний
                              </DropdownMenuItem>
                              <DropdownMenuItem
                                onSelect={() => {
                                  api.openInFolder(rec.id).catch(() => {});
                                }}
                              >
                                <FolderOpen className="h-3.5 w-3.5 text-muted" />
                                Показать в папке
                              </DropdownMenuItem>
                              <DropdownMenuSeparator />
                              <DropdownMenuItem
                                destructive
                                onSelect={() => setDeleteTarget(rec)}
                              >
                                <Trash2 className="h-3.5 w-3.5" />
                                Удалить…
                              </DropdownMenuItem>
                            </>
                          )}

                          {menuSubMode === "category" && (
                            <>
                              <DropdownMenuItem
                                onSelect={(e) => {
                                  e.preventDefault();
                                  setMenuSubMode("main");
                                }}
                              >
                                <ChevronLeft className="h-3.5 w-3.5 text-muted" />
                                Назад
                              </DropdownMenuItem>
                              <DropdownMenuSeparator />
                              <DropdownMenuLabel>Категория</DropdownMenuLabel>
                              <DropdownMenuItem
                                onSelect={() =>
                                  setCategoryMut.mutate({
                                    id: rec.id,
                                    categoryId: null,
                                  })
                                }
                              >
                                <span className="flex-1">Без категории</span>
                                {rec.category_id === null && (
                                  <Check className="h-3.5 w-3.5 text-accent" />
                                )}
                              </DropdownMenuItem>
                              {categoryOptions.map((c) => (
                                <DropdownMenuItem
                                  key={c.id}
                                  onSelect={() =>
                                    setCategoryMut.mutate({
                                      id: rec.id,
                                      categoryId: c.id,
                                    })
                                  }
                                >
                                  <span className="flex-1 truncate">{c.label}</span>
                                  {rec.category_id === c.id && (
                                    <Check className="h-3.5 w-3.5 text-accent" />
                                  )}
                                </DropdownMenuItem>
                              ))}
                            </>
                          )}

                          {menuSubMode === "group" && (
                            <>
                              <DropdownMenuItem
                                onSelect={(e) => {
                                  e.preventDefault();
                                  setMenuSubMode("main");
                                }}
                              >
                                <ChevronLeft className="h-3.5 w-3.5 text-muted" />
                                Назад
                              </DropdownMenuItem>
                              <DropdownMenuSeparator />
                              <DropdownMenuLabel>Группа</DropdownMenuLabel>
                              <DropdownMenuItem
                                onSelect={() =>
                                  setGroupMut.mutate({
                                    id: rec.id,
                                    groupId: null,
                                  })
                                }
                              >
                                <span className="flex-1">Без группы</span>
                                {rec.group_id === null && (
                                  <Check className="h-3.5 w-3.5 text-accent" />
                                )}
                              </DropdownMenuItem>
                              {groups.map((g) => (
                                <DropdownMenuItem
                                  key={g.id}
                                  onSelect={() =>
                                    setGroupMut.mutate({
                                      id: rec.id,
                                      groupId: g.id,
                                    })
                                  }
                                >
                                  {g.color && (
                                    <span
                                      aria-hidden="true"
                                      className="h-2 w-2 shrink-0 rounded-full"
                                      style={{ backgroundColor: g.color }}
                                    />
                                  )}
                                  <span className="flex-1 truncate">{g.name}</span>
                                  {rec.group_id === g.id && (
                                    <Check className="h-3.5 w-3.5 text-accent" />
                                  )}
                                </DropdownMenuItem>
                              ))}
                              <DropdownMenuSeparator />
                              <DropdownMenuItem
                                onSelect={() => setGroupDialog({ mode: "create" })}
                              >
                                <Plus className="h-3.5 w-3.5 text-muted" />
                                Новая группа…
                              </DropdownMenuItem>
                            </>
                          )}
                        </DropdownMenuContent>
                      </DropdownMenu>
                    )}
                  </div>
                </div>
              );
            })}
          </div>
        )}
      </div>

      {/* Нижняя панель массовых действий (Объединить / Удалить) */}
      {selectMode && (
        <div className="flex items-center justify-between gap-1.5 border-t border-separator/70 bg-surface px-3 py-2 text-xs">
          <span className="text-[11px] font-medium text-muted">
            Выбрано: {checkedIds.length}
          </span>
          <div className="flex items-center gap-1">
            {groups.length > 0 && (
              <DropdownMenu>
                <DropdownMenuTrigger asChild>
                  <Button
                    size="icon-sm"
                    variant="ghost"
                    title="Назначить группу выбранным"
                    aria-label="Назначить группу выбранным"
                    disabled={checkedIds.length === 0 || batchGroupMut.isPending}
                    className="h-7 w-7 rounded-lg text-muted hover:text-foreground"
                  >
                    <FolderInput className="h-3.5 w-3.5" />
                  </Button>
                </DropdownMenuTrigger>
                <DropdownMenuContent side="top" align="end" className="w-44">
                  <DropdownMenuLabel className="text-[11px]">Перенести в группу</DropdownMenuLabel>
                  <DropdownMenuItem
                    onSelect={() => batchGroupMut.mutate({ ids: checkedIds, groupId: null })}
                  >
                    Без группы
                  </DropdownMenuItem>
                  <DropdownMenuSeparator />
                  {groups.map((g) => (
                    <DropdownMenuItem
                      key={g.id}
                      onSelect={() => batchGroupMut.mutate({ ids: checkedIds, groupId: g.id })}
                    >
                      <span
                        className="mr-1.5 h-2 w-2 rounded-full"
                        style={{ backgroundColor: g.color || "var(--accent)" }}
                      />
                      <span className="truncate">{g.name}</span>
                    </DropdownMenuItem>
                  ))}
                </DropdownMenuContent>
              </DropdownMenu>
            )}
            <Button
              size="icon-sm"
              variant="ghost"
              title="Выгрузить выбранные в базу знаний"
              aria-label="Выгрузить выбранные в базу знаний"
              disabled={checkedIds.length === 0 || batchExportKbMut.isPending}
              className="h-7 w-7 rounded-lg text-muted hover:text-accent"
              onClick={() => batchExportKbMut.mutate(checkedIds)}
            >
              <BookOpen className="h-3.5 w-3.5" />
            </Button>
            <Button
              size="sm"
              variant="default"
              disabled={checkedIds.length < 2 || mergeMut.isPending}
              className="h-7 gap-1 rounded-lg px-2 text-[11px]"
              onClick={() => setMergeDialogOpen(true)}
            >
              <Combine className="h-3 w-3" />
              {mergeMut.isPending
                ? "Склеиваю…"
                : checkedIds.length >= 2
                  ? `Объединить (${checkedIds.length})`
                  : "Объединить"}
            </Button>
            <Tooltip>
              <TooltipTrigger asChild>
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
              </TooltipTrigger>
              <TooltipContent side="top">Удалить выбранные встречи</TooltipContent>
            </Tooltip>
            <Tooltip>
              <TooltipTrigger asChild>
                <Button
                  size="icon-sm"
                  variant="ghost"
                  aria-label="Отменить выбор"
                  className="h-7 w-7 rounded-lg text-muted hover:text-foreground"
                  onClick={() => {
                    setSelectMode(false);
                    setCheckedIds([]);
                  }}
                >
                  <X className="h-3.5 w-3.5" />
                </Button>
              </TooltipTrigger>
              <TooltipContent side="top">Отменить выбор (Esc)</TooltipContent>
            </Tooltip>
          </div>
        </div>
      )}

      <MergeRecordingsDialog
        open={mergeDialogOpen}
        recordings={allRecordings.filter((r) => checkedIds.includes(r.id))}
        pending={mergeMut.isPending}
        onOpenChange={setMergeDialogOpen}
        onConfirm={(title, keepOriginals) =>
          mergeMut.mutate({ ids: checkedIds, title, keepOriginals })
        }
      />

      <GroupDialog
        open={groupDialog !== null}
        mode={groupDialog?.mode ?? "create"}
        initial={groupDialog?.mode === "edit" ? groupDialog.group : null}
        existing={groups}
        pending={saveGroupsMut.isPending}
        onOpenChange={(open) => {
          if (!open) setGroupDialog(null);
        }}
        onSubmit={handleSaveGroupDialog}
      />

      <ConfirmDialog
        open={deleteGroupTarget !== null}
        onOpenChange={(open) => {
          if (!open) setDeleteGroupTarget(null);
        }}
        title="Удалить группу?"
        description={
          deleteGroupTarget
            ? `Группа «${deleteGroupTarget.name}» будет удалена. Встречи останутся в библиотеке без группы.`
            : ""
        }
        confirmLabel="Удалить группу"
        destructive
        pending={saveGroupsMut.isPending}
        onConfirm={() => {
          if (deleteGroupTarget) {
            handleDeleteGroup(deleteGroupTarget).catch(() => {});
          }
        }}
      />

      <ConfirmDialog
        open={batchDeleteOpen}
        onOpenChange={setBatchDeleteOpen}
        title={`Удалить выбранные встречи (${checkedIds.length})?`}
        description="Все выбранные встречи, их аудиозаписи и расшифровки будут удалены навсегда."
        confirmLabel={`Удалить (${checkedIds.length})`}
        destructive
        pending={batchDeleteMut.isPending}
        onConfirm={() => batchDeleteMut.mutate(checkedIds)}
      />

      <ConfirmDialog
        open={deleteTarget !== null}
        onOpenChange={(open) => {
          if (!open) setDeleteTarget(null);
        }}
        title="Удалить встречу?"
        description={
          deleteTarget
            ? `Встреча «${deleteTarget.title}», её аудиозапись и расшифровка будут удалены навсегда.`
            : ""
        }
        confirmLabel="Удалить"
        destructive
        pending={deleteOneMut.isPending}
        onConfirm={() => {
          if (deleteTarget) deleteOneMut.mutate(deleteTarget.id);
        }}
      />

      {/* Аккуратный overlay при перетаскивании файла */}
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
