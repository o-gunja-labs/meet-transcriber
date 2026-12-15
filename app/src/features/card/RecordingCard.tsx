import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { Button } from "../../components/ui/button";
import { Checkbox } from "../../components/ui/checkbox";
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
import { useVirtualizer } from "@tanstack/react-virtual";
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
import { MarkdownView } from "../../components/MarkdownView";
import {
  CATEGORY_LABELS,
  PHRASE_TYPE_LABELS,
  categoryLabel,
  formatDateFull,
  formatDuration,
  formatShortDuration,
  speakerBadgeClass,
} from "../../lib/format";
import { api } from "../../lib/ipc";
import { useJobsStore } from "../../lib/jobsStore";
import { playClock, usePlayTime, useUiStore, type CardTab } from "../../lib/store";
import type { Chapter, Segment } from "../../lib/types";
import { AssistantTab } from "./AssistantTab";
import { AudioPlayer } from "./AudioPlayer";
import { SpeakersDrawer } from "./SpeakersDrawer";

interface Props {
  recordingId: string;
  mediaPort: number;
  mediaToken: string;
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

function downloadBlob(content: string, filename: string, mime: string) {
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

export function RecordingCard({ recordingId, mediaPort, mediaToken }: Props) {
  const qc = useQueryClient();
  const cardTab = useUiStore((s) => s.cardTab);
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
  const [copiedSegIdx, setCopiedSegIdx] = useState<number | null>(null);
  const [copiedSummary, setCopiedSummary] = useState(false);
  const [assistantQuote, setAssistantQuote] = useState<string | null>(null);
  const [aiMessage, setAiMessage] = useState<string | null>(null);
  const [speakersOpen, setSpeakersOpen] = useState(false);
  const [exportNotice, setExportNotice] = useState<string | null>(null);
  const [deleteConfirmOpen, setDeleteConfirmOpen] = useState(false);
  const [retranscribeConfirmOpen, setRetranscribeConfirmOpen] = useState(false);
  const [reanalyzeConfirmOpen, setReanalyzeConfirmOpen] = useState(false);
  const [rediarizeConfirmOpen, setRediarizeConfirmOpen] = useState(false);
  const [resummaryConfirmOpen, setResummaryConfirmOpen] = useState(false);
  const [followPlayback, setFollowPlayback] = useState(true);
  const [textFixOpen, setTextFixOpen] = useState(false);
  const [fixFind, setFixFind] = useState("");
  const [fixReplace, setFixReplace] = useState("");
  const [fixSaveRule, setFixSaveRule] = useState(false);
  const [fixNotice, setFixNotice] = useState<string | null>(null);
  const [searchOpen, setSearchOpen] = useState(false);
  const [searchQuery, setSearchQuery] = useState("");
  const [activeMatchIdx, setActiveMatchIdx] = useState(0);
  const searchInputRef = useRef<HTMLInputElement>(null);
  const selectRecording = useUiStore((s) => s.selectRecording);
  const activeJob = useJobsStore((s) => s.jobs[recordingId]);
  const isJobRunning =
    activeJob?.status === "queued" || activeJob?.status === "running";

  const transcribeMut = useMutation({
    mutationFn: () => api.transcribeRecording(recordingId),
    onSuccess: (job) => useJobsStore.getState().upsertJob(job),
  });

  const rediarizeMut = useMutation({
    mutationFn: () => api.rediarizeRecording(recordingId),
    onSuccess: (job) => {
      useJobsStore.getState().upsertJob(job);
      showToast("Запущено переразделение спикеров", "info");
    },
    onError: (e) => setAiMessage(String(e)),
  });

  const refreshCard = () => {
    qc.invalidateQueries({ queryKey: ["recording-detail", recordingId] });
    qc.invalidateQueries({ queryKey: ["recordings"] });
  };

  const summaryMut = useMutation({
    mutationFn: () => api.generateSummary(recordingId),
    onSuccess: () => {
      setAiMessage(null);
      refreshCard();
    },
    onError: (e) => setAiMessage(String(e)),
  });

  const analysisMut = useMutation({
    mutationFn: () => api.generateAnalysis(recordingId),
    onSuccess: () => {
      setAiMessage(null);
      refreshCard();
    },
    onError: (e) => setAiMessage(String(e)),
  });

  const titleMut = useMutation({
    mutationFn: () => api.generateTitle(recordingId),
    onSuccess: () => {
      setAiMessage(null);
      refreshCard();
    },
    onError: (e) => setAiMessage(String(e)),
  });

  const improveMut = useMutation({
    mutationFn: () => api.improveTranscript(recordingId),
    onSuccess: (n) => {
      setAiMessage(
        n > 0
          ? `Улучшено реплик: ${n}`
          : "Термины и текст уже аккуратные, правок не потребовалось",
      );
      refreshCard();
    },
    onError: (e) => setAiMessage(String(e)),
  });

  const exportKbMut = useMutation({
    mutationFn: () => api.exportToKb(recordingId, false),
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
    titleMut.isPending ||
    improveMut.isPending;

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

  const textFixMut = useMutation({
    mutationFn: () =>
      api.applyTextFix(recordingId, fixFind, fixReplace, fixSaveRule),
    onSuccess: (count) => {
      setFixNotice(
        count > 0
          ? `Заменено в репликах: ${count}`
          : "Совпадений в этой расшифровке не найдено",
      );
      if (count > 0) {
        refreshCard();
      }
      if (fixSaveRule) {
        qc.invalidateQueries({ queryKey: ["replacements"] });
      }
    },
    onError: (e) => setFixNotice(String(e)),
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
    const map = new Map<number, Chapter>();
    for (const ch of analysis?.chapters ?? []) {
      map.set(ch.start_i, ch);
    }
    return map;
  }, [analysis]);

  const visibleSegments = useMemo(() => {
    const out: {
      idx: number;
      seg: Segment;
      chapter?: Chapter;
      sameAsPrevSpeaker: boolean;
    }[] = [];
    for (let i = 0; i < segments.length; i++) {
      const seg = segments[i];
      if (onlyImportant) {
        const imp = analysis?.importance[String(i)] ?? 0;
        if (imp < 0.65) continue;
      }
      if (phraseTypeFilter) {
        const pt = analysis?.phrase_types[String(i)];
        if (pt !== phraseTypeFilter) continue;
      }
      if (speakerFilter && seg.speaker !== speakerFilter) {
        continue;
      }
      const chapter = chapterBySeg.get(i);
      const prev = out[out.length - 1];
      const sameAsPrevSpeaker = Boolean(
        !chapter &&
          prev &&
          prev.seg.speaker === seg.speaker &&
          seg.start - prev.seg.end < 45,
      );
      out.push({ idx: i, seg, chapter, sameAsPrevSpeaker });
    }
    return out;
  }, [analysis, chapterBySeg, onlyImportant, phraseTypeFilter, segments, speakerFilter]);

  const availablePhraseTypes = useMemo(() => {
    if (!analysis) return [];
    const counts = new Map<string, number>();
    for (const pt of Object.values(analysis.phrase_types)) {
      counts.set(pt, (counts.get(pt) ?? 0) + 1);
    }
    return Array.from(counts.entries());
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
  const virtualizer = useVirtualizer({
    count: visibleSegments.length,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => 74,
    overscan: 14,
  });
  const virtualizerRef = useRef(virtualizer);
  virtualizerRef.current = virtualizer;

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
    setAiMessage(null);
    setExportNotice(null);
  }, [recordingId]);

  useEffect(() => {
    setActiveMatchIdx(0);
  }, [activeSearchQuery]);

  useEffect(() => {
    if (cardTab !== "transcript" || !activeSearchQuery || searchMatches.length === 0) {
      return;
    }
    const target = searchMatches[safeMatchIdx];
    if (!target) return;
    virtualizerRef.current.scrollToIndex(target.visibleRowIdx, { align: "center" });
  }, [activeSearchQuery, cardTab, safeMatchIdx, searchMatches]);

  const goNextMatch = useCallback(() => {
    if (searchMatches.length === 0) return;
    const next = (safeMatchIdx + 1) % searchMatches.length;
    setActiveMatchIdx(next);
    virtualizerRef.current.scrollToIndex(searchMatches[next].visibleRowIdx, {
      align: "center",
    });
  }, [safeMatchIdx, searchMatches]);

  const goPrevMatch = useCallback(() => {
    if (searchMatches.length === 0) return;
    const prev = (safeMatchIdx - 1 + searchMatches.length) % searchMatches.length;
    setActiveMatchIdx(prev);
    virtualizerRef.current.scrollToIndex(searchMatches[prev].visibleRowIdx, {
      align: "center",
    });
  }, [safeMatchIdx, searchMatches]);

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (cardTab !== "transcript" || segments.length === 0) return;
      if (!(e.metaKey || e.ctrlKey) || e.altKey || e.shiftKey) return;
      if (e.key.toLowerCase() !== "f") return;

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
      setSearchOpen(true);
      requestAnimationFrame(() => {
        searchInputRef.current?.focus();
        searchInputRef.current?.select();
      });
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [cardTab, segments.length]);

  const playTime = usePlayTime();

  const activePlayingRowIdx = useMemo(() => {
    if (playTime <= 0 || cardTab !== "transcript") return -1;
    return visibleSegments.findIndex(
      ({ seg }) => playTime >= seg.start && playTime <= seg.end + 0.15,
    );
  }, [cardTab, playTime, visibleSegments]);

  const lastFollowedIdxRef = useRef(-1);
  useEffect(() => {
    if (!followPlayback || activePlayingRowIdx < 0) return;
    if (activePlayingRowIdx === lastFollowedIdxRef.current) return;
    lastFollowedIdxRef.current = activePlayingRowIdx;
    virtualizerRef.current.scrollToIndex(activePlayingRowIdx, { align: "auto" });
  }, [activePlayingRowIdx, followPlayback]);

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
        virtualizerRef.current.scrollToIndex(segIdx, { align: "center" });
      });
    },
    [segments, setCardTab, setOnlyImportant, setPhraseTypeFilter, setSpeakerFilter],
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
    downloadBlob(
      lines.join("\n"),
      `${sanitizeFilename(summary.title, recordingId)}.md`,
      "text/markdown;charset=utf-8",
    );
  };

  const handleExportTxt = () => {
    const text = segments
      .map((seg) => `[${formatMmSs(seg.start)}] ${seg.speaker || "Собеседник"}: ${seg.text}`)
      .join("\n");
    downloadBlob(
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
    downloadBlob(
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

  const triggerAnalysis = () => {
    if (analysis) {
      setReanalyzeConfirmOpen(true);
    } else {
      analysisMut.mutate();
    }
  };

  const triggerSummary = () => {
    if (detail.summary_md) {
      setResummaryConfirmOpen(true);
    } else {
      summaryMut.mutate();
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
                <Button
                  size="sm"
                  variant={summary.kb_export_path ? "secondary" : "default"}
                  disabled={exportKbMut.isPending}
                  className="h-8 gap-1.5 rounded-xl px-3 text-xs shadow-2xs"
                  onClick={() => exportKbMut.mutate()}
                >
                  <BookUp className="h-3.5 w-3.5" />
                  {exportKbMut.isPending
                    ? "Выгружаю…"
                    : summary.kb_export_path
                      ? "Обновить в базе"
                      : "В базу знаний"}
                </Button>
              ) : summary.has_audio ? (
                <Button
                  size="sm"
                  variant="default"
                  disabled={isJobRunning || transcribeMut.isPending}
                  className="h-8 gap-1.5 rounded-xl px-3.5 text-xs shadow-2xs"
                  onClick={() => transcribeMut.mutate()}
                >
                  <RefreshCw
                    className={`h-3.5 w-3.5 ${isJobRunning ? "animate-spin" : ""}`}
                  />
                  Расшифровать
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
                <DropdownMenuContent align="end" className="w-60">
                  {summary.has_audio && summary.has_transcript && (
                    <DropdownMenuItem
                      disabled={isJobRunning || rediarizeMut.isPending}
                      onSelect={() => setRediarizeConfirmOpen(true)}
                    >
                      <Users className="h-3.5 w-3.5 text-muted" />
                      Переразделить на спикеров…
                    </DropdownMenuItem>
                  )}
                  {summary.has_audio && (
                    <DropdownMenuItem
                      disabled={isJobRunning || transcribeMut.isPending}
                      onSelect={triggerTranscribe}
                    >
                      <RefreshCw className="h-3.5 w-3.5 text-muted" />
                      {summary.has_transcript
                        ? "Перерасшифровать запись…"
                        : "Запустить расшифровку"}
                    </DropdownMenuItem>
                  )}
                  {summary.has_transcript && (
                    <DropdownMenuItem
                      disabled={aiBusy}
                      onSelect={() => improveMut.mutate()}
                    >
                      <Wand2 className="h-3.5 w-3.5 text-muted" />
                      {improveMut.isPending
                        ? "Улучшаю расшифровку…"
                        : "Улучшить расшифровку"}
                    </DropdownMenuItem>
                  )}
                  {summary.has_transcript && (
                    <DropdownMenuItem
                      disabled={aiBusy}
                      onSelect={triggerAnalysis}
                    >
                      <Layers className="h-3.5 w-3.5 text-muted" />
                      {analysisMut.isPending
                        ? "Анализирую…"
                        : analysis
                          ? "Переанализировать…"
                          : "Разбить на главы и важность"}
                    </DropdownMenuItem>
                  )}
                  {summary.has_transcript && (
                    <DropdownMenuItem
                      disabled={aiBusy}
                      onSelect={() => titleMut.mutate()}
                    >
                      <Sparkles className="h-3.5 w-3.5 text-muted" />
                      {titleMut.isPending
                        ? "Подбираю название…"
                        : "Предложить название"}
                    </DropdownMenuItem>
                  )}
                  <DropdownMenuItem
                    onSelect={() => {
                      setTitleDraft(summary.title);
                      setEditingTitle(true);
                    }}
                  >
                    <Pencil className="h-3.5 w-3.5 text-muted" />
                    Переименовать встречу
                  </DropdownMenuItem>
                  <DropdownMenuSeparator />
                  <DropdownMenuItem onSelect={() => api.openInFolder(recordingId)}>
                    <FolderOpen className="h-3.5 w-3.5 text-muted" />
                    Показать папку на диске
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

          {activeJob && (isJobRunning || activeJob.status === "failed") && (
            <div className="mt-3 space-y-1.5 rounded-xl border border-border/60 bg-surface/90 px-3.5 py-2.5 text-xs">
              <div className="flex items-center justify-between gap-2">
                <span
                  className={
                    activeJob.status === "failed"
                      ? "font-medium text-danger"
                      : "font-medium text-foreground"
                  }
                >
                  {activeJob.message}
                </span>
                {isJobRunning && (
                  <span className="font-mono tabular-nums text-muted">
                    {activeJob.percent}%
                  </span>
                )}
              </div>
              {isJobRunning && (
                <div className="h-1.5 w-full overflow-hidden rounded-full bg-surface-tertiary">
                  <div
                    style={{ width: `${activeJob.percent}%` }}
                    className="h-full rounded-full bg-accent transition-all duration-300"
                  />
                </div>
              )}
            </div>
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

            {cardTab === "transcript" && (
              <div className="flex flex-wrap items-center gap-1.5 pb-2">
                {availablePhraseTypes.map(([pt, count]) => {
                  const meta = PHRASE_TYPE_LABELS[pt] ?? {
                    label: pt,
                    className: "bg-surface-secondary text-muted",
                  };
                  const active = phraseTypeFilter === pt;
                  return (
                    <button
                      key={pt}
                      type="button"
                      onClick={() => setPhraseTypeFilter(active ? null : pt)}
                      className={`rounded-full px-2.5 py-0.5 text-[11px] font-medium transition-all ${
                        active
                          ? `${meta.className} ring-1 ring-current`
                          : "bg-surface-secondary/80 text-muted hover:text-foreground"
                      }`}
                    >
                      {meta.label} {count}
                    </button>
                  );
                })}
                {segments.length > 0 && (
                  <>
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
                    <Button
                      size="sm"
                      variant={textFixOpen ? "secondary" : "ghost"}
                      onClick={() => {
                        setTextFixOpen((v) => !v);
                        setFixNotice(null);
                      }}
                      className="h-7 gap-1.5 rounded-lg px-2.5 text-[11.5px] text-muted hover:text-foreground"
                    >
                      <Replace className="h-3.5 w-3.5" />
                      Заменить слово
                    </Button>
                  </>
                )}
              </div>
            )}
            {cardTab === "summary" && summary.has_transcript && (
              <div className="flex flex-wrap items-center gap-1.5 pb-2">
                <Button
                  size="sm"
                  variant={detail.summary_md ? "ghost" : "default"}
                  disabled={aiBusy}
                  onClick={triggerSummary}
                  className="h-7 gap-1.5 rounded-lg px-2.5 text-[11.5px]"
                >
                  <Sparkles className="h-3.5 w-3.5" />
                  {summaryMut.isPending
                    ? "Составляю…"
                    : detail.summary_md
                      ? "Пересобрать итоги"
                      : "Сформировать итоги"}
                </Button>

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
                      className="h-7 gap-1 rounded-lg px-2.5 text-[11.5px]"
                    >
                      Инструменты ИИ
                      <ChevronDown className="h-3.5 w-3.5 text-muted" />
                    </Button>
                  </DropdownMenuTrigger>
                  <DropdownMenuContent align="end" className="w-56">
                    <DropdownMenuItem onSelect={triggerAnalysis}>
                      <Layers className="h-3.5 w-3.5 text-muted" />
                      {analysisMut.isPending
                        ? "Анализирую…"
                        : analysis
                          ? "Переанализировать…"
                          : "Разбить на главы и важность"}
                    </DropdownMenuItem>
                    <DropdownMenuItem onSelect={() => improveMut.mutate()}>
                      <Wand2 className="h-3.5 w-3.5 text-muted" />
                      {improveMut.isPending
                        ? "Правлю термины…"
                        : "Улучшить термины и текст"}
                    </DropdownMenuItem>
                    <DropdownMenuItem onSelect={() => titleMut.mutate()}>
                      <Pencil className="h-3.5 w-3.5 text-muted" />
                      {titleMut.isPending
                        ? "Подбираю…"
                        : "Подобрать название встречи"}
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
          {cardTab === "transcript" && searchOpen && segments.length > 0 && (
            <div className="mb-3 flex flex-wrap items-center gap-2 rounded-xl border border-border/70 bg-surface/90 px-3 py-2 text-xs shadow-2xs">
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
                title="Закрыть (Esc)"
                className="ml-auto rounded-md p-1 text-muted hover:bg-surface-secondary hover:text-foreground"
              >
                <X className="h-3.5 w-3.5" />
              </button>
            </div>
          )}
          {cardTab === "transcript" && textFixOpen && (
            <form
              className="mb-3 flex flex-wrap items-center gap-2 rounded-xl border border-border/70 bg-surface/90 px-3 py-2 text-xs shadow-2xs"
              onSubmit={(e) => {
                e.preventDefault();
                if (fixFind.trim()) textFixMut.mutate();
              }}
            >
              <input
                autoFocus
                value={fixFind}
                onChange={(e) => setFixFind(e.target.value)}
                placeholder="Найти слово или фразу…"
                className="h-7 w-44 rounded-lg border border-border/70 bg-surface-secondary/50 px-2.5 text-xs outline-none focus:border-accent/60 focus:ring-2 focus:ring-accent/25"
              />
              <span className="text-muted">→</span>
              <input
                value={fixReplace}
                onChange={(e) => setFixReplace(e.target.value)}
                placeholder="Заменить на…"
                className="h-7 w-44 rounded-lg border border-border/70 bg-surface-secondary/50 px-2.5 text-xs outline-none focus:border-accent/60 focus:ring-2 focus:ring-accent/25"
              />
              <label className="flex cursor-pointer items-center gap-2 text-[11.5px] text-muted hover:text-foreground">
                <Checkbox
                  checked={fixSaveRule}
                  onCheckedChange={(v) => setFixSaveRule(Boolean(v))}
                />
                Запомнить на будущее
              </label>
              <Button
                size="sm"
                variant="default"
                type="submit"
                disabled={!fixFind.trim() || textFixMut.isPending}
                className="h-7 rounded-lg px-3 text-xs"
              >
                Заменить
              </Button>
              {fixNotice && (
                <span className="text-[11px] text-muted">{fixNotice}</span>
              )}
              <button
                type="button"
                onClick={() => setTextFixOpen(false)}
                aria-label="Закрыть панель замены"
                className="ml-auto rounded-md p-1 text-muted hover:bg-surface-secondary hover:text-foreground"
              >
                <X className="h-3.5 w-3.5" />
              </button>
            </form>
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
                    ? "Нажмите «Расшифровать» вверху справа — локальный движок обработает запись прямо на устройстве."
                    : "Снимите фильтр по спикеру, типу реплики или режиму «Только важное», чтобы увидеть весь диалог."}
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
              <div className="mx-auto max-w-3xl pb-6">
                <div
                  style={{
                    height: `${virtualizer.getTotalSize()}px`,
                    position: "relative",
                    width: "100%",
                  }}
                >
                  {virtualizer.getVirtualItems().map((vItem) => {
                    const { idx, seg, chapter, sameAsPrevSpeaker } =
                      visibleSegments[vItem.index];
                    const isPlayingNow =
                      playTime >= seg.start && playTime <= seg.end + 0.15;
                    const pt = analysis?.phrase_types[String(idx)];
                    const ptMeta = pt ? PHRASE_TYPE_LABELS[pt] : undefined;
                    const importance = analysis?.importance[String(idx)] ?? 0;
                    const segWords = detail.words?.[idx];
                    const isEditingSeg = editingSegIdx === idx;
                    const spkName = seg.speaker || "Собеседник";
                    const isCurrentSearchRow = currentMatch?.segIdx === idx;
                    const activeOccInSeg = isCurrentSearchRow
                      ? currentMatch.occIdx
                      : null;

                    return (
                      <div
                        key={idx}
                        data-index={vItem.index}
                        ref={virtualizer.measureElement}
                        style={{
                          position: "absolute",
                          top: 0,
                          left: 0,
                          width: "100%",
                          transform: `translateY(${vItem.start}px)`,
                        }}
                        className={sameAsPrevSpeaker ? "pb-0.5" : "pb-1.5 pt-1.5"}
                      >
                        {chapter && (
                          <div className="mb-3 mt-4 flex items-center gap-3 first:mt-0">
                            <span className="h-1.5 w-1.5 shrink-0 rounded-full bg-accent" />
                            <span className="text-[11.5px] font-semibold uppercase tracking-wider text-accent">
                              {chapter.title}
                            </span>
                            <div className="h-px flex-1 bg-separator/75" />
                            <span className="shrink-0 font-mono text-[11px] tabular-nums text-muted">
                              {formatDuration(seg.start)}
                            </span>
                          </div>
                        )}

                        <div
                          onClick={() => {
                            if (!isEditingSeg) playClock.seek(seg.start);
                          }}
                          className={`group relative grid cursor-pointer grid-cols-[56px_minmax(0,1fr)] gap-3 rounded-xl px-3 py-2 transition-colors ${
                            isPlayingNow
                              ? "bg-accent/10 ring-1 ring-accent/25"
                              : isCurrentSearchRow
                                ? "bg-amber-500/10 ring-1 ring-amber-500/30"
                                : importance >= 0.7
                                  ? "bg-amber-500/[0.06] ring-1 ring-amber-500/18 hover:bg-amber-500/[0.1]"
                                  : "hover:bg-surface-secondary/55"
                          }`}
                        >
                          {/* Левая таймлайн-колонка: время + живой эквалайзер при воспроизведении */}
                          <div className="flex flex-col items-end pt-0.5 select-none">
                            <span
                              className={`font-mono text-[11px] tabular-nums transition-colors ${
                                isPlayingNow
                                  ? "font-semibold text-accent"
                                  : "text-muted/75 group-hover:text-foreground/80"
                              }`}
                            >
                              {formatDuration(seg.start)}
                            </span>
                            {isPlayingNow && (
                              <div
                                aria-hidden="true"
                                className="mt-1.5 flex h-3 items-end gap-[2px]"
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

                          {/* Правая колонка: спикер (при смене) + текст + караоке */}
                          <div className="min-w-0">
                            {(!sameAsPrevSpeaker || ptMeta || importance >= 0.7) && (
                              <div className="mb-1 flex items-center gap-2">
                                {!sameAsPrevSpeaker && (
                                  <button
                                    type="button"
                                    onClick={(e) => {
                                      e.stopPropagation();
                                      setSpeakersOpen(true);
                                    }}
                                    title="Открыть панель спикеров"
                                    className="inline-flex items-center gap-1.5 text-xs font-semibold text-foreground transition-opacity hover:opacity-80"
                                  >
                                    <span
                                      className={`flex h-4.5 w-4.5 items-center justify-center rounded-full text-[9.5px] font-bold ${speakerBadgeClass(
                                        spkName,
                                      )}`}
                                    >
                                      {spkName.slice(0, 1).toUpperCase()}
                                    </span>
                                    <span>{spkName}</span>
                                  </button>
                                )}
                                {ptMeta && (
                                  <span
                                    className={`rounded-full px-2 py-0.5 text-[10px] font-medium ${ptMeta.className}`}
                                  >
                                    {ptMeta.label}
                                  </span>
                                )}
                                {importance >= 0.7 && (
                                  <span className="inline-flex items-center gap-1 rounded-full bg-amber-500/12 px-1.5 py-0.5 text-[10px] font-medium text-amber-600 dark:text-amber-400">
                                    <Sparkles className="h-2.5 w-2.5" />
                                    Важное
                                  </span>
                                )}
                                {seg.overlap && (
                                  <span className="rounded-full bg-surface-secondary px-1.5 py-0.5 text-[10px] text-muted">
                                    Нахлёст
                                  </span>
                                )}
                                {seg.uncertain && (
                                  <span className="rounded-full bg-amber-500/10 px-1.5 py-0.5 text-[10px] text-amber-700 dark:text-amber-300">
                                    Неточно
                                  </span>
                                )}
                              </div>
                            )}

                            {/* Плавающая пилюля действий при наведении */}
                            <div className="absolute right-2.5 top-1.5 flex items-center gap-0.5 rounded-lg border border-border/60 bg-surface/95 p-0.5 opacity-0 shadow-sm backdrop-blur-xs transition-opacity group-hover:opacity-100">
                              <button
                                type="button"
                                onClick={(e) => {
                                  e.stopPropagation();
                                  navigator.clipboard?.writeText(seg.text).catch(() => {});
                                  setCopiedSegIdx(idx);
                                  setTimeout(
                                    () =>
                                      setCopiedSegIdx((cur) =>
                                        cur === idx ? null : cur,
                                      ),
                                    1200,
                                  );
                                }}
                                title="Копировать реплику"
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
                                onClick={(e) => {
                                  e.stopPropagation();
                                  setSegDraft(seg.text);
                                  setEditingSegIdx(idx);
                                }}
                                title="Править текст реплики"
                                className="rounded-md p-1 text-muted hover:bg-surface-secondary hover:text-foreground"
                              >
                                <Pencil className="h-3 w-3" />
                              </button>
                              <button
                                type="button"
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

                            {isEditingSeg ? (
                              <form
                                onClick={(e) => e.stopPropagation()}
                                onSubmit={(e) => {
                                  e.preventDefault();
                                  editSegMut.mutate({ index: idx, text: segDraft });
                                }}
                                className="mt-1 space-y-2"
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
                              <p className="text-[14.5px] leading-[1.7] text-foreground/92">
                                {renderHighlightedText(
                                  seg.text,
                                  activeSearchQuery,
                                  activeOccInSeg,
                                )}
                              </p>
                            ) : segWords && segWords.length > 0 ? (
                              <p className="text-[14.5px] leading-[1.7] text-foreground/92">
                                {segWords.map((w, wi) => {
                                  const activeWord =
                                    isPlayingNow &&
                                    playTime >= w.start - 0.04 &&
                                    playTime <= w.end + 0.08;
                                  return (
                                    <span
                                      key={wi}
                                      onClick={(e) => {
                                        e.stopPropagation();
                                        playClock.seek(w.start);
                                      }}
                                      className={`rounded-xs transition-colors hover:bg-accent/15 ${
                                        activeWord
                                          ? "bg-accent/24 font-medium text-foreground"
                                          : ""
                                      }`}
                                    >
                                      {w.text}
                                    </span>
                                  );
                                })}
                              </p>
                            ) : (
                              <p className="text-[14.5px] leading-[1.7] text-foreground/92">
                                {seg.text}
                              </p>
                            )}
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

        {/* Контент вкладки «Итоги» — чистый документ в одной колонке */}
        {cardTab === "summary" && (
          <div
            key={`sum-${recordingId}`}
            className="meet-panel-enter flex-1 overflow-y-auto px-7 py-6"
          >
            <div className="mx-auto max-w-3xl space-y-5 pb-6">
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

              {detail.summary_md ? (
                <article className="space-y-5">
                  {analysis && analysis.insights.length > 0 && (
                    <section className="space-y-2.5">
                      <h3 className="flex items-center gap-1.5 px-1 text-[11px] font-semibold uppercase tracking-wider text-accent">
                        <Sparkles className="h-3.5 w-3.5" />
                        Ключевые наблюдения
                      </h3>
                      <div className="grid grid-cols-1 gap-2.5 md:grid-cols-2">
                        {analysis.insights.map((ins, i) => {
                          const firstRef = ins.refs?.[0];
                          const refSeg =
                            typeof firstRef === "number" ? segments[firstRef] : undefined;
                          const kindMeta = PHRASE_TYPE_LABELS[ins.kind];
                          return (
                            <div
                              key={ins.id ?? i}
                              className="group/ins flex flex-col justify-between gap-2.5 rounded-2xl border border-border/65 bg-surface-secondary/45 p-3.5 text-[13px] leading-relaxed text-foreground/92 shadow-2xs transition-colors hover:border-accent/40 hover:bg-surface-secondary/70"
                            >
                              <div className="space-y-1.5">
                                {kindMeta && (
                                  <span
                                    className={`inline-flex rounded-full px-2 py-0.5 text-[10px] font-medium ${kindMeta.className}`}
                                  >
                                    {kindMeta.label}
                                  </span>
                                )}
                                <p>{ins.text}</p>
                                {ins.why && (
                                  <p className="text-[11.5px] leading-snug text-muted">
                                    {ins.why}
                                  </p>
                                )}
                              </div>
                              <div className="flex items-center justify-between gap-2 pt-0.5">
                                {refSeg && typeof firstRef === "number" ? (
                                  <button
                                    type="button"
                                    onClick={() => jumpToSegment(firstRef)}
                                    className="inline-flex items-center gap-1 rounded-md bg-accent/12 px-2 py-0.5 font-mono text-[11px] font-medium tabular-nums text-accent transition-colors hover:bg-accent/22"
                                  >
                                    <Play className="h-2.5 w-2.5 fill-current" />
                                    {formatDuration(refSeg.start)}
                                  </button>
                                ) : (
                                  <span />
                                )}
                                <button
                                  type="button"
                                  onClick={() => {
                                    setAssistantQuote(ins.text);
                                    setCardTab("assistant");
                                  }}
                                  className="inline-flex items-center gap-1 rounded-md px-1.5 py-0.5 text-[11px] font-medium text-muted opacity-0 transition-opacity hover:bg-surface hover:text-accent group-hover/ins:opacity-100 focus-visible:opacity-100"
                                >
                                  <Sparkles className="h-3 w-3" />
                                  Спросить
                                </button>
                              </div>
                            </div>
                          );
                        })}
                      </div>
                    </section>
                  )}
                  <div className="rounded-2xl border border-border/65 bg-surface p-7 shadow-xs">
                    <MarkdownView content={detail.summary_md} />
                  </div>
                </article>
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
                      ? "Нажмите «Сформировать итоги», чтобы ИИ собрал решения, задачи и открытые вопросы с кликабельными таймкодами."
                      : "Сначала расшифруйте запись, затем здесь появятся структурированные итоги."}
                  </p>
                </div>
              )}
            </div>
          </div>
        )}

        {cardTab === "assistant" && (
          <AssistantTab
            recordingId={recordingId}
            chat={detail.chat}
            quote={assistantQuote}
            onClearQuote={() => setAssistantQuote(null)}
          />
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

      <SpeakersDrawer
        recordingId={recordingId}
        open={speakersOpen}
        hasAudio={summary.has_audio}
        segments={segments}
        onClose={() => setSpeakersOpen(false)}
      />

      <ConfirmDialog
        open={rediarizeConfirmOpen}
        onOpenChange={setRediarizeConfirmOpen}
        title="Переразделить спикеров?"
        description="Разметка спикеров будет пересчитана заново без повторной расшифровки текста. Несохранённые в базе голосов имена могут быть заменены."
        confirmLabel="Переразделить"
        pending={rediarizeMut.isPending}
        onConfirm={() => rediarizeMut.mutate()}
      />

      <ConfirmDialog
        open={resummaryConfirmOpen}
        onOpenChange={setResummaryConfirmOpen}
        title="Пересобрать итоги встречи?"
        description="Текущий текст итогов будет заменён новым вариантом от ИИ. Файлы, уже выгруженные в базу знаний, не изменятся до повторной выгрузки."
        confirmLabel="Пересобрать итоги"
        pending={summaryMut.isPending}
        onConfirm={() => summaryMut.mutate()}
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
        onConfirm={() => analysisMut.mutate()}
      />

      <ConfirmDialog
        open={deleteConfirmOpen}
        onOpenChange={setDeleteConfirmOpen}
        title="Удалить встречу с диска?"
        description={`Встреча «${summary.title}», её аудиодорожки и расшифровка будут удалены без возможности восстановления.`}
        confirmLabel="Удалить встречу"
        destructive
        pending={deleteRecMut.isPending}
        onConfirm={() => deleteRecMut.mutate()}
      />
    </div>
  );
}
