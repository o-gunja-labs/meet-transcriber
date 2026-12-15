import { useMemo, useRef, useState } from "react";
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
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useVirtualizer } from "@tanstack/react-virtual";
import {
  BookUp,
  Calendar,
  Check,
  ChevronDown,
  Clock,
  Copy,
  FileText,
  Folder,
  FolderOpen,
  Layers,
  MessageSquare,
  MoreHorizontal,
  Pencil,
  RefreshCw,
  Replace,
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

export function RecordingCard({ recordingId, mediaPort, mediaToken }: Props) {
  const qc = useQueryClient();
  const cardTab = useUiStore((s) => s.cardTab);
  const setCardTab = useUiStore((s) => s.setCardTab);
  const onlyImportant = useUiStore((s) => s.onlyImportant);
  const phraseTypeFilter = useUiStore((s) => s.phraseTypeFilter);
  const setPhraseTypeFilter = useUiStore((s) => s.setPhraseTypeFilter);
  const speakerFilter = useUiStore((s) => s.transcriptSpeakerFilter);
  const setSpeakerFilter = useUiStore((s) => s.setTranscriptSpeakerFilter);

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
  const [textFixOpen, setTextFixOpen] = useState(false);
  const [fixFind, setFixFind] = useState("");
  const [fixReplace, setFixReplace] = useState("");
  const [fixSaveRule, setFixSaveRule] = useState(false);
  const [fixNotice, setFixNotice] = useState<string | null>(null);
  const selectRecording = useUiStore((s) => s.selectRecording);
  const activeJob = useJobsStore((s) => s.jobs[recordingId]);
  const isJobRunning =
    activeJob?.status === "queued" || activeJob?.status === "running";

  const transcribeMut = useMutation({
    mutationFn: () => api.transcribeRecording(recordingId),
    onSuccess: (job) => useJobsStore.getState().upsertJob(job),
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
      refreshCard();
    },
    onError: (e) => setExportNotice(String(e)),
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
    const out: { idx: number; seg: Segment; chapter?: Chapter }[] = [];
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
      out.push({ idx: i, seg, chapter: chapterBySeg.get(i) });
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
    estimateSize: () => 82,
    overscan: 12,
  });

  const playTime = usePlayTime();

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

  return (
    <div className="flex h-full min-w-0 flex-1 overflow-hidden bg-background">
      <main className="flex h-full min-w-0 flex-1 flex-col bg-background">
        {/* Шапка карточки с чёткой визуальной иерархией */}
        <header
          data-tauri-drag-region
          className="flex flex-col gap-3 border-b border-separator/70 bg-background px-6 pb-3.5 pt-8"
        >
          {/* Строка 1: Заголовок + ключевые действия */}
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
                    className="w-full max-w-xl rounded-xl border border-accent/60 bg-surface px-3 py-1 text-[19px] font-semibold tracking-tight text-foreground outline-none ring-2 ring-accent/25"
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
                <div className="group flex items-center gap-1.5">
                  <h2
                    onDoubleClick={() => {
                      setTitleDraft(summary.title);
                      setEditingTitle(true);
                    }}
                    title="Двойной клик для переименования"
                    className="truncate text-[21px] font-semibold leading-snug tracking-tight text-foreground"
                  >
                    {summary.title}
                  </h2>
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

              {/* Строка 2: Метаданные (дата, длительность, категория, группа) */}
              <div className="mt-2 flex flex-wrap items-center gap-2 text-xs text-muted">
                <span className="inline-flex items-center gap-1.5 text-foreground/75">
                  <Calendar className="h-3.5 w-3.5 text-muted" />
                  {formatDateFull(summary.started_at)}
                </span>

                <span className="inline-flex items-center gap-1 rounded-lg bg-surface-secondary/80 px-2 py-0.5 font-mono text-[11px] tabular-nums text-foreground/80">
                  <Clock className="h-3 w-3 text-muted" />
                  {formatShortDuration(summary.duration_s)}
                </span>

                <SelectField
                  compact
                  aria-label="Категория встречи"
                  value={summary.category_id ?? ""}
                  onValueChange={(v) => categoryMut.mutate(v || null)}
                  options={categoryOptions}
                  icon={<Tag className="h-3 w-3" />}
                  className="max-w-[160px] border-border/60 bg-surface-secondary/60 hover:bg-surface-secondary"
                />

                {(groups.length > 0 || summary.group_id) && (
                  <SelectField
                    compact
                    aria-label="Группа встречи"
                    value={summary.group_id ?? ""}
                    onValueChange={(v) => groupMut.mutate(v || null)}
                    options={groupOptions}
                    icon={<Folder className="h-3 w-3" />}
                    className="max-w-[160px] border-border/60 bg-surface-secondary/60 hover:bg-surface-secondary"
                  />
                )}
              </div>

              {/* Строка 3: Стек спикеров (как в 0.6.8) — стопка аватарок + имена текстом */}
              {summary.speakers.length > 0 && (
                <div className="mt-2 flex flex-wrap items-center gap-2.5">
                  <div className="flex items-center -space-x-1.5">
                    {summary.speakers.slice(0, 5).map((spk) => {
                      const isSelected = speakerFilter === spk;
                      const role = roleBySpeaker.get(spk);
                      return (
                        <button
                          key={spk}
                          type="button"
                          onClick={() =>
                            setSpeakerFilter(isSelected ? null : spk)
                          }
                          title={
                            role
                              ? `${spk} (${role}) — нажмите для фильтрации реплик`
                              : `${spk} — нажмите для фильтрации реплик`
                          }
                          className={`relative flex h-6 w-6 items-center justify-center rounded-full text-[10px] font-semibold ring-2 ring-background transition-transform hover:z-10 hover:scale-110 ${speakerBadgeClass(
                            spk,
                          )} ${
                            isSelected
                              ? "z-10 scale-110 ring-accent"
                              : speakerFilter
                                ? "opacity-45 hover:opacity-90"
                                : ""
                          }`}
                        >
                          {spk.slice(0, 1).toUpperCase()}
                        </button>
                      );
                    })}
                    {summary.speakers.length > 5 && (
                      <button
                        type="button"
                        onClick={() => setSpeakersOpen(true)}
                        title="Открыть список всех спикеров"
                        className="relative flex h-6 w-6 items-center justify-center rounded-full bg-surface-secondary text-[10px] font-semibold text-muted ring-2 ring-background hover:text-foreground"
                      >
                        +{summary.speakers.length - 5}
                      </button>
                    )}
                  </div>

                  <button
                    type="button"
                    onClick={() => setSpeakersOpen(true)}
                    title="Открыть панель спикеров"
                    className="truncate text-xs text-muted transition-colors hover:text-foreground"
                  >
                    {summary.speakers.slice(0, 3).join(", ")}
                    {summary.speakers.length > 3
                      ? ` и ещё ${summary.speakers.length - 3}`
                      : ""}
                  </button>

                  {speakerFilter && (
                    <button
                      type="button"
                      onClick={() => setSpeakerFilter(null)}
                      className="inline-flex items-center gap-1 rounded-full bg-accent/12 px-2 py-0.5 text-[11px] font-medium text-accent hover:bg-accent/20"
                    >
                      Только: {speakerFilter}
                      <X className="h-3 w-3" />
                    </button>
                  )}
                </div>
              )}
            </div>

            {/* 3 чистых действия справа: главное + Спикеры + меню «Ещё» */}
            <div className="flex shrink-0 items-center gap-1.5">
              {summary.has_transcript ? (
                <Button
                  size="sm"
                  variant={summary.kb_export_path ? "secondary" : "default"}
                  disabled={exportKbMut.isPending}
                  className="h-8 gap-1.5 rounded-xl px-3 text-xs"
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
                  className="h-8 gap-1.5 rounded-xl px-3.5 text-xs"
                  onClick={() => transcribeMut.mutate()}
                >
                  <RefreshCw
                    className={`h-3.5 w-3.5 ${isJobRunning ? "animate-spin" : ""}`}
                  />
                  Расшифровать
                </Button>
              ) : null}

              {summary.has_transcript && (
                <Button
                  size="sm"
                  variant={speakersOpen ? "secondary" : "outline"}
                  className="h-8 gap-1.5 rounded-xl px-3 text-xs"
                  onClick={() => setSpeakersOpen((v) => !v)}
                >
                  <Users className="h-3.5 w-3.5" />
                  Спикеры
                  {summary.speakers.length > 0 && (
                    <span className="rounded-md bg-surface-tertiary/80 px-1.5 py-0 text-[10.5px] tabular-nums text-muted">
                      {summary.speakers.length}
                    </span>
                  )}
                </Button>
              )}

              <DropdownMenu>
                <DropdownMenuTrigger asChild>
                  <Button
                    size="icon"
                    variant="outline"
                    aria-label="Дополнительные действия"
                    className="h-8 w-8 rounded-xl text-muted hover:text-foreground"
                  >
                    <MoreHorizontal className="h-4 w-4" />
                  </Button>
                </DropdownMenuTrigger>
                <DropdownMenuContent align="end" className="w-52">
                  {summary.has_audio && (
                    <DropdownMenuItem
                      disabled={isJobRunning || transcribeMut.isPending}
                      onSelect={() => transcribeMut.mutate()}
                    >
                      <RefreshCw className="h-3.5 w-3.5 text-muted" />
                      {summary.has_transcript
                        ? "Перерасшифровать запись"
                        : "Запустить расшифровку"}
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

          {exportNotice && (
            <div className="flex items-center justify-between gap-2 rounded-xl border border-border/60 bg-surface-secondary/70 px-3 py-1.5 text-xs text-foreground/90">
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

          {/* Живая полоса прогресса расшифровки / переразделения */}
          {activeJob && (isJobRunning || activeJob.status === "failed") && (
            <div className="space-y-1.5 rounded-xl border border-border/60 bg-surface-secondary/70 px-3.5 py-2.5 text-xs">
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

          {/* Тактильный плеер */}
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

          {/* Вкладки карточки и фильтры реплик */}
          <div className="flex flex-wrap items-center justify-between gap-2 pt-0.5">
            <div className="inline-flex items-center gap-1 rounded-xl border border-border/50 bg-surface-secondary/65 p-0.5">
              {tabs.map((tab) => {
                const Icon = tab.icon;
                const active = cardTab === tab.id;
                return (
                  <button
                    key={tab.id}
                    type="button"
                    onClick={() => setCardTab(tab.id)}
                    className={`flex items-center gap-1.5 rounded-lg px-3 py-1.5 text-xs font-medium transition-all ${
                      active
                        ? "bg-surface text-foreground shadow-xs"
                        : "text-muted hover:text-foreground"
                    }`}
                  >
                    <Icon className="h-3.5 w-3.5" />
                    {tab.label}
                    {tab.count !== undefined && (
                      <span className="ml-0.5 text-[11px] tabular-nums text-muted">
                        {tab.count}
                      </span>
                    )}
                  </button>
                );
              })}
            </div>

            {cardTab === "transcript" && (
              <div className="flex flex-wrap items-center gap-1.5">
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
                      className={`rounded-lg px-2 py-1 text-[11px] font-medium transition-all ${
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
                )}
              </div>
            )}
          </div>

          {/* Компактная панель массовой замены слова по расшифровке (TextFix) */}
          {cardTab === "transcript" && textFixOpen && (
            <form
              className="flex flex-wrap items-center gap-2 rounded-xl border border-border/70 bg-surface-secondary/55 px-3 py-2 text-xs"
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
                className="h-7 w-44 rounded-lg border border-border/70 bg-surface px-2.5 text-xs outline-none focus:border-accent/60 focus:ring-2 focus:ring-accent/25"
              />
              <span className="text-muted">→</span>
              <input
                value={fixReplace}
                onChange={(e) => setFixReplace(e.target.value)}
                placeholder="Заменить на…"
                className="h-7 w-44 rounded-lg border border-border/70 bg-surface px-2.5 text-xs outline-none focus:border-accent/60 focus:ring-2 focus:ring-accent/25"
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
                className="ml-auto rounded-md p-1 text-muted hover:bg-surface hover:text-foreground"
              >
                <X className="h-3.5 w-3.5" />
              </button>
            </form>
          )}
        </header>

        {/* Контент вкладки «Расшифровка» — журнальная колонка чтения */}
        {cardTab === "transcript" && (
          <div ref={scrollRef} className="flex-1 overflow-y-auto px-6 py-5">
            {visibleSegments.length === 0 ? (
              <div className="mx-auto flex max-w-md flex-col items-center justify-center gap-2 py-20 text-center">
                <div className="flex h-11 w-11 items-center justify-center rounded-2xl bg-surface-secondary text-muted">
                  <FileText className="h-5 w-5" />
                </div>
                <p className="text-sm font-medium text-foreground">
                  {segments.length === 0
                    ? "Расшифровки ещё нет"
                    : "Нет реплик под выбранные фильтры"}
                </p>
                <p className="text-xs text-muted">
                  {segments.length === 0
                    ? "Нажмите «Расшифровать» вверху справа — локальный движок обработает запись прямо на устройстве."
                    : "Снимите фильтр по спикеру или типу реплики, чтобы увидеть весь диалог."}
                </p>
              </div>
            ) : (
              <div className="mx-auto max-w-3xl">
                <div
                  style={{
                    height: `${virtualizer.getTotalSize()}px`,
                    position: "relative",
                    width: "100%",
                  }}
                >
                  {virtualizer.getVirtualItems().map((vItem) => {
                    const { idx, seg, chapter } = visibleSegments[vItem.index];
                    const isPlayingNow =
                      playTime >= seg.start && playTime <= seg.end + 0.15;
                    const pt = analysis?.phrase_types[String(idx)];
                    const ptMeta = pt ? PHRASE_TYPE_LABELS[pt] : undefined;
                    const importance = analysis?.importance[String(idx)] ?? 0;
                    const segWords = detail.words?.[idx];
                    const isEditingSeg = editingSegIdx === idx;
                    const spkName = seg.speaker || "Собеседник";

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
                        className="pb-1.5"
                      >
                        {chapter && (
                          <div className="mb-2.5 mt-4 flex items-center gap-3 first:mt-0">
                            <span className="shrink-0 font-mono text-[11px] tabular-nums text-muted">
                              {formatDuration(seg.start)}
                            </span>
                            <span className="text-xs font-semibold tracking-tight text-accent">
                              {chapter.title}
                            </span>
                            <div className="h-px flex-1 bg-separator/70" />
                          </div>
                        )}

                        <div
                          onClick={() => {
                            if (!isEditingSeg) playClock.seek(seg.start);
                          }}
                          className={`group relative cursor-pointer rounded-xl border-l-2 px-3.5 py-2.5 transition-colors ${
                            isPlayingNow
                              ? "border-accent bg-accent/[0.07]"
                              : importance >= 0.7
                                ? "border-amber-400/70 hover:bg-surface-secondary/55"
                                : "border-transparent hover:bg-surface-secondary/55"
                          }`}
                        >
                          <div className="mb-1 flex items-center gap-2">
                            <button
                              type="button"
                              onClick={(e) => {
                                e.stopPropagation();
                                setSpeakersOpen(true);
                              }}
                              title="Открыть панель спикеров"
                              className={`inline-flex items-center gap-1.5 rounded-md px-2 py-0.5 text-[11px] font-medium transition-opacity hover:opacity-80 ${speakerBadgeClass(
                                spkName,
                              )}`}
                            >
                              {spkName}
                            </button>
                            <span className="font-mono text-[11px] tabular-nums text-muted">
                              {formatDuration(seg.start)}
                            </span>
                            {ptMeta && (
                              <span
                                className={`rounded-md px-1.5 py-0.5 text-[10px] font-medium ${ptMeta.className}`}
                              >
                                {ptMeta.label}
                              </span>
                            )}
                            {importance >= 0.7 && (
                              <span
                                className="h-1.5 w-1.5 rounded-full bg-amber-400"
                                title="Важная реплика"
                              />
                            )}
                            <div className="ml-auto flex items-center gap-0.5 rounded-lg border border-border/50 bg-surface/90 p-0.5 opacity-0 shadow-2xs transition-opacity group-hover:opacity-100">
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
                                className="flex items-center gap-1 rounded-md px-1.5 py-0.5 text-[11px] text-muted hover:bg-surface-secondary hover:text-accent"
                              >
                                <Sparkles className="h-3 w-3" />
                                Спросить
                              </button>
                            </div>
                          </div>

                          {isEditingSeg ? (
                            <form
                              onClick={(e) => e.stopPropagation()}
                              onSubmit={(e) => {
                                e.preventDefault();
                                editSegMut.mutate({ index: idx, text: segDraft });
                              }}
                              className="mt-1.5 space-y-2"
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
                                className="w-full resize-none rounded-xl border border-accent/60 bg-surface px-3 py-2 text-[14px] leading-relaxed text-foreground outline-none ring-2 ring-accent/20"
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
                          ) : segWords && segWords.length > 0 ? (
                            <p className="text-[14px] leading-[1.65] text-foreground/95">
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
                                        ? "bg-accent/25 font-medium text-foreground"
                                        : ""
                                    }`}
                                  >
                                    {w.text}
                                  </span>
                                );
                              })}
                            </p>
                          ) : (
                            <p className="text-[14px] leading-[1.65] text-foreground/95">
                              {seg.text}
                            </p>
                          )}
                        </div>
                      </div>
                    );
                  })}
                </div>
              </div>
            )}
          </div>
        )}

        {/* Контент вкладки «Итоги» — чистый журнальный документ */}
        {cardTab === "summary" && (
          <div className="flex-1 overflow-y-auto px-6 py-5">
            <div className="mx-auto max-w-3xl space-y-4">
              {summary.has_transcript && (
                <div className="flex flex-wrap items-center justify-between gap-2 rounded-2xl border border-border/60 bg-surface-secondary/45 px-3 py-2">
                  <div className="flex items-center gap-2">
                    <Button
                      size="sm"
                      variant={detail.summary_md ? "secondary" : "default"}
                      disabled={aiBusy}
                      onClick={() => summaryMut.mutate()}
                      className="h-7 gap-1.5 rounded-lg px-3 text-xs"
                    >
                      <Sparkles className="h-3.5 w-3.5" />
                      {summaryMut.isPending
                        ? "Составляю итоги…"
                        : detail.summary_md
                          ? "Обновить итоги"
                          : "Сформировать итоги"}
                    </Button>

                    <DropdownMenu>
                      <DropdownMenuTrigger asChild>
                        <Button
                          size="sm"
                          variant="ghost"
                          disabled={aiBusy}
                          className="h-7 gap-1 rounded-lg px-2.5 text-xs text-muted hover:text-foreground"
                        >
                          Инструменты ИИ
                          <ChevronDown className="h-3.5 w-3.5" />
                        </Button>
                      </DropdownMenuTrigger>
                      <DropdownMenuContent align="start" className="w-52">
                        <DropdownMenuItem onSelect={() => analysisMut.mutate()}>
                          <Layers className="h-3.5 w-3.5 text-muted" />
                          {analysisMut.isPending
                            ? "Анализирую…"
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
                  </div>

                  {detail.summary_md && (
                    <Button
                      size="sm"
                      variant="ghost"
                      className="h-7 gap-1.5 rounded-lg px-2.5 text-xs text-muted hover:text-foreground"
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
                <article className="space-y-4">
                  {analysis && analysis.insights.length > 0 && (
                    <div className="rounded-2xl border border-border/60 border-l-2 border-l-accent bg-surface-secondary/45 p-4">
                      <h3 className="mb-2 flex items-center gap-1.5 text-[11px] font-semibold uppercase tracking-wider text-accent">
                        <Sparkles className="h-3.5 w-3.5" />
                        Ключевые наблюдения
                      </h3>
                      <ul className="space-y-1.5 text-[13.5px] leading-relaxed">
                        {analysis.insights.map((ins, i) => (
                          <li key={ins.id ?? i} className="text-foreground/95">
                            {ins.text}
                          </li>
                        ))}
                      </ul>
                    </div>
                  )}
                  <div className="rounded-2xl border border-border/60 bg-surface p-6 shadow-2xs">
                    <MarkdownView content={detail.summary_md} />
                  </div>
                </article>
              ) : (
                <div className="flex flex-col items-center justify-center gap-2 py-20 text-center">
                  <div className="flex h-11 w-11 items-center justify-center rounded-2xl bg-surface-secondary text-muted">
                    <Sparkles className="h-5 w-5" />
                  </div>
                  <p className="text-sm font-medium text-foreground">
                    Итоги встречи пока не сформированы
                  </p>
                  <p className="max-w-sm text-xs text-muted">
                    {summary.has_transcript
                      ? "Нажмите «Сформировать итоги», чтобы ИИ собрал решения, задачи и открытые вопросы с таймкодами."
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
      </main>

      <SpeakersDrawer
        recordingId={recordingId}
        open={speakersOpen}
        onClose={() => setSpeakersOpen(false)}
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
