import { useMemo, useRef, useState } from "react";
import { Button, Spinner } from "@heroui/react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useVirtualizer } from "@tanstack/react-virtual";
import {
  Bot,
  Check,
  FileText,
  FolderOpen,
  MessageSquare,
  Pencil,
  RefreshCw,
  Sparkles,
  Terminal,
} from "lucide-react";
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
import { AudioPlayer } from "./AudioPlayer";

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
  const activeJob = useJobsStore((s) => s.jobs[recordingId]);
  const isJobRunning =
    activeJob?.status === "queued" || activeJob?.status === "running";

  const transcribeMut = useMutation({
    mutationFn: () => api.transcribeRecording(recordingId),
    onSuccess: (job) => useJobsStore.getState().upsertJob(job),
  });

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
                <Button size="sm" variant="primary" type="submit">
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
                {Object.entries(CATEGORY_LABELS).map(([k, label]) => (
                  <option key={k} value={k}>
                    {label}
                  </option>
                ))}
                {summary.category_id && !CATEGORY_LABELS[summary.category_id] && (
                  <option value={summary.category_id}>
                    {categoryLabel(summary.category_id)}
                  </option>
                )}
              </select>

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
            {summary.has_audio && (
              <Button
                size="sm"
                variant={summary.has_transcript ? "ghost" : "primary"}
                isDisabled={isJobRunning || transcribeMut.isPending}
                className="h-8 gap-1.5 rounded-xl px-3 text-xs"
                onPress={() => transcribeMut.mutate()}
              >
                <RefreshCw className={`h-3.5 w-3.5 ${isJobRunning ? "animate-spin" : ""}`} />
                {summary.has_transcript ? "Перерасшифровать" : "Расшифровать"}
              </Button>
            )}
            <Button
              size="sm"
              variant="secondary"
              className="h-8 gap-1.5 rounded-xl px-3 text-xs"
              onPress={() => api.openInFolder(recordingId)}
            >
              <FolderOpen className="h-3.5 w-3.5" />
              Папка
            </Button>
            <Button
              size="sm"
              variant="ghost"
              className="h-8 gap-1.5 rounded-xl px-3 text-xs text-muted hover:text-foreground"
              onPress={() => api.openInTerminal(recordingId)}
            >
              <Terminal className="h-3.5 w-3.5" />
              Терминал
            </Button>
          </div>
        </div>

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

          {cardTab === "transcript" && availablePhraseTypes.length > 0 && (
            <div className="flex flex-wrap items-center gap-1">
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
            </div>
          )}
        </div>
      </header>

      {/* Контент активной вкладки */}
      {cardTab === "transcript" && (
        <div ref={scrollRef} className="flex-1 overflow-y-auto px-6 py-4">
          {visibleSegments.length === 0 ? (
            <div className="py-16 text-center text-sm text-muted">
              {segments.length === 0
                ? "Расшифровки ещё нет (нативный ML-движок подключится на Этапе 2)"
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
                      onClick={() => playClock.seek(seg.start)}
                      className={`group cursor-pointer rounded-xl px-3.5 py-2.5 transition-colors ${
                        isPlayingNow
                          ? "bg-accent/10"
                          : "hover:bg-surface-secondary/70"
                      }`}
                    >
                      <div className="mb-1 flex items-center gap-2">
                        <span
                          className={`rounded-md px-2 py-0.5 text-[11px] font-medium ${speakerBadgeClass(
                            seg.speaker || "Собеседник",
                          )}`}
                        >
                          {seg.speaker || "Собеседник"}
                        </span>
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
                      </div>
                      <p className="text-[13.5px] leading-relaxed text-foreground/95">
                        {seg.text}
                      </p>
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
          {detail.summary_md ? (
            <article className="mx-auto max-w-3xl space-y-4">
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
              <pre className="whitespace-pre-wrap font-sans text-sm leading-relaxed text-foreground/95">
                {detail.summary_md}
              </pre>
            </article>
          ) : (
            <div className="py-16 text-center text-sm text-muted">
              Итогов для этой встречи пока нет (генерация через ИИ подключится на Этапе 4)
            </div>
          )}
        </div>
      )}

      {cardTab === "assistant" && (
        <div className="flex-1 overflow-y-auto px-6 py-5">
          {detail.chat.length > 0 ? (
            <div className="mx-auto flex max-w-3xl flex-col gap-3">
              {detail.chat
                .filter((m) => m.text && m.text.trim().length > 0)
                .map((m) => {
                  const isUser = m.kind === "user";
                  return (
                    <div
                      key={m.id}
                      className={`flex gap-2.5 ${isUser ? "justify-end" : "justify-start"}`}
                    >
                      {!isUser && (
                        <div className="flex h-7 w-7 shrink-0 items-center justify-center rounded-xl bg-accent/15 text-accent">
                          <Bot className="h-4 w-4" />
                        </div>
                      )}
                      <div
                        className={`max-w-[80%] rounded-2xl px-4 py-2.5 text-sm leading-relaxed ${
                          isUser
                            ? "bg-accent text-accent-foreground"
                            : "bg-surface-secondary text-foreground"
                        }`}
                      >
                        <p className="whitespace-pre-wrap">{m.text}</p>
                      </div>
                    </div>
                  );
                })}
            </div>
          ) : (
            <div className="py-16 text-center text-sm text-muted">
              Сообщений ассистента по этой встрече нет. Продолжение диалога заработает на Этапе 4.
            </div>
          )}
        </div>
      )}
    </main>
  );
}
