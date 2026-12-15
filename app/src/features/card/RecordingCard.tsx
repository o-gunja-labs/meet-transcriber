import { useMemo, useRef, useState } from "react";
import { Button } from "../../components/ui/button";
import { Spinner } from "../../components/ui/spinner";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useVirtualizer } from "@tanstack/react-virtual";
import {
  BookUp,
  Check,
  Copy,
  FileText,
  FolderOpen,
  Layers,
  MessageSquare,
  Pencil,
  RefreshCw,
  Replace,
  Sparkles,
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
  const [assistantQuote, setAssistantQuote] = useState<string | null>(null);
  const [aiMessage, setAiMessage] = useState<string | null>(null);
  const [speakersOpen, setSpeakersOpen] = useState(false);
  const [exportNotice, setExportNotice] = useState<string | null>(null);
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

  const scrollRef = useRef<HTMLDivElement>(null);
  const virtualizer = useVirtualizer({
    count: visibleSegments.length,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => 74,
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
      {/* Шапка карточки */}
      <header
        data-tauri-drag-region
        className="flex flex-col gap-3 border-b border-separator/70 px-6 pb-4 pt-9"
      >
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
                  className="w-full max-w-lg rounded-lg bg-surface-secondary px-2.5 py-1 text-lg font-semibold text-foreground outline-none ring-2 ring-accent/60"
                />
                <Button size="icon-sm" variant="default" type="submit">
                  <Check className="h-4 w-4" />
                </Button>
              </form>
            ) : (
              <div className="group flex items-center gap-2">
                <h2 className="truncate text-lg font-semibold tracking-tight">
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

            <div className="mt-1.5 flex flex-wrap items-center gap-2 text-xs text-muted">
              <span>{formatDateFull(summary.started_at)}</span>
              <span className="rounded-md bg-surface-secondary px-2 py-0.5 tabular-nums">
                {formatShortDuration(summary.duration_s)}
              </span>

              <select
                aria-label="Категория встречи"
                value={summary.category_id ?? ""}
                onChange={(e) => categoryMut.mutate(e.target.value || null)}
                className="rounded-md bg-surface-secondary px-2 py-0.5 text-xs text-foreground/85 outline-none hover:bg-surface-tertiary"
              >
                <option value="">Без категории</option>
                {(categories.length > 0
                  ? categories.map((c) => [c.id, c.label] as const)
                  : Object.entries(CATEGORY_LABELS)
                ).map(([k, label]) => (
                  <option key={k} value={k}>
                    {label}
                  </option>
                ))}
                {summary.category_id &&
                  !categories.some((c) => c.id === summary.category_id) &&
                  !CATEGORY_LABELS[summary.category_id] && (
                    <option value={summary.category_id}>
                      {categoryLabel(summary.category_id)}
                    </option>
                  )}
              </select>

              {(groups.length > 0 || summary.group_id) && (
                <select
                  aria-label="Группа встречи"
                  value={summary.group_id ?? ""}
                  onChange={(e) => groupMut.mutate(e.target.value || null)}
                  className="rounded-md bg-surface-secondary px-2 py-0.5 text-xs text-foreground/85 outline-none hover:bg-surface-tertiary"
                >
                  <option value="">Без группы</option>
                  {groups.map((g) => (
                    <option key={g.id} value={g.id}>
                      {g.name}
                    </option>
                  ))}
                  {summary.group_id &&
                    !groups.some((g) => g.id === summary.group_id) && (
                      <option value={summary.group_id}>{summary.group_id}</option>
                    )}
                </select>
              )}

              {summary.speakers.slice(0, 5).map((spk) => (
                <button
                  key={spk}
                  type="button"
                  onClick={() =>
                    setSpeakerFilter(speakerFilter === spk ? null : spk)
                  }
                  className={`rounded-md px-2 py-0.5 text-[11px] font-medium transition-opacity ${speakerBadgeClass(
                    spk,
                  )} ${
                    speakerFilter && speakerFilter !== spk
                      ? "opacity-45"
                      : "opacity-100"
                  }`}
                >
                  {spk}
                </button>
              ))}
            </div>
          </div>

          <div className="flex shrink-0 items-center gap-1.5">
            {summary.has_transcript && (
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
            )}
            {summary.has_transcript && (
              <Button
                size="sm"
                variant={speakersOpen ? "secondary" : "ghost"}
                className="h-8 gap-1.5 rounded-xl px-2.5 text-xs"
                onClick={() => setSpeakersOpen((v) => !v)}
              >
                <Users className="h-3.5 w-3.5" />
                Спикеры
              </Button>
            )}
            {summary.has_audio && (
              <Button
                size="sm"
                variant={summary.has_transcript ? "ghost" : "default"}
                disabled={isJobRunning || transcribeMut.isPending}
                className="h-8 gap-1.5 rounded-xl px-3 text-xs"
                onClick={() => transcribeMut.mutate()}
              >
                <RefreshCw className={`h-3.5 w-3.5 ${isJobRunning ? "animate-spin" : ""}`} />
                {summary.has_transcript ? "Перерасшифровать" : "Расшифровать"}
              </Button>
            )}
            <Button
              size="sm"
              variant="secondary"
              className="h-8 gap-1.5 rounded-xl px-2.5 text-xs"
              onClick={() => api.openInFolder(recordingId)}
            >
              <FolderOpen className="h-3.5 w-3.5" />
              Папка
            </Button>
            <Button
              size="sm"
              variant="ghost"
              className="h-8 gap-1.5 rounded-xl px-2.5 text-xs text-muted hover:text-foreground"
              onClick={() => api.openInTerminal(recordingId)}
            >
              <Terminal className="h-3.5 w-3.5" />
              Терминал
            </Button>
            <Button
              size="icon"
              variant="ghost"
              aria-label="Удалить запись"
              disabled={deleteRecMut.isPending}
              className="h-8 w-8 rounded-xl text-muted hover:text-rose-500"
              onClick={() => {
                if (window.confirm(`Удалить встречу «${summary.title}» с диска?`)) {
                  deleteRecMut.mutate();
                }
              }}
            >
              <Trash2 className="h-3.5 w-3.5" />
            </Button>
          </div>
        </div>

        {exportNotice && (
          <div className="flex items-center justify-between gap-2 rounded-xl bg-surface-secondary px-3 py-1.5 text-xs text-foreground/90">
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

        {/* Живая полоса прогресса расшифровки */}
        {activeJob && (isJobRunning || activeJob.status === "failed") && (
          <div className="space-y-1.5 rounded-xl bg-surface-secondary/70 px-3.5 py-2.5 text-xs">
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

        {/* Плеер */}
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

        {/* Вкладки карточки (3 вместо 4) */}
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="inline-flex items-center gap-1 rounded-xl bg-surface-secondary p-1">
            {tabs.map((tab) => {
              const Icon = tab.icon;
              const active = cardTab === tab.id;
              return (
                <button
                  key={tab.id}
                  type="button"
                  onClick={() => setCardTab(tab.id)}
                  className={`flex items-center gap-1.5 rounded-lg px-3 py-1.5 text-xs font-medium transition-colors ${
                    active
                      ? "bg-surface text-foreground shadow-xs"
                      : "text-muted hover:text-foreground"
                  }`}
                >
                  <Icon className="h-3.5 w-3.5" />
                  {tab.label}
                  {tab.count !== undefined && (
                    <span className="ml-0.5 text-[11px] text-muted">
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
                        : "bg-surface-secondary text-muted hover:text-foreground"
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
                  className="h-7 gap-1 rounded-lg px-2 text-[11px] text-muted hover:text-foreground"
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
            className="flex flex-wrap items-center gap-2 rounded-xl border border-separator/70 bg-surface-secondary/60 px-3 py-2 text-xs"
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
              className="w-44 rounded-lg bg-surface px-2.5 py-1 text-xs outline-none ring-1 ring-border/50 focus:ring-accent/60"
            />
            <span className="text-muted">→</span>
            <input
              value={fixReplace}
              onChange={(e) => setFixReplace(e.target.value)}
              placeholder="Заменить на…"
              className="w-44 rounded-lg bg-surface px-2.5 py-1 text-xs outline-none ring-1 ring-border/50 focus:ring-accent/60"
            />
            <label className="flex items-center gap-1.5 text-[11px] text-muted">
              <input
                type="checkbox"
                checked={fixSaveRule}
                onChange={(e) => setFixSaveRule(e.target.checked)}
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
              className="ml-auto rounded-md p-1 text-muted hover:text-foreground"
            >
              <X className="h-3.5 w-3.5" />
            </button>
          </form>
        )}
      </header>

      {/* Контент активной вкладки */}
      {cardTab === "transcript" && (
        <div ref={scrollRef} className="flex-1 overflow-y-auto px-6 py-4">
          {visibleSegments.length === 0 ? (
            <div className="py-16 text-center text-sm text-muted">
              {segments.length === 0
                ? "Расшифровки ещё нет — нажмите «Расшифровать» вверху справа"
                : "Нет реплик под выбранные фильтры"}
            </div>
          ) : (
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
                    className="pb-2"
                  >
                    {chapter && (
                      <div className="mb-2 mt-3 flex items-center gap-2 border-b border-separator/60 pb-1.5">
                        <span className="text-xs font-semibold text-accent">
                          {chapter.title}
                        </span>
                      </div>
                    )}

                    <div
                      onClick={() => {
                        if (!isEditingSeg) playClock.seek(seg.start);
                      }}
                      className={`group cursor-pointer rounded-xl px-3.5 py-2.5 transition-colors ${
                        isPlayingNow
                          ? "bg-accent/10"
                          : "hover:bg-surface-secondary/70"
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
                          className={`rounded-md px-2 py-0.5 text-[11px] font-medium transition-opacity hover:opacity-80 ${speakerBadgeClass(
                            seg.speaker || "Собеседник",
                          )}`}
                        >
                          {seg.speaker || "Собеседник"}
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
                          <span className="h-1.5 w-1.5 rounded-full bg-amber-400" title="Важная реплика" />
                        )}
                        <div className="ml-auto flex items-center gap-1 opacity-0 transition-opacity group-hover:opacity-100">
                          <button
                            type="button"
                            onClick={(e) => {
                              e.stopPropagation();
                              navigator.clipboard?.writeText(seg.text).catch(() => {});
                              setCopiedSegIdx(idx);
                              setTimeout(() => setCopiedSegIdx((cur) => (cur === idx ? null : cur)), 1200);
                            }}
                            title="Копировать реплику"
                            className="rounded-md p-1 text-muted hover:bg-surface hover:text-foreground"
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
                            className="rounded-md p-1 text-muted hover:bg-surface hover:text-foreground"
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
                            className="flex items-center gap-1 rounded-md px-1.5 py-0.5 text-[11px] text-muted hover:bg-surface hover:text-accent"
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
                          className="mt-1 space-y-1.5"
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
                            className="w-full resize-none rounded-lg bg-surface px-2.5 py-1.5 text-[13.5px] leading-relaxed text-foreground outline-none ring-2 ring-accent/50"
                          />
                          <div className="flex items-center gap-1.5">
                            <Button
                              size="sm"
                              variant="default"
                              type="submit"
                              disabled={editSegMut.isPending}
                              className="h-6 rounded-lg px-2.5 text-[11px]"
                            >
                              Сохранить
                            </Button>
                            <Button
                              size="sm"
                              variant="ghost"
                              onClick={() => setEditingSegIdx(null)}
                              className="h-6 rounded-lg px-2 text-[11px]"
                            >
                              Отмена
                            </Button>
                          </div>
                        </form>
                      ) : segWords && segWords.length > 0 ? (
                        <p className="text-[13.5px] leading-relaxed text-foreground/95">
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
                                  activeWord ? "bg-accent/25 text-foreground font-medium" : ""
                                }`}
                              >
                                {w.text}
                              </span>
                            );
                          })}
                        </p>
                      ) : (
                        <p className="text-[13.5px] leading-relaxed text-foreground/95">
                          {seg.text}
                        </p>
                      )}
                    </div>
                  </div>
                );
              })}
            </div>
          )}
        </div>
      )}

      {cardTab === "summary" && (
        <div className="flex-1 overflow-y-auto px-6 py-5">
          <div className="mx-auto max-w-3xl space-y-4">
            {summary.has_transcript && (
              <div className="flex flex-wrap items-center gap-2 rounded-2xl bg-surface-secondary/50 p-2.5">
                <Button
                  size="sm"
                  variant={detail.summary_md ? "secondary" : "default"}
                  disabled={aiBusy}
                  onClick={() => summaryMut.mutate()}
                  className="h-7 gap-1.5 rounded-xl px-3 text-xs"
                >
                  <Sparkles className="h-3.5 w-3.5" />
                  {summaryMut.isPending
                    ? "Составляю итоги…"
                    : detail.summary_md
                      ? "Обновить итоги"
                      : "Сформировать итоги"}
                </Button>
                <Button
                  size="sm"
                  variant="ghost"
                  disabled={aiBusy}
                  onClick={() => analysisMut.mutate()}
                  className="h-7 gap-1.5 rounded-xl px-2.5 text-xs text-muted hover:text-foreground"
                >
                  <Layers className="h-3.5 w-3.5" />
                  {analysisMut.isPending ? "Анализирую…" : "Главы и важность"}
                </Button>
                <Button
                  size="sm"
                  variant="ghost"
                  disabled={aiBusy}
                  onClick={() => improveMut.mutate()}
                  className="h-7 gap-1.5 rounded-xl px-2.5 text-xs text-muted hover:text-foreground"
                >
                  <Wand2 className="h-3.5 w-3.5" />
                  {improveMut.isPending ? "Правлю термины…" : "Улучшить термины"}
                </Button>
                <Button
                  size="sm"
                  variant="ghost"
                  disabled={aiBusy}
                  onClick={() => titleMut.mutate()}
                  className="h-7 gap-1.5 rounded-xl px-2.5 text-xs text-muted hover:text-foreground"
                >
                  <Pencil className="h-3.5 w-3.5" />
                  {titleMut.isPending ? "Подбираю…" : "Название"}
                </Button>
              </div>
            )}

            {aiMessage && (
              <div className="rounded-xl bg-surface-secondary px-3.5 py-2 text-xs text-foreground/90">
                {aiMessage}
              </div>
            )}

            {detail.summary_md ? (
              <article className="space-y-4">
                {analysis && analysis.insights.length > 0 && (
                  <div className="rounded-2xl bg-surface-secondary/60 p-4">
                    <h3 className="mb-2 text-xs font-semibold uppercase tracking-wide text-muted">
                      Ключевые наблюдения
                    </h3>
                    <ul className="space-y-1.5 text-sm">
                      {analysis.insights.map((ins, i) => (
                        <li key={ins.id ?? i} className="leading-relaxed">
                          {ins.text}
                        </li>
                      ))}
                    </ul>
                  </div>
                )}
                <MarkdownView content={detail.summary_md} />
              </article>
            ) : (
              <div className="py-12 text-center text-sm text-muted">
                {summary.has_transcript
                  ? "Нажмите «Сформировать итоги», чтобы получить решения, задачи и открытые вопросы"
                  : "Сначала расшифруйте запись, затем здесь появятся итоги"}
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
    </div>
  );
}
