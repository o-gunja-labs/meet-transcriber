import {
  lazy,
  memo,
  Suspense,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore,
  type ReactNode,
} from "react";
import { Button } from "../../components/ui/button";
import { ConfirmDialog } from "../../components/ui/confirm-dialog";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "../../components/ui/dropdown-menu";
import { SelectField } from "../../components/ui/select";
import { Spinner } from "../../components/ui/spinner";
import { Tooltip, TooltipContent, TooltipTrigger } from "../../components/ui/tooltip";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  BookUp,
  Calendar,
  Check,
  ChevronDown,
  ChevronUp,
  Clock,
  Copy,
  Crosshair,
  Download,
  FileText,
  Folder,
  FolderOpen,
  Layers,
  MessageSquare,
  MoreHorizontal,
  Pencil,
  Play,
  RefreshCw,
  Replace,
  Search,
  Sparkles,
  Tag,
  Terminal,
  Trash2,
  Users,
  Wand2,
  X,
} from "lucide-react";
import {
  AiModelPickerSection,
  AiRunSplitButton,
  type AiRunTarget,
} from "../../components/AiModelRunMenu";
import { MarkdownView } from "../../components/MarkdownView";
import { PipelineProgress } from "../../components/PipelineProgress";
import {
  CATEGORY_LABELS,
  PHRASE_TYPE_LABELS,
  PHRASE_TYPE_ORDER,
  categoryLabel,
  formatDateFull,
  formatDuration,
  formatShortDuration,
  isVisiblePhraseType,
  normalizePhraseType,
  speakerBadgeClass,
} from "../../lib/format";
import { trackActivity } from "../../lib/activityStore";
import { api } from "../../lib/ipc";
import { linkJiraMarkdown } from "../../lib/jira";
import { useJobsStore } from "../../lib/jobsStore";
import { playClock, usePlayTime, useUiStore, type CardTab } from "../../lib/store";
import type { Chapter, Segment, WordTiming } from "../../lib/types";
import { AssistantTab } from "./AssistantTab";
import { AudioPlayer } from "./AudioPlayer";
import { SlidesStrip } from "./SlidesStrip";

const AgentTab = lazy(() =>
  import("./AgentTab").then((m) => ({ default: m.AgentTab })),
);
const ImproveDialog = lazy(() =>
  import("./ImproveDialog").then((m) => ({ default: m.ImproveDialog })),
);
const RediarizeDialog = lazy(() =>
  import("./RediarizeDialog").then((m) => ({ default: m.RediarizeDialog })),
);
const SpeakersDrawer = lazy(() =>
  import("./SpeakersDrawer").then((m) => ({ default: m.SpeakersDrawer })),
);
const TextFixDialog = lazy(() =>
  import("./TextFixDialog").then((m) => ({ default: m.TextFixDialog })),
);

interface Props {
  recordingId: string;
  mediaPort: number;
  mediaToken: string;
  voiceThreshold?: number;
  isMac?: boolean;
}

interface SearchMatch {
  visibleRowIdx: number;
  segIdx: number;
  occIdx: number;
}

function formatMmSs(seconds: number): string {
  if (!Number.isFinite(seconds) || seconds <= 0) return "00:00";
  const total = Math.floor(seconds);
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = total % 60;
  if (h > 0) {
    return `${String(h).padStart(2, "0")}:${String(m).padStart(2, "0")}:${String(s).padStart(2, "0")}`;
  }
  return `${String(m).padStart(2, "0")}:${String(s).padStart(2, "0")}`;
}

function formatSrtTime(seconds: number): string {
  const safe = Number.isFinite(seconds) && seconds > 0 ? seconds : 0;
  const totalMs = Math.round(safe * 1000);
  const ms = totalMs % 1000;
  const totalSec = Math.floor(totalMs / 1000);
  const s = totalSec % 60;
  const totalMin = Math.floor(totalSec / 60);
  const m = totalMin % 60;
  const h = Math.floor(totalMin / 60);
  return `${String(h).padStart(2, "0")}:${String(m).padStart(2, "0")}:${String(s).padStart(2, "0")},${String(ms).padStart(3, "0")}`;
}

function sanitizeFilename(name: string, fallback: string): string {
  const cleaned = name
    .replace(/[\\/:*?"<>|]+/g, "_")
    .replace(/\s+/g, " ")
    .trim();
  return cleaned || fallback;
}

async function saveTextOrDownload(content: string, filename: string, mime: string) {
  if (typeof window !== "undefined" && "__TAURI_INTERNALS__" in window) {
    try {
      await api.saveTextFile(filename, content);
      return;
    } catch {
      // fallback на браузерное скачивание
    }
  }
  const blob = new Blob([content], { type: mime });
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = filename;
  document.body.appendChild(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

/** Сверяет, не устарел ли кэш `words.json` после ручной правки текста / TextFix / Improve. */
function wordsMatchSegmentText(words: WordTiming[] | undefined, segText: string): boolean {
  if (!words || words.length === 0) return false;
  const joined = words
    .map((w) => w.text)
    .join("")
    .replace(/\s+/g, " ")
    .trim();
  const actual = segText.replace(/\s+/g, " ").trim();
  return joined === actual;
}

/** Проверяет, выделяет ли пользователь текст (чтобы выделение не запускало плеер). */
function hasActiveTextSelection(): boolean {
  const sel = window.getSelection?.();
  return Boolean(sel && !sel.isCollapsed && sel.toString().trim().length > 0);
}

/** Изолированный 10 Гц компонент пословной караоке-подсветки только для 1 текущей реплики. */
const ActiveSegmentWords = memo(function ActiveSegmentWords({
  words,
}: {
  words: WordTiming[];
}) {
  const playTime = usePlayTime();
  return (
    <p className="text-[14.5px] leading-[1.68] text-foreground/92">
      {words.map((w, wi) => {
        const activeWord = playTime >= w.start - 0.04 && playTime <= w.end + 0.08;
        return (
          <span
            key={wi}
            onClick={(e) => {
              e.stopPropagation();
              if (hasActiveTextSelection()) return;
              playClock.seek(w.start);
            }}
            className={`rounded-xs transition-colors hover:bg-accent/15 ${
              activeWord ? "bg-accent/24 font-medium text-foreground" : ""
            }`}
          >
            {w.text}
          </span>
        );
      })}
    </p>
  );
});

/** Возвращает индекс проигрываемого сегмента через бинарный поиск — без 10 Гц ререндеров карточки. */
function useActiveSegmentIdx(
  visibleSegments: { idx: number; seg: Segment }[],
  enabled: boolean,
): number {
  const visibleRef = useRef(visibleSegments);
  visibleRef.current = visibleSegments;
  const enabledRef = useRef(enabled);
  enabledRef.current = enabled;

  const getSnapshot = useCallback(() => {
    if (!enabledRef.current) return -1;
    const t = playClock.getTime();
    if (t <= 0) return -1;
    const arr = visibleRef.current;
    if (arr.length === 0) return -1;
    let lo = 0;
    let hi = arr.length - 1;
    let cand = -1;
    while (lo <= hi) {
      const mid = (lo + hi) >> 1;
      if (arr[mid].seg.start <= t) {
        cand = mid;
        lo = mid + 1;
      } else {
        hi = mid - 1;
      }
    }
    if (cand >= 0) {
      const item = arr[cand];
      if (t >= item.seg.start && t <= item.seg.end + 0.15) {
        return item.idx;
      }
    }
    return -1;
  }, []);

  return useSyncExternalStore(playClock.subscribe, getSnapshot, () => -1);
}

function renderHighlightedText(
  text: string,
  query: string,
  activeOccIdx: number | null,
): ReactNode {
  const q = query.toLowerCase();
  if (!q) return text;
  const lower = text.toLowerCase();
  const parts: ReactNode[] = [];
  let pos = 0;
  let occIdx = 0;
  while (pos < text.length) {
    const found = lower.indexOf(q, pos);
    if (found === -1) {
      parts.push(text.slice(pos));
      break;
    }
    if (found > pos) {
      parts.push(text.slice(pos, found));
    }
    const isCurrent = activeOccIdx === occIdx;
    parts.push(
      <mark
        key={`${found}-${occIdx}`}
        className={
          isCurrent
            ? "rounded-xs bg-amber-400/90 px-0.5 text-zinc-950 ring-2 ring-amber-500/70 dark:bg-amber-400 dark:text-zinc-950"
            : "rounded-xs bg-amber-300/45 px-0.5 text-foreground dark:bg-amber-400/30"
        }
      >
        {text.slice(found, found + query.length)}
      </mark>,
    );
    occIdx++;
    pos = found + query.length;
  }
  return parts;
}

export function RecordingCard({
  recordingId,
  mediaPort,
  mediaToken,
  voiceThreshold = 0.72,
  isMac = true,
}: Props) {
  const qc = useQueryClient();
  const cardTab = useUiStore((s) => s.cardTab);
  const [agentOpened, setAgentOpened] = useState(cardTab === "agent");
  useEffect(() => {
    if (cardTab === "agent") setAgentOpened(true);
  }, [cardTab]);
  const setCardTab = useUiStore((s) => s.setCardTab);
  const onlyImportant = useUiStore((s) => s.onlyImportant);
  const setOnlyImportant = useUiStore((s) => s.setOnlyImportant);
  const phraseTypeFilter = useUiStore((s) => s.phraseTypeFilter);
  const setPhraseTypeFilter = useUiStore((s) => s.setPhraseTypeFilter);
  const speakerFilter = useUiStore((s) => s.transcriptSpeakerFilter);
  const setSpeakerFilter = useUiStore((s) => s.setTranscriptSpeakerFilter);
  const showToast = useUiStore((s) => s.showToast);

  const [editingTitle, setEditingTitle] = useState(false);
  const [titleDraft, setTitleDraft] = useState("");
  const [editingSegIdx, setEditingSegIdx] = useState<number | null>(null);
  const [segDraft, setSegDraft] = useState("");
  const [relabelSegIdx, setRelabelSegIdx] = useState<number | null>(null);
  const [relabelDraft, setRelabelDraft] = useState("");
  const [relabelScope, setRelabelScope] = useState<"one" | "run">("one");
  const [copiedSegIdx, setCopiedSegIdx] = useState<number | null>(null);
  const [copiedSummary, setCopiedSummary] = useState(false);
  const [assistantQuote, setAssistantQuote] = useState<string | null>(null);
  const [aiMessage, setAiMessage] = useState<string | null>(null);
  const [speakersOpen, setSpeakersOpen] = useState(false);
  const [exportNotice, setExportNotice] = useState<string | null>(null);
  const [deleteConfirmOpen, setDeleteConfirmOpen] = useState(false);
  const [retranscribeConfirmOpen, setRetranscribeConfirmOpen] = useState(false);
  const [reanalyzeConfirmOpen, setReanalyzeConfirmOpen] = useState(false);
  const [rediarizeOpen, setRediarizeOpen] = useState(false);
  const [improveOpen, setImproveOpen] = useState(false);
  const [resummaryConfirmOpen, setResummaryConfirmOpen] = useState(false);
  const [pendingSummaryTarget, setPendingSummaryTarget] = useState<AiRunTarget | undefined>(
    undefined,
  );
  const [toolsRunTarget, setToolsRunTarget] = useState<AiRunTarget>({
    provider: null,
    model: null,
  });
  const [followPlayback, setFollowPlayback] = useState(true);
  const [textFixOpen, setTextFixOpen] = useState(false);
  const [textFixInitial, setTextFixInitial] = useState("");
  const [textFixSegIdx, setTextFixSegIdx] = useState<number | null>(null);
  const [selPill, setSelPill] = useState<{
    text: string;
    segIdx: number;
    top: number;
    left: number;
  } | null>(null);
  const [searchOpen, setSearchOpen] = useState(false);
  const [searchQuery, setSearchQuery] = useState("");
  const [activeMatchIdx, setActiveMatchIdx] = useState(0);
  const searchInputRef = useRef<HTMLInputElement>(null);
  const selectRecording = useUiStore((s) => s.selectRecording);
  const activeJob = useJobsStore((s) => s.jobs[recordingId]);
  const isJobRunning =
    activeJob?.status === "queued" || activeJob?.status === "running";

  const bootstrapQ = useQuery({
    queryKey: ["bootstrap"],
    queryFn: api.getBootstrap,
    staleTime: Infinity,
  });
  const jiraExport = bootstrapQ.data?.settings?.export;

  const { data: recordingSlides = [] } = useQuery({
    queryKey: ["recording-slides", recordingId],
    queryFn: () => api.getRecordingSlides(recordingId),
    staleTime: 30_000,
  });

  const { data: recordingAgenda = [] } = useQuery({
    queryKey: ["recording-agenda", recordingId],
    queryFn: () => api.getRecordingAgenda(recordingId),
    staleTime: 30_000,
  });

  const transcribeMut = useMutation({
    mutationFn: () => api.transcribeRecording(recordingId),
    onSuccess: (job) => useJobsStore.getState().upsertJob(job),
  });

  const refreshCard = () => {
    qc.invalidateQueries({ queryKey: ["recording-detail", recordingId] });
    qc.invalidateQueries({ queryKey: ["recording-speakers", recordingId] });
    qc.invalidateQueries({ queryKey: ["recording-slides", recordingId] });
    qc.invalidateQueries({ queryKey: ["recording-agenda", recordingId] });
    qc.invalidateQueries({ queryKey: ["recordings"] });
    qc.invalidateQueries({ queryKey: ["action-items"] });
  };

  const summaryMut = useMutation({
    mutationFn: (target?: AiRunTarget) =>
      trackActivity(
        {
          id: `summary-${recordingId}`,
          label: target?.label
            ? `Составляю итоги (${target.label})`
            : "Составляю итоги",
          detail: detail?.summary.title,
          recordingId,
        },
        () => api.generateSummary(recordingId, target?.provider, target?.model),
      ),
    onSuccess: () => {
      setAiMessage(null);
      setPendingSummaryTarget(undefined);
      showToast("Итоги встречи готовы", "success");
      refreshCard();
    },
    onError: (e) => {
      setAiMessage(String(e));
      showToast(`Не удалось составить итоги: ${String(e)}`, "error");
    },
  });

  const analysisMut = useMutation({
    mutationFn: (target?: AiRunTarget) =>
      trackActivity(
        {
          id: `analysis-${recordingId}`,
          label: target?.label
            ? `Главы и важные моменты (${target.label})`
            : "Главы и важные моменты",
          detail: detail?.summary.title,
          recordingId,
        },
        () => api.generateAnalysis(recordingId, target?.provider, target?.model),
      ),
    onSuccess: () => {
      setAiMessage(null);
      showToast("Главы и важные моменты обновлены", "success");
      refreshCard();
    },
    onError: (e) => {
      setAiMessage(String(e));
      showToast(`Ошибка анализа: ${String(e)}`, "error");
    },
  });

  const titleMut = useMutation({
    mutationFn: (target?: AiRunTarget) =>
      trackActivity(
        {
          id: `title-${recordingId}`,
          label: target?.label
            ? `Подбираю название (${target.label})`
            : "Подбираю название",
          detail: detail?.summary.title,
          recordingId,
        },
        () => api.generateTitle(recordingId, target?.provider, target?.model),
      ),
    onSuccess: () => {
      setAiMessage(null);
      showToast("Название встречи обновлено", "success");
      refreshCard();
    },
    onError: (e) => {
      setAiMessage(String(e));
      showToast(`Не удалось подобрать название: ${String(e)}`, "error");
    },
  });

  const exportKbMut = useMutation({
    mutationFn: () =>
      trackActivity(
        {
          id: `export-kb-${recordingId}`,
          label: "Выгружаю в базу знаний",
          detail: detail?.summary.title,
          recordingId,
        },
        () => api.exportToKb(recordingId, false),
      ),
    onSuccess: (res) => {
      const skipped =
        res.skipped_modified.length > 0
          ? ` (не перезаписаны изменённые вручную: ${res.skipped_modified.join(", ")})`
          : "";
      setExportNotice(`Выгружено в ${res.export_dir}${skipped}`);
      showToast("Выгружено в базу знаний", "success");
      refreshCard();
    },
    onError: (e) => {
      setExportNotice(String(e));
      showToast(`Ошибка выгрузки: ${String(e)}`, "error");
    },
  });

  const editSegMut = useMutation({
    mutationFn: (p: { index: number; text: string }) =>
      api.editSegmentText(recordingId, p.index, p.text),
    onSuccess: () => {
      setEditingSegIdx(null);
      refreshCard();
    },
  });

  const relabelSegMut = useMutation({
    mutationFn: (p: { indices: number[]; speaker: string }) =>
      api.relabelRecordingSegments(recordingId, p.indices, p.speaker.trim()),
    onSuccess: (_count, vars) => {
      setRelabelSegIdx(null);
      setRelabelDraft("");
      setRelabelScope("one");
      refreshCard();
      const label =
        vars.indices.length > 1
          ? `Переназначено реплик (${vars.indices.length}) на «${vars.speaker.trim()}»`
          : `Спикер реплики изменён на «${vars.speaker.trim()}»`;
      showToast(label, "success");
    },
    onError: (e) => showToast(`Не удалось сменить спикера: ${String(e)}`, "error"),
  });

  const deleteRecMut = useMutation({
    mutationFn: () => api.deleteRecording(recordingId),
    onSuccess: () => {
      selectRecording(null);
      qc.invalidateQueries({ queryKey: ["recordings"] });
      qc.invalidateQueries({ queryKey: ["bootstrap"] });
    },
  });

  const aiBusy =
    summaryMut.isPending ||
    analysisMut.isPending ||
    titleMut.isPending;

  const { data: detail, isLoading, error } = useQuery({
    queryKey: ["recording-detail", recordingId],
    queryFn: () => api.getRecordingDetail(recordingId),
    staleTime: 30_000,
  });

  const renameMut = useMutation({
    mutationFn: (title: string) => api.renameRecording(recordingId, title),
    onSuccess: () => {
      setEditingTitle(false);
      qc.invalidateQueries({ queryKey: ["recording-detail", recordingId] });
      qc.invalidateQueries({ queryKey: ["recordings"] });
    },
  });

  const categoryMut = useMutation({
    mutationFn: (catId: string | null) =>
      api.setRecordingCategory(recordingId, catId),
    onSuccess: () => {
      qc.invalidateQueries({ queryKey: ["recording-detail", recordingId] });
      qc.invalidateQueries({ queryKey: ["recordings"] });
    },
  });

  const groupMut = useMutation({
    mutationFn: (groupId: string | null) =>
      api.setRecordingGroup(recordingId, groupId),
    onSuccess: () => {
      qc.invalidateQueries({ queryKey: ["recording-detail", recordingId] });
      qc.invalidateQueries({ queryKey: ["recordings"] });
    },
  });

  const { data: categories = [] } = useQuery({
    queryKey: ["categories"],
    queryFn: api.listCategories,
    staleTime: 60_000,
  });

  const { data: groups = [] } = useQuery({
    queryKey: ["groups"],
    queryFn: api.listGroups,
    staleTime: 60_000,
  });

  const { data: voices = [] } = useQuery({
    queryKey: ["voices"],
    queryFn: api.listVoices,
    staleTime: 60_000,
  });

  const roleBySpeaker = useMemo(() => {
    const map = new Map<string, string>();
    for (const v of voices) {
      if (v.role) map.set(v.name, v.role);
    }
    return map;
  }, [voices]);

  const segments = detail?.transcript?.segments ?? [];
  const analysis = detail?.analysis ?? null;

  const chapterBySeg = useMemo(() => {
    const map = new Map<number, { chapter: Chapter; order: number }>();
    const sorted = [...(analysis?.chapters ?? [])].sort(
      (a, b) => a.start_i - b.start_i,
    );
    sorted.forEach((ch, idx) => {
      map.set(ch.start_i, { chapter: ch, order: idx + 1 });
    });
    return map;
  }, [analysis]);

  const visibleSegments = useMemo(() => {
    const out: {
      idx: number;
      seg: Segment;
      chapter?: { chapter: Chapter; order: number };
      sameAsPrevSpeaker: boolean;
    }[] = [];
    for (let i = 0; i < segments.length; i++) {
      const seg = segments[i];
      if (onlyImportant) {
        const imp = analysis?.importance[String(i)] ?? 0;
        if (imp < 0.65) continue;
      }
      if (phraseTypeFilter) {
        const pt = normalizePhraseType(analysis?.phrase_types[String(i)]);
        if (pt !== phraseTypeFilter) continue;
      }
      if (speakerFilter && seg.speaker !== speakerFilter) {
        continue;
      }
      const chapter = chapterBySeg.get(i);
      const prev = out[out.length - 1];
      // При активном фильтре спикера не склеиваем заголовки, чтобы каждую реплику можно было
      // в один клик прослушать и переназначить нужному человеку.
      const sameAsPrevSpeaker = Boolean(
        !speakerFilter &&
          !chapter &&
          prev &&
          prev.seg.speaker === seg.speaker &&
          seg.start - prev.seg.end < 90,
      );
      out.push({ idx: i, seg, chapter, sameAsPrevSpeaker });
    }
    return out;
  }, [analysis, chapterBySeg, onlyImportant, phraseTypeFilter, segments, speakerFilter]);

  const availablePhraseTypes = useMemo(() => {
    if (!analysis) return [];
    const counts = new Map<string, number>();
    for (const rawPt of Object.values(analysis.phrase_types)) {
      if (!isVisiblePhraseType(rawPt)) continue;
      const pt = normalizePhraseType(rawPt);
      counts.set(pt, (counts.get(pt) ?? 0) + 1);
    }
    const orderMap = new Map<string, number>(
      PHRASE_TYPE_ORDER.map((k, idx) => [k, idx]),
    );
    return Array.from(counts.entries()).sort(([a], [b]) => {
      const ia = orderMap.get(a) ?? 999;
      const ib = orderMap.get(b) ?? 999;
      if (ia !== ib) return ia - ib;
      return a.localeCompare(b, "ru");
    });
  }, [analysis]);

  const importantCount = useMemo(() => {
    if (!analysis) return 0;
    let count = 0;
    for (const val of Object.values(analysis.importance)) {
      if (val >= 0.65) count++;
    }
    return count;
  }, [analysis]);

  const categoryOptions = useMemo(() => {
    const base =
      categories.length > 0
        ? categories.map((c) => ({ value: c.id, label: c.label }))
        : Object.entries(CATEGORY_LABELS).map(([k, label]) => ({
            value: k,
            label,
          }));
    const cur = detail?.summary.category_id;
    const extra =
      cur && !base.some((o) => o.value === cur)
        ? [{ value: cur, label: categoryLabel(cur) || cur }]
        : [];
    return [{ value: "", label: "Без категории" }, ...base, ...extra];
  }, [categories, detail?.summary.category_id]);

  const groupOptions = useMemo(() => {
    const base = groups.map((g) => ({ value: g.id, label: g.name }));
    const cur = detail?.summary.group_id;
    const extra =
      cur && !base.some((o) => o.value === cur)
        ? [{ value: cur, label: cur }]
        : [];
    return [{ value: "", label: "Без группы" }, ...base, ...extra];
  }, [detail?.summary.group_id, groups]);

  const scrollRef = useRef<HTMLDivElement>(null);

  const scrollToSegment = useCallback(
    (segIdx: number, block: ScrollLogicalPosition = "center") => {
      const container = scrollRef.current;
      if (!container) return;
      const el = container.querySelector<HTMLElement>(`[data-seg-idx="${segIdx}"]`);
      el?.scrollIntoView({ block, behavior: "auto" });
    },
    [],
  );

  const activeSearchQuery =
    cardTab === "transcript" && searchOpen ? searchQuery.trim() : "";

  const searchMatches = useMemo<SearchMatch[]>(() => {
    const q = activeSearchQuery.toLowerCase();
    if (!q) return [];
    const out: SearchMatch[] = [];
    for (let rowIdx = 0; rowIdx < visibleSegments.length; rowIdx++) {
      const { idx, seg } = visibleSegments[rowIdx];
      const lower = seg.text.toLowerCase();
      let pos = 0;
      let occIdx = 0;
      while (pos <= lower.length - q.length) {
        const found = lower.indexOf(q, pos);
        if (found === -1) break;
        out.push({ visibleRowIdx: rowIdx, segIdx: idx, occIdx });
        occIdx++;
        pos = found + q.length;
      }
    }
    return out;
  }, [activeSearchQuery, visibleSegments]);

  const safeMatchIdx =
    searchMatches.length > 0
      ? Math.min(activeMatchIdx, searchMatches.length - 1)
      : 0;
  const currentMatch = searchMatches[safeMatchIdx] ?? null;

  useEffect(() => {
    setSearchOpen(false);
    setSearchQuery("");
    setActiveMatchIdx(0);
    setTextFixOpen(false);
    setTextFixSegIdx(null);
    setSelPill(null);
    setRelabelSegIdx(null);
    setRelabelScope("one");
    setAiMessage(null);
    setExportNotice(null);
  }, [recordingId]);

  // Если фильтр по спикеру активен и после переназначения реплик не осталось — мягко снимаем фильтр.
  useEffect(() => {
    if (!speakerFilter || segments.length === 0) return;
    const stillHas = segments.some((s) => s.speaker === speakerFilter);
    if (!stillHas) {
      setSpeakerFilter(null);
      showToast(`Все реплики «${speakerFilter}» разобраны, фильтр снят`, "info");
    }
  }, [segments, setSpeakerFilter, showToast, speakerFilter]);

  useEffect(() => {
    setActiveMatchIdx(0);
  }, [activeSearchQuery]);

  useEffect(() => {
    if (cardTab !== "transcript" || !activeSearchQuery || searchMatches.length === 0) {
      return;
    }
    const target = searchMatches[safeMatchIdx];
    if (!target) return;
    scrollToSegment(target.segIdx, "center");
  }, [activeSearchQuery, cardTab, safeMatchIdx, scrollToSegment, searchMatches]);

  const goNextMatch = useCallback(() => {
    if (searchMatches.length === 0) return;
    const next = (safeMatchIdx + 1) % searchMatches.length;
    setActiveMatchIdx(next);
    scrollToSegment(searchMatches[next].segIdx, "center");
  }, [safeMatchIdx, scrollToSegment, searchMatches]);

  const goPrevMatch = useCallback(() => {
    if (searchMatches.length === 0) return;
    const prev = (safeMatchIdx - 1 + searchMatches.length) % searchMatches.length;
    setActiveMatchIdx(prev);
    scrollToSegment(searchMatches[prev].segIdx, "center");
  }, [safeMatchIdx, scrollToSegment, searchMatches]);

  const openTextFixWithSelection = useCallback(() => {
    const selObj = window.getSelection?.();
    const sel = selObj?.toString().trim() ?? "";
    let segIdx: number | null = null;
    if (selObj && selObj.rangeCount > 0) {
      const node = selObj.getRangeAt(0).startContainer;
      const el = (node instanceof Element ? node : node.parentElement)?.closest<HTMLElement>(
        "[data-seg-idx]",
      );
      if (el?.dataset.segIdx !== undefined) {
        const parsed = Number(el.dataset.segIdx);
        if (Number.isInteger(parsed)) segIdx = parsed;
      }
    }
    setSelPill(null);
    setTextFixSegIdx(sel.length > 0 ? segIdx : null);
    setTextFixInitial(sel.length > 0 && sel.length <= 120 ? sel : "");
    setTextFixOpen(true);
  }, []);

  // Всплывающая кнопка «Исправить…» рядом с выделенным фрагментом текста в расшифровке
  useEffect(() => {
    if (cardTab !== "transcript") {
      setSelPill(null);
      return;
    }
    const updatePill = () => {
      const sel = window.getSelection?.();
      if (!sel || sel.rangeCount === 0 || sel.isCollapsed) {
        setSelPill(null);
        return;
      }
      const text = sel.toString().trim();
      if (!text || text.length > 120) {
        setSelPill(null);
        return;
      }
      const range = sel.getRangeAt(0);
      const startEl =
        range.startContainer instanceof Element
          ? range.startContainer
          : range.startContainer.parentElement;
      const endEl =
        range.endContainer instanceof Element
          ? range.endContainer
          : range.endContainer.parentElement;
      const segStart = startEl?.closest<HTMLElement>("[data-seg-idx]");
      const segEnd = endEl?.closest<HTMLElement>("[data-seg-idx]");
      if (
        !segStart ||
        segStart !== segEnd ||
        !scrollRef.current?.contains(segStart) ||
        startEl?.closest("input, textarea, form")
      ) {
        setSelPill(null);
        return;
      }
      const segIdx = Number(segStart.dataset.segIdx);
      if (!Number.isInteger(segIdx)) {
        setSelPill(null);
        return;
      }
      const rect = range.getBoundingClientRect();
      if (!rect || (rect.width === 0 && rect.height === 0)) {
        setSelPill(null);
        return;
      }
      setSelPill({
        text,
        segIdx,
        top: Math.max(8, rect.top - 36),
        left: Math.min(window.innerWidth - 140, Math.max(12, rect.left + rect.width / 2 - 54)),
      });
    };
    const hidePill = () => setSelPill(null);
    const sc = scrollRef.current;
    document.addEventListener("mouseup", updatePill);
    document.addEventListener("keyup", updatePill);
    sc?.addEventListener("scroll", hidePill, { passive: true });
    return () => {
      document.removeEventListener("mouseup", updatePill);
      document.removeEventListener("keyup", updatePill);
      sc?.removeEventListener("scroll", hidePill);
    };
  }, [cardTab, recordingId]);

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (cardTab !== "transcript" || segments.length === 0) return;
      if (!(e.metaKey || e.ctrlKey) || e.altKey || e.shiftKey) return;
      const key = e.key.toLowerCase();
      if (key !== "f" && key !== "e") return;

      if (document.querySelector('[role="dialog"], [role="alertdialog"]')) {
        return;
      }

      const target = e.target as HTMLElement | null;
      if (
        target &&
        target !== searchInputRef.current &&
        (target.tagName === "INPUT" ||
          target.tagName === "TEXTAREA" ||
          target.tagName === "SELECT" ||
          target.isContentEditable)
      ) {
        return;
      }

      e.preventDefault();
      if (key === "e") {
        openTextFixWithSelection();
        return;
      }
      setSearchOpen(true);
      requestAnimationFrame(() => {
        searchInputRef.current?.focus();
        searchInputRef.current?.select();
      });
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [cardTab, openTextFixWithSelection, segments.length]);

  const activePlayingSegIdx = useActiveSegmentIdx(visibleSegments, cardTab === "transcript");

  const lastFollowedIdxRef = useRef(-1);
  useEffect(() => {
    if (!followPlayback || activePlayingSegIdx < 0) return;
    if (activePlayingSegIdx === lastFollowedIdxRef.current) return;
    lastFollowedIdxRef.current = activePlayingSegIdx;
    scrollToSegment(activePlayingSegIdx, "nearest");
  }, [activePlayingSegIdx, followPlayback, scrollToSegment]);

  const jumpToSegment = useCallback(
    (segIdx: number) => {
      const targetSeg = segments[segIdx];
      if (!targetSeg) return;
      setCardTab("transcript");
      setPhraseTypeFilter(null);
      setSpeakerFilter(null);
      setOnlyImportant(false);
      playClock.seek(targetSeg.start);
      requestAnimationFrame(() => {
        scrollToSegment(segIdx, "center");
      });
    },
    [scrollToSegment, segments, setCardTab, setOnlyImportant, setPhraseTypeFilter, setSpeakerFilter],
  );

  if (isLoading) {
    return (
      <div className="flex h-full flex-1 items-center justify-center">
        <Spinner size="md" />
      </div>
    );
  }

  if (error || !detail) {
    return (
      <div className="flex h-full flex-1 flex-col items-center justify-center gap-2 p-8 text-center">
        <p className="text-sm font-medium">Не удалось открыть запись</p>
        <p className="text-xs text-muted">{String(error ?? "")}</p>
      </div>
    );
  }

  const { summary } = detail;
  const tabs: { id: CardTab; label: string; icon: typeof FileText; count?: number }[] = [
    {
      id: "transcript",
      label: "Расшифровка",
      icon: FileText,
      count: segments.length > 0 ? segments.length : undefined,
    },
    {
      id: "summary",
      label: "Итоги",
      icon: Sparkles,
    },
    {
      id: "assistant",
      label: "Ассистент",
      icon: MessageSquare,
      count: detail.chat.length > 0 ? detail.chat.length : undefined,
    },
    {
      id: "agent",
      label: "Агент",
      icon: Terminal,
    },
  ];

  const handleExportMarkdown = () => {
    const lines: string[] = [
      `# ${summary.title}`,
      "",
      `Дата: ${formatDateFull(summary.started_at)}`,
    ];
    if (summary.speakers.length > 0) {
      lines.push(`Спикеры: ${summary.speakers.join(", ")}`);
    }
    lines.push("", "## Расшифровка", "");
    for (const seg of segments) {
      const spk = seg.speaker || "Собеседник";
      lines.push(`[${formatMmSs(seg.start)}] ${spk}: ${seg.text}`);
      lines.push("");
    }
    void saveTextOrDownload(
      lines.join("\n"),
      `${sanitizeFilename(summary.title, recordingId)}.md`,
      "text/markdown;charset=utf-8",
    );
  };

  const handleExportTxt = () => {
    const text = segments
      .map((seg) => `[${formatMmSs(seg.start)}] ${seg.speaker || "Собеседник"}: ${seg.text}`)
      .join("\n");
    void saveTextOrDownload(
      text ? `${text}\n` : "",
      `${sanitizeFilename(summary.title, recordingId)}.txt`,
      "text/plain;charset=utf-8",
    );
  };

  const handleExportSrt = () => {
    const srt = segments
      .map((seg, i) => {
        const start = formatSrtTime(seg.start);
        const end = formatSrtTime(Math.max(seg.end, seg.start + 0.1));
        const spk = seg.speaker || "Собеседник";
        return `${i + 1}\n${start} --> ${end}\n${spk}: ${seg.text}`;
      })
      .join("\n\n");
    void saveTextOrDownload(
      srt ? `${srt}\n` : "",
      `${sanitizeFilename(summary.title, recordingId)}.srt`,
      "application/x-subrip;charset=utf-8",
    );
  };

  const handleCopyTranscript = () => {
    const text = segments
      .map((seg) => `[${formatMmSs(seg.start)}] ${seg.speaker || "Собеседник"}: ${seg.text}`)
      .join("\n");
    navigator.clipboard
      ?.writeText(text)
      .then(() => showToast("Расшифровка скопирована в буфер", "success"))
      .catch(() => showToast("Не удалось скопировать расшифровку", "error"));
  };

  const triggerTranscribe = () => {
    if (summary.has_transcript) {
      setRetranscribeConfirmOpen(true);
    } else {
      transcribeMut.mutate();
    }
  };

  const triggerAnalysis = (target?: AiRunTarget) => {
    const eff =
      target ??
      (toolsRunTarget.provider || toolsRunTarget.model ? toolsRunTarget : undefined);
    if (analysis) {
      setReanalyzeConfirmOpen(true);
    } else {
      analysisMut.mutate(eff);
    }
  };

  const triggerSummary = (target?: AiRunTarget) => {
    if (detail.summary_md) {
      setPendingSummaryTarget(target);
      setResummaryConfirmOpen(true);
    } else {
      summaryMut.mutate(target);
    }
  };

  return (
    <div className="relative flex h-full min-w-0 flex-1 overflow-hidden bg-background">
      <main className="flex h-full min-w-0 flex-1 flex-col overflow-hidden bg-background">
        {/* Чистая двухстрочная шапка карточки встречи (Вариант A: фокус на документе) */}
        <header
          data-tauri-drag-region
          className="@container shrink-0 border-b border-separator/75 bg-background px-5 pt-7 @[760px]:px-7 @[760px]:pt-8"
        >
          {/* Верхняя строка: крупный editorial-заголовок и 3 главных действия */}
          <div className="flex items-start justify-between gap-4">
            <div className="min-w-0 flex-1">
              {editingTitle ? (
                <form
                  className="flex items-center gap-2"
                  onSubmit={(e) => {
                    e.preventDefault();
                    renameMut.mutate(titleDraft);
                  }}
                >
                  <input
                    autoFocus
                    value={titleDraft}
                    onChange={(e) => setTitleDraft(e.target.value)}
                    onKeyDown={(e) => {
                      if (e.key === "Escape") setEditingTitle(false);
                    }}
                    className="w-full max-w-xl rounded-xl border border-accent/60 bg-surface px-3 py-1 text-[22px] font-semibold tracking-tight text-foreground outline-none ring-2 ring-accent/25"
                  />
                  <Button size="icon-sm" variant="default" type="submit">
                    <Check className="h-4 w-4" />
                  </Button>
                  <Button
                    size="icon-sm"
                    variant="ghost"
                    type="button"
                    onClick={() => setEditingTitle(false)}
                  >
                    <X className="h-4 w-4" />
                  </Button>
                </form>
              ) : (
                <div className="group flex items-center gap-2">
                  <h1
                    onDoubleClick={() => {
                      setTitleDraft(summary.title);
                      setEditingTitle(true);
                    }}
                    title="Двойной клик для переименования"
                    className="truncate text-[23px] font-semibold leading-tight tracking-[-0.025em] text-foreground"
                  >
                    {summary.title}
                  </h1>
                  <button
                    type="button"
                    aria-label="Переименовать встречу"
                    onClick={() => {
                      setTitleDraft(summary.title);
                      setEditingTitle(true);
                    }}
                    className="rounded-lg p-1 text-muted opacity-0 transition-opacity hover:bg-surface-secondary hover:text-foreground group-hover:opacity-100"
                  >
                    <Pencil className="h-3.5 w-3.5" />
                  </button>
                </div>
              )}

              {/* Строка метаданных + Стек спикеров (единый спокойный ритм) */}
              <div className="mt-2.5 flex flex-wrap items-center gap-x-3 gap-y-2 text-xs text-muted">
                <span className="inline-flex items-center gap-1.5 text-foreground/80">
                  <Calendar className="h-3.5 w-3.5 text-muted" />
                  {formatDateFull(summary.started_at)}
                </span>

                <span className="inline-flex items-center gap-1 font-mono text-[11.5px] tabular-nums text-muted">
                  <Clock className="h-3 w-3" />
                  {formatShortDuration(summary.duration_s)}
                </span>

                <SelectField
                  compact
                  aria-label="Категория встречи"
                  value={summary.category_id ?? ""}
                  onValueChange={(v) => categoryMut.mutate(v || null)}
                  options={categoryOptions}
                  icon={<Tag className="h-3 w-3" />}
                  className="max-w-[155px] border-border/60 bg-surface/75 hover:bg-surface"
                />

                {(groups.length > 0 || summary.group_id) && (
                  <SelectField
                    compact
                    aria-label="Группа встречи"
                    value={summary.group_id ?? ""}
                    onValueChange={(v) => groupMut.mutate(v || null)}
                    options={groupOptions}
                    icon={<Folder className="h-3 w-3" />}
                    className="max-w-[155px] border-border/60 bg-surface/75 hover:bg-surface"
                  />
                )}

                {/* Стек аватарок спикеров из 0.6.8 */}
                {summary.speakers.length > 0 && (
                  <div className="flex items-center gap-2 pl-1">
                    <div className="flex items-center -space-x-1.5">
                      {summary.speakers.slice(0, 5).map((spk) => {
                        const isSelected = speakerFilter === spk;
                        const role = roleBySpeaker.get(spk);
                        return (
                          <Tooltip key={spk}>
                            <TooltipTrigger asChild>
                              <button
                                type="button"
                                onClick={() =>
                                  setSpeakerFilter(isSelected ? null : spk)
                                }
                                className={`relative flex h-6 w-6 items-center justify-center rounded-full text-[10px] font-semibold ring-2 ring-background transition-transform hover:z-10 hover:scale-110 ${speakerBadgeClass(
                                  spk,
                                )} ${
                                  isSelected
                                    ? "z-10 scale-110 ring-accent"
                                    : speakerFilter
                                      ? "opacity-40 hover:opacity-90"
                                      : ""
                                }`}
                              >
                                {spk.slice(0, 1).toUpperCase()}
                              </button>
                            </TooltipTrigger>
                            <TooltipContent side="bottom">
                              {role ? `${spk} (${role})` : spk} — фильтр реплик
                            </TooltipContent>
                          </Tooltip>
                        );
                      })}
                      {summary.speakers.length > 5 && (
                        <Tooltip>
                          <TooltipTrigger asChild>
                            <button
                              type="button"
                              onClick={() => setSpeakersOpen(true)}
                              aria-label="Открыть список всех спикеров"
                              className="relative flex h-6 w-6 items-center justify-center rounded-full bg-surface-secondary text-[10px] font-semibold text-muted ring-2 ring-background hover:text-foreground"
                            >
                              +{summary.speakers.length - 5}
                            </button>
                          </TooltipTrigger>
                          <TooltipContent side="bottom">
                            Открыть список всех спикеров
                          </TooltipContent>
                        </Tooltip>
                      )}
                    </div>

                    <Tooltip>
                      <TooltipTrigger asChild>
                        <button
                          type="button"
                          onClick={() => setSpeakersOpen(true)}
                          className="max-w-[260px] truncate text-xs text-muted transition-colors hover:text-foreground"
                        >
                          {summary.speakers.slice(0, 3).join(", ")}
                          {summary.speakers.length > 3
                            ? ` и ещё ${summary.speakers.length - 3}`
                            : ""}
                        </button>
                      </TooltipTrigger>
                      <TooltipContent side="bottom">Открыть панель спикеров</TooltipContent>
                    </Tooltip>

                    {speakerFilter && (
                      <button
                        type="button"
                        onClick={() => setSpeakerFilter(null)}
                        className="inline-flex items-center gap-1 rounded-full bg-accent/14 px-2 py-0.5 text-[11px] font-medium text-accent hover:bg-accent/22"
                      >
                        {speakerFilter}
                        <X className="h-3 w-3" />
                      </button>
                    )}
                  </div>
                )}
              </div>
            </div>

            {/* Правый блок действий */}
            <div className="flex shrink-0 items-center gap-1.5">
              {summary.has_transcript ? (
                <Tooltip>
                  <TooltipTrigger asChild>
                    <Button
                      size="sm"
                      variant={summary.kb_export_path ? "secondary" : "default"}
                      disabled={exportKbMut.isPending}
                      className="h-8 gap-1.5 rounded-xl px-3 text-xs shadow-2xs"
                      onClick={() => exportKbMut.mutate()}
                    >
                      {exportKbMut.isPending ? (
                        <Spinner size="sm" />
                      ) : (
                        <BookUp className="h-3.5 w-3.5" />
                      )}
                      {exportKbMut.isPending
                        ? "Выгружаю…"
                        : summary.kb_export_path
                          ? "Обновить в базе"
                          : "В базу знаний"}
                    </Button>
                  </TooltipTrigger>
                  <TooltipContent side="bottom">
                    {summary.kb_export_path
                      ? "Обновить заметку и расшифровку в базе знаний"
                      : "Сохранить итоги и расшифровку в вашу базу знаний"}
                  </TooltipContent>
                </Tooltip>
              ) : summary.has_audio ? (
                <Button
                  size="sm"
                  variant="default"
                  disabled={isJobRunning || transcribeMut.isPending}
                  className="h-8 gap-1.5 rounded-xl px-3.5 text-xs shadow-2xs"
                  onClick={() => transcribeMut.mutate()}
                >
                  {isJobRunning || transcribeMut.isPending ? (
                    <Spinner size="sm" />
                  ) : (
                    <RefreshCw className="h-3.5 w-3.5" />
                  )}
                  {isJobRunning || transcribeMut.isPending
                    ? "Расшифровываю…"
                    : "Расшифровать"}
                </Button>
              ) : null}

              {summary.has_transcript && (
                <DropdownMenu>
                  <Tooltip>
                    <TooltipTrigger asChild>
                      <DropdownMenuTrigger asChild>
                        <Button
                          size="sm"
                          variant="outline"
                          aria-label="Экспорт расшифровки"
                          className="h-8 gap-1.5 rounded-xl bg-surface/75 px-2.5 text-xs @[720px]:px-3"
                        >
                          <Download className="h-3.5 w-3.5" />
                          <span className="hidden @[720px]:inline">Экспорт</span>
                          <ChevronDown className="hidden h-3.5 w-3.5 text-muted @[720px]:inline" />
                        </Button>
                      </DropdownMenuTrigger>
                    </TooltipTrigger>
                    <TooltipContent side="bottom">Экспорт и копирование</TooltipContent>
                  </Tooltip>
                  <DropdownMenuContent align="end" className="w-52">
                    <DropdownMenuItem onSelect={handleCopyTranscript}>
                      <Copy className="h-3.5 w-3.5 text-muted" />
                      Скопировать всю расшифровку
                    </DropdownMenuItem>
                    <DropdownMenuSeparator />
                    <DropdownMenuItem onSelect={handleExportMarkdown}>
                      <FileText className="h-3.5 w-3.5 text-muted" />
                      Markdown (.md)
                    </DropdownMenuItem>
                    <DropdownMenuItem onSelect={handleExportTxt}>
                      <FileText className="h-3.5 w-3.5 text-muted" />
                      Текст (.txt)
                    </DropdownMenuItem>
                    <DropdownMenuItem onSelect={handleExportSrt}>
                      <FileText className="h-3.5 w-3.5 text-muted" />
                      Субтитры (.srt)
                    </DropdownMenuItem>
                  </DropdownMenuContent>
                </DropdownMenu>
              )}

              {summary.has_transcript && (
                <Tooltip>
                  <TooltipTrigger asChild>
                    <Button
                      size="sm"
                      variant={speakersOpen ? "secondary" : "outline"}
                      aria-label="Спикеры встречи"
                      className="h-8 gap-1.5 rounded-xl bg-surface/75 px-2.5 text-xs @[720px]:px-3"
                      onClick={() => setSpeakersOpen((v) => !v)}
                    >
                      <Users className="h-3.5 w-3.5" />
                      <span className="hidden @[720px]:inline">Спикеры</span>
                      {summary.speakers.length > 0 && (
                        <span className="rounded-md bg-surface-tertiary/80 px-1.5 text-[10.5px] tabular-nums text-muted">
                          {summary.speakers.length}
                        </span>
                      )}
                    </Button>
                  </TooltipTrigger>
                  <TooltipContent side="bottom">Панель спикеров</TooltipContent>
                </Tooltip>
              )}

              <DropdownMenu>
                <DropdownMenuTrigger asChild>
                  <Button
                    size="icon"
                    variant="outline"
                    aria-label="Дополнительные действия"
                    className="h-8 w-8 rounded-xl bg-surface/75 text-muted hover:text-foreground"
                  >
                    <MoreHorizontal className="h-4 w-4" />
                  </Button>
                </DropdownMenuTrigger>
                <DropdownMenuContent align="end" className="w-72">
                  {summary.has_audio && summary.has_transcript && (
                    <DropdownMenuItem
                      onSelect={() => setRediarizeOpen(true)}
                      className="items-start py-2"
                    >
                      <Users className="mt-0.5 h-3.5 w-3.5 shrink-0 text-muted" />
                      <div className="min-w-0">
                        <div className="font-medium text-foreground">
                          Переразделить спикеров…
                        </div>
                        <div className="text-[11px] leading-snug text-muted">
                          Заново определить, кто говорит, не меняя текст
                        </div>
                      </div>
                    </DropdownMenuItem>
                  )}
                  {summary.has_audio && (
                    <DropdownMenuItem
                      disabled={isJobRunning || transcribeMut.isPending}
                      onSelect={triggerTranscribe}
                      className="items-start py-2"
                    >
                      <RefreshCw className="mt-0.5 h-3.5 w-3.5 shrink-0 text-muted" />
                      <div className="min-w-0">
                        <div className="font-medium text-foreground">
                          {summary.has_transcript
                            ? "Перерасшифровать запись…"
                            : "Запустить расшифровку"}
                        </div>
                        <div className="text-[11px] leading-snug text-muted">
                          Распознать речь с аудиофайла с нуля
                        </div>
                      </div>
                    </DropdownMenuItem>
                  )}
                  {summary.has_transcript && (
                    <DropdownMenuItem
                      onSelect={() => setImproveOpen(true)}
                      className="items-start py-2"
                    >
                      <Wand2 className="mt-0.5 h-3.5 w-3.5 shrink-0 text-muted" />
                      <div className="min-w-0">
                        <div className="font-medium text-foreground">
                          Поправить термины и ошибки…
                        </div>
                        <div className="text-[11px] leading-snug text-muted">
                          ИИ найдёт искажённые названия и покажет правки
                        </div>
                      </div>
                    </DropdownMenuItem>
                  )}
                  {summary.has_transcript && (
                    <DropdownMenuItem
                      disabled={aiBusy}
                      onSelect={() => triggerAnalysis()}
                      className="items-start py-2"
                    >
                      <Layers className="mt-0.5 h-3.5 w-3.5 shrink-0 text-muted" />
                      <div className="min-w-0">
                        <div className="font-medium text-foreground">
                          {analysisMut.isPending
                            ? "Обновляю главы…"
                            : analysis
                              ? "Обновить главы и важность…"
                              : "Главы и важные моменты"}
                        </div>
                        <div className="text-[11px] leading-snug text-muted">
                          Разбить встречу на темы и отметить главное
                        </div>
                      </div>
                    </DropdownMenuItem>
                  )}
                  {summary.has_transcript && (
                    <DropdownMenuItem
                      disabled={aiBusy}
                      onSelect={() =>
                        titleMut.mutate(
                          toolsRunTarget.provider || toolsRunTarget.model
                            ? toolsRunTarget
                            : undefined,
                        )
                      }
                      className="items-start py-2"
                    >
                      <Sparkles className="mt-0.5 h-3.5 w-3.5 shrink-0 text-muted" />
                      <div className="min-w-0">
                        <div className="font-medium text-foreground">
                          {titleMut.isPending
                            ? "Подбираю название…"
                            : "Подобрать название"}
                        </div>
                        <div className="text-[11px] leading-snug text-muted">
                          ИИ предложит короткий заголовок по смыслу
                        </div>
                      </div>
                    </DropdownMenuItem>
                  )}
                  <DropdownMenuItem
                    onSelect={() => {
                      setTitleDraft(summary.title);
                      setEditingTitle(true);
                    }}
                  >
                    <Pencil className="h-3.5 w-3.5 text-muted" />
                    Переименовать вручную
                  </DropdownMenuItem>
                  <DropdownMenuSeparator />
                  <DropdownMenuItem onSelect={() => api.openInFolder(recordingId)}>
                    <FolderOpen className="h-3.5 w-3.5 text-muted" />
                    Открыть папку встречи
                  </DropdownMenuItem>
                  <DropdownMenuItem onSelect={() => api.openInTerminal(recordingId)}>
                    <Terminal className="h-3.5 w-3.5 text-muted" />
                    Открыть папку в терминале
                  </DropdownMenuItem>
                  <DropdownMenuSeparator />
                  <DropdownMenuItem
                    destructive
                    onSelect={() => setDeleteConfirmOpen(true)}
                  >
                    <Trash2 className="h-3.5 w-3.5" />
                    Удалить встречу…
                  </DropdownMenuItem>
                </DropdownMenuContent>
              </DropdownMenu>
            </div>
          </div>

          {/* Уведомление экспорта или прогресс ML-задачи */}
          {exportNotice && (
            <div className="mt-3 flex items-center justify-between gap-2 rounded-xl border border-border/60 bg-surface/90 px-3 py-1.5 text-xs text-foreground/90">
              <span className="truncate">{exportNotice}</span>
              <button
                type="button"
                onClick={() => setExportNotice(null)}
                className="shrink-0 text-[11px] text-muted hover:text-foreground"
              >
                Скрыть
              </button>
            </div>
          )}

          {aiMessage && cardTab !== "summary" && (
            <div className="mt-3 flex items-center justify-between gap-2 rounded-xl border border-border/60 bg-surface/90 px-3 py-1.5 text-xs text-foreground/90">
              <span className="truncate">{aiMessage}</span>
              <button
                type="button"
                onClick={() => setAiMessage(null)}
                aria-label="Скрыть уведомление"
                className="shrink-0 text-muted hover:text-foreground"
              >
                <X className="h-3.5 w-3.5" />
              </button>
            </div>
          )}

          {(aiBusy || exportKbMut.isPending) && (
            <div className="meet-slide-down mt-3 space-y-1.5 rounded-xl border border-border/60 bg-surface/90 px-3.5 py-2 text-xs">
              <div className="flex items-center gap-2 text-foreground">
                <Spinner size="sm" />
                <span className="font-medium">
                  {summaryMut.isPending
                    ? "Составляю итоги встречи…"
                    : analysisMut.isPending
                      ? "Разбиваю встречу на главы и отмечаю важное…"
                      : titleMut.isPending
                        ? "Подбираю название встречи…"
                        : "Выгружаю заметку в базу знаний…"}
                </span>
              </div>
              <div className="h-1 w-full overflow-hidden rounded-full bg-surface-tertiary">
                <div className="meet-indeterminate h-full w-1/3 rounded-full bg-accent/80" />
              </div>
            </div>
          )}

          {activeJob && (isJobRunning || activeJob.status === "failed") && (
            <PipelineProgress
              job={activeJob}
              onCancel={
                isJobRunning
                  ? () => {
                      api
                        .cancelJob(recordingId)
                        .then(() => showToast("Задача отменена", "info"))
                        .catch(() => {});
                    }
                  : undefined
              }
            />
          )}

          {/* Чистые underline-вкладки + фильтры типов фраз в одной линии */}
          <div className="mt-4 flex flex-wrap items-center justify-between gap-2">
            <nav className="-mb-px flex items-center gap-5" aria-label="Вкладки встречи">
              {tabs.map((tab) => {
                const Icon = tab.icon;
                const active = cardTab === tab.id;
                return (
                  <button
                    key={tab.id}
                    type="button"
                    onClick={() => setCardTab(tab.id)}
                    className={`relative flex items-center gap-1.5 pb-2.5 text-[13px] font-medium transition-colors ${
                      active
                        ? "text-foreground"
                        : "text-muted hover:text-foreground/85"
                    }`}
                  >
                    <Icon
                      className={`h-3.5 w-3.5 ${active ? "text-accent" : "text-muted"}`}
                    />
                    {tab.label}
                    {tab.count !== undefined && (
                      <span
                        className={`rounded-full px-1.5 py-0 text-[10.5px] tabular-nums ${
                          active
                            ? "bg-accent/14 text-accent"
                            : "bg-surface-secondary text-muted"
                        }`}
                      >
                        {tab.count}
                      </span>
                    )}
                    {active && (
                      <span
                        aria-hidden="true"
                        className="meet-tab-indicator absolute inset-x-0 bottom-0 h-[2px] rounded-full bg-accent"
                      />
                    )}
                  </button>
                );
              })}
            </nav>

            {cardTab === "transcript" && segments.length > 0 && (
              <div className="flex items-center gap-1 pb-2">
                {summary.has_audio && (
                  <Tooltip>
                    <TooltipTrigger asChild>
                      <Button
                        size="icon-sm"
                        variant={followPlayback ? "secondary" : "ghost"}
                        aria-label="Следить за воспроизведением"
                        onClick={() => setFollowPlayback((v) => !v)}
                        className={`h-7 w-7 rounded-lg ${
                          followPlayback ? "text-accent" : "text-muted hover:text-foreground"
                        }`}
                      >
                        <Crosshair className="h-3.5 w-3.5" />
                      </Button>
                    </TooltipTrigger>
                    <TooltipContent side="bottom">
                      {followPlayback
                        ? "Автопрокрутка за речью включена"
                        : "Включить автопрокрутку за речью"}
                    </TooltipContent>
                  </Tooltip>
                )}
                <Tooltip>
                  <TooltipTrigger asChild>
                    <Button
                      size="sm"
                      variant={searchOpen ? "secondary" : "ghost"}
                      onClick={() => {
                        setSearchOpen((v) => {
                          const next = !v;
                          if (next) {
                            requestAnimationFrame(() => {
                              searchInputRef.current?.focus();
                              searchInputRef.current?.select();
                            });
                          }
                          return next;
                        });
                      }}
                      className="h-7 gap-1.5 rounded-lg px-2.5 text-[11.5px] text-muted hover:text-foreground"
                    >
                      <Search className="h-3.5 w-3.5" />
                      Найти
                    </Button>
                  </TooltipTrigger>
                  <TooltipContent side="bottom">
                    Поиск по тексту расшифровки ({isMac ? "⌘F" : "Ctrl+F"})
                  </TooltipContent>
                </Tooltip>
                <Tooltip>
                  <TooltipTrigger asChild>
                    <Button
                      size="sm"
                      variant={textFixOpen ? "secondary" : "ghost"}
                      onClick={openTextFixWithSelection}
                      className="h-7 gap-1.5 rounded-lg px-2.5 text-[11.5px] text-muted hover:text-foreground"
                    >
                      <Replace className="h-3.5 w-3.5" />
                      Заменить слово
                    </Button>
                  </TooltipTrigger>
                  <TooltipContent side="bottom">
                    Массовая замена слова по всей встрече ({isMac ? "⌘E" : "Ctrl+E"})
                  </TooltipContent>
                </Tooltip>
              </div>
            )}
            {cardTab === "summary" && summary.has_transcript && (
              <div className="flex flex-wrap items-center gap-1.5 pb-2">
                <AiRunSplitButton
                  label={
                    detail.summary_md ? "Пересобрать итоги" : "Сформировать итоги"
                  }
                  busyLabel="Составляю итоги…"
                  busy={summaryMut.isPending}
                  disabled={aiBusy}
                  variant={detail.summary_md ? "secondary" : "default"}
                  defaultProvider={bootstrapQ.data?.settings?.llm?.provider}
                  onRun={triggerSummary}
                />

                {detail.summary_md && (
                  <Button
                    size="sm"
                    variant="outline"
                    className="h-7 gap-1.5 rounded-lg px-2.5 text-[11.5px]"
                    onClick={() => {
                      setAssistantQuote("Обсудим итоги этой встречи");
                      setCardTab("assistant");
                    }}
                  >
                    <MessageSquare className="h-3.5 w-3.5 text-accent" />
                    Спросить ассистента
                  </Button>
                )}

                <DropdownMenu>
                  <DropdownMenuTrigger asChild>
                    <Button
                      size="sm"
                      variant="outline"
                      disabled={aiBusy}
                      className="h-7 gap-1.5 rounded-lg px-2.5 text-[11.5px]"
                    >
                      {(analysisMut.isPending || titleMut.isPending) && (
                        <Spinner size="sm" />
                      )}
                      {analysisMut.isPending
                        ? "Анализирую…"
                        : titleMut.isPending
                          ? "Подбираю название…"
                          : "Инструменты ИИ"}
                      <ChevronDown className="h-3.5 w-3.5 text-muted" />
                    </Button>
                  </DropdownMenuTrigger>
                  <DropdownMenuContent align="end" className="w-80">
                    <div
                      className="border-b border-separator/60 px-2.5 py-2"
                      onKeyDown={(e) => e.stopPropagation()}
                    >
                      <AiModelPickerSection
                        compact
                        value={toolsRunTarget}
                        onChange={setToolsRunTarget}
                      />
                    </div>
                    <DropdownMenuItem
                      onSelect={() => triggerAnalysis()}
                      className="items-start py-2"
                    >
                      <Layers className="mt-0.5 h-3.5 w-3.5 shrink-0 text-muted" />
                      <div className="min-w-0">
                        <div className="font-medium text-foreground">
                          {analysis
                            ? "Обновить главы и важность…"
                            : "Главы и важные моменты"}
                        </div>
                        <div className="text-[11px] leading-snug text-muted">
                          Разбить встречу на темы и отметить главное
                        </div>
                      </div>
                    </DropdownMenuItem>
                    <DropdownMenuItem
                      onSelect={() => setImproveOpen(true)}
                      className="items-start py-2"
                    >
                      <Wand2 className="mt-0.5 h-3.5 w-3.5 shrink-0 text-muted" />
                      <div className="min-w-0">
                        <div className="font-medium text-foreground">
                          Поправить термины и ошибки…
                        </div>
                        <div className="text-[11px] leading-snug text-muted">
                          ИИ найдёт искажённые названия и покажет правки
                        </div>
                      </div>
                    </DropdownMenuItem>
                    <DropdownMenuItem
                      onSelect={() =>
                        titleMut.mutate(
                          toolsRunTarget.provider || toolsRunTarget.model
                            ? toolsRunTarget
                            : undefined,
                        )
                      }
                      className="items-start py-2"
                    >
                      <Sparkles className="mt-0.5 h-3.5 w-3.5 shrink-0 text-muted" />
                      <div className="min-w-0">
                        <div className="font-medium text-foreground">
                          Подобрать название
                        </div>
                        <div className="text-[11px] leading-snug text-muted">
                          ИИ предложит короткий заголовок по смыслу
                        </div>
                      </div>
                    </DropdownMenuItem>
                  </DropdownMenuContent>
                </DropdownMenu>

                {detail.summary_md && (
                  <Button
                    size="sm"
                    variant="ghost"
                    className="h-7 gap-1.5 rounded-lg px-2.5 text-[11.5px] text-muted hover:text-foreground"
                    onClick={() => {
                      navigator.clipboard
                        ?.writeText(detail.summary_md ?? "")
                        .catch(() => {});
                      setCopiedSummary(true);
                      setTimeout(() => setCopiedSummary(false), 1500);
                    }}
                  >
                    {copiedSummary ? (
                      <>
                        <Check className="h-3.5 w-3.5 text-emerald-500" />
                        Скопировано
                      </>
                    ) : (
                      <>
                        <Copy className="h-3.5 w-3.5" />
                        Копировать
                      </>
                    )}
                  </Button>
                )}
              </div>
            )}
          </div>
          {cardTab === "transcript" &&
            (availablePhraseTypes.length > 0 || importantCount > 0) && (
              <div className="meet-slide-down flex flex-wrap items-center gap-1.5 border-t border-separator/50 py-2">
                {importantCount > 0 && (
                  <button
                    type="button"
                    onClick={() => setOnlyImportant(!onlyImportant)}
                    className={`inline-flex items-center gap-1.5 rounded-lg border px-2 py-0.5 text-[11.5px] font-medium transition-all duration-150 active:scale-95 ${
                      onlyImportant
                        ? "border-amber-500/35 bg-amber-500/14 text-amber-700 dark:text-amber-300"
                        : "border-border/60 bg-surface/70 text-muted hover:border-border hover:bg-surface hover:text-foreground"
                    }`}
                  >
                    <Sparkles className="h-3 w-3 text-amber-500" />
                    <span>Важное</span>
                    <span className="font-mono text-[10.5px] tabular-nums opacity-70">
                      {importantCount}
                    </span>
                  </button>
                )}
                {availablePhraseTypes.map(([pt, count]) => {
                  const meta = PHRASE_TYPE_LABELS[pt] ?? {
                    label: pt,
                    className: "bg-surface-secondary text-foreground/85",
                    dotClass: "bg-muted",
                  };
                  const active = phraseTypeFilter === pt;
                  return (
                    <button
                      key={pt}
                      type="button"
                      onClick={() => setPhraseTypeFilter(active ? null : pt)}
                      className={`inline-flex items-center gap-1.5 rounded-lg border px-2 py-0.5 text-[11.5px] font-medium transition-all duration-150 active:scale-95 ${
                        active
                          ? `border-current/25 ${meta.className}`
                          : "border-border/60 bg-surface/70 text-muted hover:border-border hover:bg-surface hover:text-foreground"
                      }`}
                    >
                      <span
                        aria-hidden="true"
                        className={`h-1.5 w-1.5 shrink-0 rounded-full ${meta.dotClass}`}
                      />
                      <span>{meta.label}</span>
                      <span className="font-mono text-[10.5px] tabular-nums opacity-70">
                        {count}
                      </span>
                    </button>
                  );
                })}
                {(phraseTypeFilter || onlyImportant || speakerFilter) && (
                  <button
                    type="button"
                    onClick={() => {
                      setPhraseTypeFilter(null);
                      setOnlyImportant(false);
                      setSpeakerFilter(null);
                    }}
                    className="ml-auto inline-flex items-center gap-1 rounded-lg px-2 py-0.5 text-[11px] font-medium text-muted transition-colors hover:bg-surface-secondary hover:text-foreground"
                  >
                    <X className="h-3 w-3" />
                    Сбросить
                  </button>
                )}
              </div>
            )}
          {cardTab === "transcript" && searchOpen && segments.length > 0 && (
            <div className="meet-slide-down mb-3 flex flex-wrap items-center gap-2 rounded-xl border border-border/70 bg-surface/90 px-3 py-2 text-xs shadow-2xs">
              <div className="relative flex items-center">
                <Search className="pointer-events-none absolute left-2.5 h-3.5 w-3.5 text-muted" />
                <input
                  ref={searchInputRef}
                  autoFocus
                  value={searchQuery}
                  onChange={(e) => setSearchQuery(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === "Escape") {
                      e.preventDefault();
                      setSearchOpen(false);
                    } else if (e.key === "Enter") {
                      e.preventDefault();
                      if (e.shiftKey) {
                        goPrevMatch();
                      } else {
                        goNextMatch();
                      }
                    }
                  }}
                  placeholder="Поиск по расшифровке…"
                  className="h-7 w-64 rounded-lg border border-border/70 bg-surface-secondary/50 pl-8 pr-2.5 text-xs outline-none focus:border-accent/60 focus:ring-2 focus:ring-accent/25"
                />
              </div>
              {activeSearchQuery && (
                <span className="min-w-[44px] text-center font-mono text-[11px] tabular-nums text-muted">
                  {searchMatches.length > 0
                    ? `${safeMatchIdx + 1} / ${searchMatches.length}`
                    : "0"}
                </span>
              )}
              <div className="flex items-center gap-0.5">
                <Button
                  size="icon-sm"
                  variant="ghost"
                  type="button"
                  disabled={searchMatches.length === 0}
                  onClick={goPrevMatch}
                  aria-label="Предыдущее совпадение"
                  title="Предыдущее совпадение (Shift+Enter)"
                  className="h-7 w-7 rounded-lg text-muted hover:text-foreground"
                >
                  <ChevronUp className="h-3.5 w-3.5" />
                </Button>
                <Button
                  size="icon-sm"
                  variant="ghost"
                  type="button"
                  disabled={searchMatches.length === 0}
                  onClick={goNextMatch}
                  aria-label="Следующее совпадение"
                  title="Следующее совпадение (Enter)"
                  className="h-7 w-7 rounded-lg text-muted hover:text-foreground"
                >
                  <ChevronDown className="h-3.5 w-3.5" />
                </Button>
              </div>
              <button
                type="button"
                onClick={() => setSearchOpen(false)}
                aria-label="Закрыть поиск"
                className="ml-auto rounded-md p-1 text-muted hover:bg-surface-secondary hover:text-foreground"
              >
                <X className="h-3.5 w-3.5" />
              </button>
            </div>
          )}
        </header>

        {/* Контент вкладки «Расшифровка» — двухколоночная таймлайн-лента */}
        {cardTab === "transcript" && (
          <div
            key={`tr-${recordingId}`}
            ref={scrollRef}
            className="meet-panel-enter flex-1 overflow-y-auto px-7 py-6"
          >
            {visibleSegments.length === 0 ? (
              <div className="mx-auto flex max-w-md flex-col items-center justify-center gap-2.5 py-24 text-center">
                <div className="flex h-12 w-12 items-center justify-center rounded-2xl border border-border/60 bg-surface-secondary/70 text-muted">
                  <FileText className="h-5 w-5" />
                </div>
                <p className="text-sm font-semibold text-foreground">
                  {segments.length === 0
                    ? "Расшифровки ещё нет"
                    : "Нет реплик под выбранные фильтры"}
                </p>
                <p className="text-xs leading-relaxed text-muted">
                  {segments.length === 0
                    ? "Нажмите «Расшифровать» вверху справа — запись обработается прямо на вашем компьютере."
                    : "Снимите фильтр по спикеру, типу реплики или «Важное», чтобы увидеть весь диалог."}
                </p>
                {segments.length > 0 && (
                  <Button
                    size="sm"
                    variant="secondary"
                    className="mt-1 h-8 rounded-xl px-3.5 text-xs"
                    onClick={() => {
                      setSpeakerFilter(null);
                      setPhraseTypeFilter(null);
                      setOnlyImportant(false);
                    }}
                  >
                    Сбросить фильтры
                  </Button>
                )}
              </div>
            ) : (
              <div className="mx-auto max-w-[740px] pb-8">
                {speakerFilter && (
                  <div className="mb-4 flex flex-wrap items-center justify-between gap-2 rounded-xl border border-accent/35 bg-accent/8 px-3.5 py-2 text-xs">
                    <div className="flex min-w-0 items-center gap-2">
                      <span
                        className={`flex h-5 w-5 shrink-0 items-center justify-center rounded-full text-[10px] font-semibold ${speakerBadgeClass(
                          speakerFilter,
                        )}`}
                      >
                        {speakerFilter.slice(0, 1).toUpperCase()}
                      </span>
                      <span className="text-foreground/90">
                        Показаны реплики <strong>{speakerFilter}</strong> ({visibleSegments.length}). Нажмите на имя у реплики, чтобы прослушать и назначить человека.
                      </span>
                    </div>
                    <Button
                      size="sm"
                      variant="ghost"
                      onClick={() => setSpeakerFilter(null)}
                      className="h-6.5 shrink-0 gap-1 rounded-lg px-2 text-[11px] text-accent hover:bg-accent/15"
                    >
                      <X className="h-3 w-3" />
                      Сбросить
                    </Button>
                  </div>
                )}
                <div className="flex w-full flex-col">
                  {visibleSegments.map(({ idx, seg, chapter, sameAsPrevSpeaker }, rowIdx) => {
                    const isPlayingNow = activePlayingSegIdx === idx;
                    const rawPt = analysis?.phrase_types[String(idx)];
                    const pt = isVisiblePhraseType(rawPt)
                      ? normalizePhraseType(rawPt)
                      : null;
                    const ptMeta = pt ? PHRASE_TYPE_LABELS[pt] : undefined;
                    const importance = analysis?.importance[String(idx)] ?? 0;
                    const hasBadges = Boolean(
                      ptMeta || importance >= 0.65 || seg.overlap || seg.uncertain,
                    );
                    const segWords = detail.words?.[idx];
                    const hasFreshWords = wordsMatchSegmentText(segWords, seg.text);
                    const isEditingSeg = editingSegIdx === idx;
                    const isRelabelingSeg = relabelSegIdx === idx;
                    const spkName = seg.speaker || "Собеседник";
                    const spkRole = roleBySpeaker.get(spkName);
                    const isCurrentSearchRow = currentMatch?.segIdx === idx;
                    const activeOccInSeg = isCurrentSearchRow
                      ? currentMatch.occIdx
                      : null;

                    return (
                      <div
                        key={`${recordingId}-${idx}`}
                        data-seg-idx={idx}
                        className={`meet-cv-row ${
                          chapter
                            ? rowIdx === 0
                              ? "pb-0.5 pt-0"
                              : "pb-0.5 pt-6"
                            : sameAsPrevSpeaker
                              ? "py-0"
                              : rowIdx === 0
                                ? "pb-0.5 pt-0"
                                : "pb-0.5 pt-4"
                        }`}
                      >
                        {chapter && (
                          <div className="mb-3.5 flex items-center gap-3 rounded-xl border border-border/55 bg-surface-secondary/45 px-3.5 py-2.5">
                            <span className="flex h-5.5 min-w-6 shrink-0 items-center justify-center rounded-md border border-border/60 bg-surface px-1.5 font-mono text-[10.5px] font-semibold tabular-nums text-muted">
                              {String(chapter.order).padStart(2, "0")}
                            </span>
                            <span className="min-w-0 flex-1 truncate text-[13.5px] font-semibold tracking-[-0.01em] text-foreground">
                              {chapter.chapter.title}
                            </span>
                            <button
                              type="button"
                              onClick={() => playClock.seek(seg.start)}
                              className="shrink-0 rounded-md px-1.5 py-0.5 font-mono text-[11px] tabular-nums text-muted transition-colors hover:bg-surface hover:text-foreground"
                            >
                              {formatDuration(seg.start)}
                            </button>
                          </div>
                        )}

                        {!sameAsPrevSpeaker && (
                          <div className="mb-1 grid grid-cols-[48px_minmax(0,1fr)] items-center gap-3.5 px-2.5">
                            <div className="flex justify-end">
                              <button
                                type="button"
                                aria-label={`Назначить спикера для реплики ${spkName}`}
                                title="Прослушать и назначить спикера этой реплики"
                                onClick={(e) => {
                                  e.stopPropagation();
                                  if (summary.has_audio) playClock.seek(seg.start);
                                  setEditingSegIdx(null);
                                  setRelabelDraft("");
                                  setRelabelScope("one");
                                  setRelabelSegIdx((cur) => (cur === idx ? null : idx));
                                }}
                                className={`flex h-5.5 w-5.5 shrink-0 items-center justify-center rounded-full text-[10.5px] font-semibold transition-transform hover:scale-105 ${speakerBadgeClass(
                                  spkName,
                                )}`}
                              >
                                {spkName.slice(0, 1).toUpperCase()}
                              </button>
                            </div>
                            <button
                              type="button"
                              title="Прослушать и назначить спикера этой реплики"
                              onClick={(e) => {
                                e.stopPropagation();
                                if (summary.has_audio) playClock.seek(seg.start);
                                setEditingSegIdx(null);
                                setRelabelDraft("");
                                setRelabelScope("one");
                                setRelabelSegIdx((cur) => (cur === idx ? null : idx));
                              }}
                              className="inline-flex min-w-0 items-baseline gap-2 text-left transition-opacity hover:opacity-80"
                            >
                              <span className="truncate text-[13px] font-semibold tracking-[-0.01em] text-foreground">
                                {spkName}
                              </span>
                              {spkRole && (
                                <span className="hidden truncate text-[11.5px] font-normal text-muted sm:inline">
                                  {spkRole}
                                </span>
                              )}
                            </button>
                          </div>
                        )}

                        <div
                          onClick={() => {
                            if (isEditingSeg || isRelabelingSeg) return;
                            if (hasActiveTextSelection()) return;
                            playClock.seek(seg.start);
                          }}
                          className={`group relative cursor-pointer rounded-xl border px-2.5 transition-colors ${
                            hasBadges || isPlayingNow || isCurrentSearchRow
                              ? "py-1.5"
                              : "py-1"
                          } ${
                            isPlayingNow
                              ? "border-accent/35 bg-accent/10"
                              : isCurrentSearchRow
                                ? "border-amber-500/40 bg-amber-500/10"
                                : importance >= 0.65
                                  ? "border-amber-500/22 bg-amber-500/[0.06] hover:bg-amber-500/[0.1]"
                                  : "border-transparent hover:bg-surface-secondary/55"
                          }`}
                        >
                          {hasBadges && (
                            <div className="mb-1 flex flex-wrap items-center gap-1.5 pl-[62px] pr-24">
                              {ptMeta && (
                                <span
                                  className={`inline-flex items-center gap-1 rounded-md px-1.5 py-0.5 text-[10px] font-medium ${ptMeta.className}`}
                                >
                                  <span
                                    aria-hidden="true"
                                    className={`h-1 w-1 rounded-full ${ptMeta.dotClass}`}
                                  />
                                  {ptMeta.label}
                                </span>
                              )}
                              {importance >= 0.65 && (
                                <span className="inline-flex items-center gap-1 rounded-md bg-amber-500/14 px-1.5 py-0.5 text-[10px] font-medium text-amber-700 dark:text-amber-300">
                                  <Sparkles className="h-2.5 w-2.5" />
                                  Важное
                                </span>
                              )}
                              {seg.overlap && (
                                <span className="rounded-md bg-surface-secondary px-1.5 py-0.5 text-[10px] text-muted">
                                  Нахлёст
                                </span>
                              )}
                              {seg.uncertain && (
                                <span className="rounded-md bg-amber-500/10 px-1.5 py-0.5 text-[10px] text-amber-700 dark:text-amber-300">
                                  Неточно
                                </span>
                              )}
                            </div>
                          )}

                          {/* Плавающая пилюля действий при наведении (без тяжёлых Radix Tooltip в строках) */}
                          <div className="absolute right-2 top-1 flex items-center gap-0.5 rounded-lg border border-border/60 bg-surface/95 p-0.5 opacity-0 shadow-sm transition-opacity group-hover:opacity-100">
                            <button
                              type="button"
                              title="Копировать реплику"
                              aria-label="Копировать реплику"
                              onClick={(e) => {
                                e.stopPropagation();
                                navigator.clipboard?.writeText(seg.text).catch(() => {});
                                setCopiedSegIdx(idx);
                                setTimeout(
                                  () =>
                                    setCopiedSegIdx((cur) => (cur === idx ? null : cur)),
                                  1200,
                                );
                              }}
                              className="rounded-md p-1 text-muted hover:bg-surface-secondary hover:text-foreground"
                            >
                              {copiedSegIdx === idx ? (
                                <Check className="h-3 w-3 text-emerald-500" />
                              ) : (
                                <Copy className="h-3 w-3" />
                              )}
                            </button>
                            <button
                              type="button"
                              title="Править текст реплики"
                              aria-label="Править текст реплики"
                              onClick={(e) => {
                                e.stopPropagation();
                                setRelabelSegIdx(null);
                                setSegDraft(seg.text);
                                setEditingSegIdx(idx);
                              }}
                              className="rounded-md p-1 text-muted hover:bg-surface-secondary hover:text-foreground"
                            >
                              <Pencil className="h-3 w-3" />
                            </button>
                            <button
                              type="button"
                              title="Сменить спикера этой реплики"
                              aria-label="Сменить спикера этой реплики"
                              onClick={(e) => {
                                e.stopPropagation();
                                setEditingSegIdx(null);
                                setRelabelDraft("");
                                setRelabelSegIdx((cur) => (cur === idx ? null : idx));
                              }}
                              className="rounded-md p-1 text-muted hover:bg-surface-secondary hover:text-foreground"
                            >
                              <Users className="h-3 w-3" />
                            </button>
                            <button
                              type="button"
                              title="Спросить ассистента об этой реплике"
                              onClick={(e) => {
                                e.stopPropagation();
                                setAssistantQuote(
                                  `[${formatDuration(seg.start)}] ${seg.speaker}: ${seg.text}`,
                                );
                                setCardTab("assistant");
                              }}
                              className="flex items-center gap-1 rounded-md px-1.5 py-0.5 text-[11px] font-medium text-muted hover:bg-surface-secondary hover:text-accent"
                            >
                              <Sparkles className="h-3 w-3" />
                              Спросить
                            </button>
                          </div>

                          <div className="grid grid-cols-[48px_minmax(0,1fr)] items-baseline gap-3.5">
                            {/* Левая колонка времени: всегда на базовой линии первой строки текста */}
                            <div className="flex flex-col items-end select-none">
                              <span
                                className={`font-mono text-[11px] tabular-nums transition-colors ${
                                  isPlayingNow
                                    ? "font-semibold text-accent"
                                    : sameAsPrevSpeaker
                                      ? "text-muted/45 group-hover:text-muted"
                                      : "text-muted/75 group-hover:text-foreground"
                                }`}
                              >
                                {formatDuration(seg.start)}
                              </span>
                              {isPlayingNow && (
                                <div
                                  aria-hidden="true"
                                  className="mt-1 flex h-2.5 items-end gap-[2px]"
                                >
                                  <span
                                    className="meet-eq-bar h-full w-[2.5px] rounded-full bg-accent"
                                    style={{ animationDelay: "0ms" }}
                                  />
                                  <span
                                    className="meet-eq-bar h-full w-[2.5px] rounded-full bg-accent"
                                    style={{ animationDelay: "220ms" }}
                                  />
                                  <span
                                    className="meet-eq-bar h-full w-[2.5px] rounded-full bg-accent"
                                    style={{ animationDelay: "440ms" }}
                                  />
                                </div>
                              )}
                            </div>

                            {/* Правая колонка: текст реплики */}
                            <div className="min-w-0 pr-28">
                              {isEditingSeg ? (
                                <form
                                  onClick={(e) => e.stopPropagation()}
                                  onSubmit={(e) => {
                                    e.preventDefault();
                                    editSegMut.mutate({ index: idx, text: segDraft });
                                  }}
                                  className="mt-0.5 space-y-2"
                                >
                                  <textarea
                                    autoFocus
                                    rows={2}
                                    value={segDraft}
                                    onChange={(e) => setSegDraft(e.target.value)}
                                    onKeyDown={(e) => {
                                      if (e.key === "Escape") setEditingSegIdx(null);
                                      if (e.key === "Enter" && (e.metaKey || e.ctrlKey)) {
                                        editSegMut.mutate({ index: idx, text: segDraft });
                                      }
                                    }}
                                    className="w-full resize-none rounded-xl border border-accent/60 bg-surface px-3 py-2 text-[14.5px] leading-relaxed text-foreground outline-none ring-2 ring-accent/20"
                                  />
                                  <div className="flex items-center gap-1.5">
                                    <Button
                                      size="sm"
                                      variant="default"
                                      type="submit"
                                      disabled={editSegMut.isPending}
                                      className="h-7 rounded-lg px-3 text-xs"
                                    >
                                      Сохранить
                                    </Button>
                                    <Button
                                      size="sm"
                                      variant="ghost"
                                      onClick={() => setEditingSegIdx(null)}
                                      className="h-7 rounded-lg px-2.5 text-xs"
                                    >
                                      Отмена
                                    </Button>
                                  </div>
                                </form>
                              ) : activeSearchQuery ? (
                                <p className="text-[14.5px] leading-[1.68] text-foreground/92">
                                  {renderHighlightedText(
                                    seg.text,
                                    activeSearchQuery,
                                    activeOccInSeg,
                                  )}
                                </p>
                              ) : hasFreshWords && segWords ? (
                                isPlayingNow ? (
                                  <ActiveSegmentWords words={segWords} />
                                ) : (
                                  <p className="text-[14.5px] leading-[1.68] text-foreground/92">
                                    {segWords.map((w, wi) => (
                                      <span
                                        key={wi}
                                        onClick={(e) => {
                                          e.stopPropagation();
                                          if (hasActiveTextSelection()) return;
                                          playClock.seek(w.start);
                                        }}
                                        className="rounded-xs transition-colors hover:bg-accent/15"
                                      >
                                        {w.text}
                                      </span>
                                    ))}
                                  </p>
                                )
                              ) : (
                                <p className="text-[14.5px] leading-[1.68] text-foreground/92">
                                  {seg.text}
                                </p>
                              )}
                              {isRelabelingSeg && (() => {
                                const runIndices: number[] = [idx];
                                for (let j = idx + 1; j < segments.length; j++) {
                                  if (segments[j].speaker === seg.speaker) {
                                    runIndices.push(j);
                                  } else {
                                    break;
                                  }
                                }
                                const q = relabelDraft.trim().toLowerCase();
                                const candidatesSet = new Set<string>();
                                const candidates: string[] = [];
                                for (const sp of summary.speakers) {
                                  if (!candidatesSet.has(sp)) {
                                    candidatesSet.add(sp);
                                    candidates.push(sp);
                                  }
                                }
                                for (const v of voices) {
                                  if (v.name && !candidatesSet.has(v.name)) {
                                    candidatesSet.add(v.name);
                                    candidates.push(v.name);
                                  }
                                }
                                const filteredCandidates = candidates.filter(
                                  (name) => !q || name.toLowerCase().includes(q),
                                );
                                const targetIndices =
                                  relabelScope === "run" ? runIndices : [idx];
                                return (
                                  <form
                                    onClick={(e) => e.stopPropagation()}
                                    onSubmit={(e) => {
                                      e.preventDefault();
                                      const next = relabelDraft.trim();
                                      if (next && next !== spkName) {
                                        relabelSegMut.mutate({
                                          indices: targetIndices,
                                          speaker: next,
                                        });
                                      }
                                    }}
                                    className="mt-2 space-y-2 rounded-xl border border-accent/40 bg-surface px-3 py-2.5 shadow-sm"
                                  >
                                    <div className="flex items-center justify-between gap-2">
                                      <span className="text-[11.5px] font-medium text-foreground">
                                        Кому назначить
                                      </span>
                                      <div className="flex items-center gap-1">
                                        {summary.has_audio && (
                                          <button
                                            type="button"
                                            onClick={() => playClock.seek(seg.start)}
                                            className="inline-flex items-center gap-1 rounded-md bg-accent/12 px-1.5 py-0.5 font-mono text-[10.5px] tabular-nums text-accent hover:bg-accent/22"
                                          >
                                            <Play className="h-2.5 w-2.5 fill-current" />
                                            {formatDuration(seg.start)}
                                          </button>
                                        )}
                                        <button
                                          type="button"
                                          aria-label="Закрыть смену спикера"
                                          onClick={() => setRelabelSegIdx(null)}
                                          className="rounded-md p-0.5 text-muted hover:bg-surface-secondary hover:text-foreground"
                                        >
                                          <X className="h-3.5 w-3.5" />
                                        </button>
                                      </div>
                                    </div>
                                    {runIndices.length > 1 && (
                                      <div className="inline-flex rounded-lg bg-surface-secondary/75 p-0.5 text-[11px]">
                                        <button
                                          type="button"
                                          onClick={() => setRelabelScope("one")}
                                          className={`rounded-md px-2 py-0.5 font-medium transition-colors ${
                                            relabelScope === "one"
                                              ? "bg-surface text-foreground shadow-2xs"
                                              : "text-muted hover:text-foreground"
                                          }`}
                                        >
                                          Только эта реплика
                                        </button>
                                        <button
                                          type="button"
                                          onClick={() => setRelabelScope("run")}
                                          className={`rounded-md px-2 py-0.5 font-medium transition-colors ${
                                            relabelScope === "run"
                                              ? "bg-surface text-foreground shadow-2xs"
                                              : "text-muted hover:text-foreground"
                                          }`}
                                        >
                                          Эта и следующие подряд ({runIndices.length})
                                        </button>
                                      </div>
                                    )}
                                    <div className="flex flex-wrap items-center gap-1.5">
                                      {filteredCandidates.slice(0, 14).map((sp) => (
                                        <button
                                          key={sp}
                                          type="button"
                                          disabled={relabelSegMut.isPending}
                                          onClick={() => {
                                            if (sp === spkName) {
                                              setRelabelSegIdx(null);
                                              return;
                                            }
                                            relabelSegMut.mutate({
                                              indices: targetIndices,
                                              speaker: sp,
                                            });
                                          }}
                                          className={`inline-flex items-center gap-1 rounded-full px-2 py-0.5 text-[11px] font-medium transition-colors ${
                                            sp === spkName
                                              ? "bg-accent text-accent-foreground"
                                              : "bg-surface-secondary text-foreground hover:bg-accent/15 hover:text-accent"
                                          }`}
                                        >
                                          <span
                                            className={`flex h-3.5 w-3.5 shrink-0 items-center justify-center rounded-full text-[8px] font-semibold ${speakerBadgeClass(
                                              sp,
                                            )}`}
                                          >
                                            {sp.slice(0, 1).toUpperCase()}
                                          </span>
                                          <span>{sp}</span>
                                        </button>
                                      ))}
                                      <input
                                        type="text"
                                        autoFocus
                                        value={relabelDraft}
                                        onChange={(e) => setRelabelDraft(e.target.value)}
                                        onKeyDown={(e) => {
                                          if (e.key === "Escape") setRelabelSegIdx(null);
                                        }}
                                        placeholder="Найти или новое имя…"
                                        className="h-6.5 w-40 rounded-md border border-border bg-surface-secondary/60 px-2 text-[11.5px] text-foreground outline-none focus:border-accent"
                                      />
                                      {relabelDraft.trim() && (
                                        <Button
                                          size="sm"
                                          type="submit"
                                          disabled={relabelSegMut.isPending}
                                          className="h-6.5 rounded-md px-2.5 text-[11px]"
                                        >
                                          Назначить
                                        </Button>
                                      )}
                                    </div>
                                    <div className="border-t border-separator/50 pt-1.5">
                                      <button
                                        type="button"
                                        onClick={() => {
                                          setRelabelSegIdx(null);
                                          setSpeakersOpen(true);
                                        }}
                                        className="text-[11px] text-muted hover:text-accent"
                                      >
                                        Все реплики спикера в панели «Спикеры»
                                      </button>
                                    </div>
                                  </form>
                                );
                              })()}
                            </div>
                          </div>
                        </div>
                      </div>
                    );
                  })}
                </div>
              </div>
            )}
          </div>
        )}

        {/* Контент вкладки «Итоги» — 2 колонки: текст итогов слева, компактные ключевые наблюдения справа */}
        {cardTab === "summary" && (
          <div
            key={`sum-${recordingId}`}
            className="meet-panel-enter flex-1 overflow-y-auto px-6 py-5"
          >
            {(() => {
              const hasInsights = Boolean(analysis && analysis.insights.length > 0);
              return (
                <div
                  className={`mx-auto space-y-4 pb-6 ${
                    hasInsights ? "max-w-6xl" : "max-w-3xl"
                  }`}
                >
                  {aiMessage && (
                    <div className="flex items-center justify-between gap-2 rounded-xl border border-border/60 bg-surface-secondary px-3.5 py-2 text-xs text-foreground/90">
                      <span>{aiMessage}</span>
                      <button
                        type="button"
                        onClick={() => setAiMessage(null)}
                        className="text-muted hover:text-foreground"
                      >
                        <X className="h-3.5 w-3.5" />
                      </button>
                    </div>
                  )}

                  {recordingSlides.length > 0 && (
                    <div className="rounded-2xl border border-border/65 bg-surface-secondary/25 p-4">
                      <SlidesStrip
                        slides={recordingSlides}
                        recordingId={recordingId}
                        mediaPort={mediaPort}
                        mediaToken={mediaToken}
                        onSeek={(atS) => {
                          playClock.seekFor(recordingId, atS);
                          setCardTab("transcript");
                        }}
                        onAskAboutSlide={(slide) => {
                          setAssistantQuote(
                            `Слайд ${slide.filename} (${formatMmSs(slide.at_s)})${slide.caption ? `: ${slide.caption}` : ""}`,
                          );
                          setCardTab("assistant");
                        }}
                      />
                    </div>
                  )}

                  {recordingAgenda.length > 0 && (
                    <div className="rounded-2xl border border-border/65 bg-surface p-4 shadow-xs">
                      <div className="mb-2.5 flex items-center justify-between text-xs">
                        <span className="font-semibold text-foreground">Повестка встречи</span>
                        <span className="font-mono text-[11px] tabular-nums text-muted">
                          {recordingAgenda.filter((a) => a.done).length} из {recordingAgenda.length}
                        </span>
                      </div>
                      <ul className="space-y-1.5">
                        {recordingAgenda.map((item) => (
                          <li
                            key={item.id}
                            className="flex items-start gap-2 rounded-xl border border-border/50 bg-surface-secondary/30 px-3 py-2 text-xs"
                          >
                            <span
                              className={`mt-0.5 flex h-4 w-4 shrink-0 items-center justify-center rounded-full ${
                                item.done
                                  ? "bg-emerald-500 text-white"
                                  : "border border-border bg-surface text-transparent"
                              }`}
                            >
                              <Check className="h-2.5 w-2.5 stroke-[3]" />
                            </span>
                            <div className="min-w-0 flex-1">
                              <div className={item.done ? "text-foreground/85" : "text-foreground"}>
                                {item.text}
                              </div>
                              {(item.note || typeof item.at_s === "number") && (
                                <div className="mt-1 flex flex-wrap items-center gap-1.5 text-[11px] text-muted">
                                  {typeof item.at_s === "number" && (
                                    <button
                                      type="button"
                                      onClick={() => {
                                        playClock.seekFor(recordingId, item.at_s!);
                                        setCardTab("transcript");
                                      }}
                                      className="inline-flex items-center gap-0.5 rounded bg-accent/12 px-1.5 py-0.5 font-mono text-[10px] text-accent hover:bg-accent/20"
                                    >
                                      <Play className="h-2 w-2 fill-current" />
                                      {formatMmSs(item.at_s)}
                                    </button>
                                  )}
                                  {item.note && <span>{item.note}</span>}
                                </div>
                              )}
                            </div>
                          </li>
                        ))}
                      </ul>
                    </div>
                  )}

                  {detail.summary_md ? (
                    <div
                      className={
                        hasInsights
                          ? "grid grid-cols-1 items-start gap-5 lg:grid-cols-[minmax(0,1fr)_296px] xl:grid-cols-[minmax(0,1fr)_336px]"
                          : "block"
                      }
                    >
                      <article className="min-w-0 rounded-2xl border border-border/65 bg-surface p-6 shadow-xs">
                        <MarkdownView
                          content={linkJiraMarkdown(
                            detail.summary_md,
                            jiraExport?.jira_base_url,
                            jiraExport?.jira_projects,
                            jiraExport?.jira_project_aliases,
                          )}
                        />
                      </article>

                      {hasInsights && analysis && (
                        <aside className="min-w-0 space-y-2 lg:sticky lg:top-0">
                          <h3 className="flex items-center gap-1.5 px-1 text-[10.5px] font-semibold uppercase tracking-wider text-accent">
                            <Sparkles className="h-3 w-3" />
                            Ключевые наблюдения
                            <span className="font-mono text-[10px] font-normal text-muted">
                              {analysis.insights.length}
                            </span>
                          </h3>
                          <div className="grid grid-cols-1 gap-2 sm:grid-cols-2 lg:grid-cols-1">
                            {analysis.insights.map((ins, i) => {
                              const firstRef = ins.refs?.[0];
                              const refSeg =
                                typeof firstRef === "number" ? segments[firstRef] : undefined;
                              const kindMeta =
                                PHRASE_TYPE_LABELS[normalizePhraseType(ins.kind)];
                              return (
                                <div
                                  key={ins.id ?? i}
                                  className="group/ins flex flex-col gap-1.5 rounded-xl border border-border/60 bg-surface-secondary/45 px-3 py-2.5 text-[12px] leading-snug text-foreground/92 shadow-2xs transition-all duration-150 hover:border-accent/40 hover:bg-surface-secondary/75"
                                >
                                  <div className="flex items-center justify-between gap-1.5">
                                    <div className="flex min-w-0 items-center gap-1.5">
                                      {kindMeta && (
                                        <span
                                          className={`inline-flex shrink-0 rounded-full px-1.5 py-0.5 text-[9.5px] font-medium leading-none ${kindMeta.className}`}
                                        >
                                          {kindMeta.label}
                                        </span>
                                      )}
                                      {refSeg && typeof firstRef === "number" && (
                                        <button
                                          type="button"
                                          onClick={() => jumpToSegment(firstRef)}
                                          className="inline-flex shrink-0 items-center gap-0.5 rounded-md bg-accent/12 px-1.5 py-0.5 font-mono text-[10px] font-medium leading-none tabular-nums text-accent transition-colors hover:bg-accent/22"
                                        >
                                          <Play className="h-2 w-2 fill-current" />
                                          {formatDuration(refSeg.start)}
                                        </button>
                                      )}
                                    </div>
                                    <button
                                      type="button"
                                      onClick={() => {
                                        setAssistantQuote(ins.text);
                                        setCardTab("assistant");
                                      }}
                                      className="inline-flex shrink-0 items-center gap-0.5 rounded-md px-1.5 py-0.5 text-[10.5px] font-medium leading-none text-muted opacity-0 transition-opacity hover:bg-surface hover:text-accent group-hover/ins:opacity-100 focus-visible:opacity-100"
                                    >
                                      <Sparkles className="h-2.5 w-2.5" />
                                      Спросить
                                    </button>
                                  </div>
                                  <p className="text-[12px] leading-snug text-foreground/92">
                                    {ins.text}
                                  </p>
                                  {ins.why && (
                                    <p className="text-[11px] leading-snug text-muted">
                                      {ins.why}
                                    </p>
                                  )}
                                </div>
                              );
                            })}
                          </div>
                        </aside>
                      )}
                    </div>
                  ) : (
                    <div className="flex flex-col items-center justify-center gap-2.5 py-24 text-center">
                      <div className="flex h-12 w-12 items-center justify-center rounded-2xl border border-border/60 bg-surface-secondary/70 text-muted">
                        <Sparkles className="h-5 w-5" />
                      </div>
                      <p className="text-sm font-semibold text-foreground">
                        Итоги встречи пока не сформированы
                      </p>
                      <p className="max-w-sm text-xs leading-relaxed text-muted">
                        {summary.has_transcript
                          ? "Нажмите «Сформировать итоги», чтобы собрать решения, задачи и открытые вопросы со ссылками на моменты записи."
                          : "Сначала расшифруйте запись — после этого здесь можно будет собрать итоги."}
                      </p>
                    </div>
                  )}
                </div>
              );
            })()}
          </div>
        )}

        {cardTab === "assistant" && (
          <div key={`asst-${recordingId}`} className="meet-panel-enter flex min-h-0 flex-1 flex-col">
            <AssistantTab
              recordingId={recordingId}
              chat={detail.chat}
              quote={assistantQuote}
              onClearQuote={() => setAssistantQuote(null)}
            />
          </div>
        )}

        {agentOpened && (
          <div
            key={`agent-${recordingId}`}
            className={
              cardTab === "agent"
                ? "meet-panel-enter flex min-h-0 flex-1 flex-col"
                : "hidden"
            }
          >
            <Suspense
              fallback={
                <div className="flex flex-1 items-center justify-center">
                  <Spinner size="md" />
                </div>
              }
            >
              <AgentTab recordingId={recordingId} />
            </Suspense>
          </div>
        )}

        {/* Стеклянный нижний док-плеер (как в 0.6.8 / Spotify / YouTube — всегда под рукой!) */}
        {summary.has_audio && (
          <AudioPlayer
            recordingId={recordingId}
            durationFallback={summary.duration_s}
            tracks={summary.tracks}
            mediaPort={mediaPort}
            mediaToken={mediaToken}
            analysis={analysis}
            segments={segments}
          />
        )}
      </main>

      <Suspense fallback={null}>
        {speakersOpen && (
          <SpeakersDrawer
            recordingId={recordingId}
            open={speakersOpen}
            hasAudio={summary.has_audio}
            segments={segments}
            onOpenRediarize={() => setRediarizeOpen(true)}
            onClose={() => setSpeakersOpen(false)}
          />
        )}

        {textFixOpen && (
          <TextFixDialog
            open={textFixOpen}
            recordingId={recordingId}
            segments={segments}
            hasAudio={summary.has_audio}
            initialFind={textFixInitial}
            targetSegIdx={textFixSegIdx}
            onOpenChange={(open) => {
              setTextFixOpen(open);
              if (!open) setTextFixSegIdx(null);
            }}
            onApplied={refreshCard}
          />
        )}

        {rediarizeOpen && (
          <RediarizeDialog
            open={rediarizeOpen}
            recordingId={recordingId}
            defaultThreshold={voiceThreshold}
            currentSpeakerCount={summary.speakers.length}
            hasAudio={summary.has_audio}
            segments={segments}
            onOpenChange={setRediarizeOpen}
            onUpdated={refreshCard}
          />
        )}

        {improveOpen && (
          <ImproveDialog
            open={improveOpen}
            recordingId={recordingId}
            hasAudio={summary.has_audio}
            onOpenChange={setImproveOpen}
            onApplied={refreshCard}
          />
        )}
      </Suspense>

      {selPill && cardTab === "transcript" && (
        <button
          type="button"
          onMouseDown={(e) => e.preventDefault()}
          onClick={() => {
            const p = selPill;
            setSelPill(null);
            setTextFixInitial(p.text);
            setTextFixSegIdx(p.segIdx);
            setTextFixOpen(true);
          }}
          style={{ top: selPill.top, left: selPill.left }}
          className="meet-popover fixed z-40 inline-flex items-center gap-1.5 rounded-full border border-accent/45 bg-surface/96 px-3 py-1 text-xs font-medium text-foreground shadow-lg backdrop-blur-md transition-colors hover:bg-accent hover:text-accent-foreground"
        >
          <Replace className="h-3 w-3" />
          Исправить…
        </button>
      )}

      <ConfirmDialog
        open={resummaryConfirmOpen}
        onOpenChange={(open) => {
          setResummaryConfirmOpen(open);
          if (!open) setPendingSummaryTarget(undefined);
        }}
        title={
          pendingSummaryTarget?.label
            ? `Пересобрать итоги через ${pendingSummaryTarget.label}?`
            : "Пересобрать итоги встречи?"
        }
        description="Текущий текст итогов будет заменён новым вариантом от ИИ. Файлы, уже выгруженные в базу знаний, не изменятся до повторной выгрузки."
        confirmLabel="Пересобрать итоги"
        pending={summaryMut.isPending}
        onConfirm={() => summaryMut.mutate(pendingSummaryTarget)}
      />

      <ConfirmDialog
        open={retranscribeConfirmOpen}
        onOpenChange={setRetranscribeConfirmOpen}
        title="Перерасшифровать запись?"
        description="Текущая расшифровка и ручные правки текста будут заменены новой расшифровкой."
        confirmLabel="Перерасшифровать"
        pending={transcribeMut.isPending}
        onConfirm={() => transcribeMut.mutate()}
      />

      <ConfirmDialog
        open={reanalyzeConfirmOpen}
        onOpenChange={setReanalyzeConfirmOpen}
        title="Переанализировать встречу?"
        description="Текущие главы, оценки важности и ключевые наблюдения будут пересчитаны заново."
        confirmLabel="Переанализировать"
        pending={analysisMut.isPending}
        onConfirm={() =>
          analysisMut.mutate(
            toolsRunTarget.provider || toolsRunTarget.model
              ? toolsRunTarget
              : undefined,
          )
        }
      />

      <ConfirmDialog
        open={deleteConfirmOpen}
        onOpenChange={setDeleteConfirmOpen}
        title="Удалить встречу?"
        description={`Встреча «${summary.title}», её аудиозапись и расшифровка будут удалены навсегда.`}
        confirmLabel="Удалить встречу"
        destructive
        pending={deleteRecMut.isPending}
        onConfirm={() => deleteRecMut.mutate()}
      />
    </div>
  );
}
