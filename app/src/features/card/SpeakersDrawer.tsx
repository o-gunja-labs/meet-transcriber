import { useMemo, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Check,
  Filter,
  Play,
  RefreshCw,
  Scissors,
  Undo2,
  UserCheck,
  Users,
  X,
} from "lucide-react";
import { Button } from "../../components/ui/button";
import { Checkbox } from "../../components/ui/checkbox";
import { ConfirmDialog } from "../../components/ui/confirm-dialog";
import { Tooltip, TooltipContent, TooltipTrigger } from "../../components/ui/tooltip";
import { formatDuration, formatShortDuration, speakerBadgeClass } from "../../lib/format";
import { api } from "../../lib/ipc";
import { useJobsStore } from "../../lib/jobsStore";
import { playClock, useUiStore } from "../../lib/store";
import type { Segment } from "../../lib/types";

interface Props {
  recordingId: string;
  open: boolean;
  hasAudio?: boolean;
  segments?: Segment[];
  onClose: () => void;
}

export function SpeakersDrawer({
  recordingId,
  open,
  hasAudio = false,
  segments = [],
  onClose,
}: Props) {
  const qc = useQueryClient();
  const speakerFilter = useUiStore((s) => s.transcriptSpeakerFilter);
  const setSpeakerFilter = useUiStore((s) => s.setTranscriptSpeakerFilter);
  const setCardTab = useUiStore((s) => s.setCardTab);
  const showToast = useUiStore((s) => s.showToast);

  const [editing, setEditing] = useState<string | null>(null);
  const [draftName, setDraftName] = useState("");
  const [saveVoice, setSaveVoice] = useState(true);
  const [notice, setNotice] = useState<string | null>(null);
  const [rediarizeConfirmOpen, setRediarizeConfirmOpen] = useState(false);
  const [splitTarget, setSplitTarget] = useState<string | null>(null);

  const activeJob = useJobsStore((s) => s.jobs[recordingId]);
  const isJobRunning =
    activeJob?.status === "queued" || activeJob?.status === "running";

  const { data } = useQuery({
    queryKey: ["recording-speakers", recordingId],
    queryFn: () => api.listRecordingSpeakers(recordingId),
    enabled: open,
  });

  const { data: voices = [] } = useQuery({
    queryKey: ["voices"],
    queryFn: api.listVoices,
    enabled: open,
  });

  const voiceMatches = useMemo(() => {
    const trimmed = draftName.trim();
    const isInitial = editing !== null && trimmed === editing.trim();
    const q = isInitial ? "" : trimmed.toLowerCase();
    return voices
      .filter((v) => !q || v.name.toLowerCase().includes(q))
      .slice(0, 6);
  }, [draftName, editing, voices]);

  const sampleStartBySpeaker = useMemo(() => {
    const map = new Map<string, number>();
    for (const seg of segments) {
      const name = seg.speaker || "Собеседник";
      if (!map.has(name)) {
        map.set(name, seg.start);
      }
    }
    return map;
  }, [segments]);

  const refresh = () => {
    qc.invalidateQueries({ queryKey: ["recording-speakers", recordingId] });
    qc.invalidateQueries({ queryKey: ["recording-detail", recordingId] });
    qc.invalidateQueries({ queryKey: ["recordings"] });
    qc.invalidateQueries({ queryKey: ["voices"] });
  };

  const renameMut = useMutation({
    mutationFn: (p: { oldName: string; newName: string; save: boolean }) =>
      api.renameRecordingSpeaker(recordingId, p.oldName, p.newName, p.save),
    onSuccess: (_count, vars) => {
      setEditing(null);
      setNotice(null);
      if (speakerFilter === vars.oldName) {
        setSpeakerFilter(vars.newName);
      }
      refresh();
    },
    onError: (e) => setNotice(String(e)),
  });

  const splitMut = useMutation({
    mutationFn: (speakerName: string) =>
      api.splitRecordingSpeaker(recordingId, speakerName),
    onSuccess: (res) => {
      setSplitTarget(null);
      setNotice(`Разделено на «${res.name_a}» и «${res.name_b}»`);
      refresh();
    },
    onError: (e) => {
      setSplitTarget(null);
      setNotice(String(e));
    },
  });

  const rediarizeMut = useMutation({
    mutationFn: () => api.rediarizeRecording(recordingId),
    onSuccess: (job) => {
      useJobsStore.getState().upsertJob(job);
      setNotice("Запущено переразделение спикеров без повторной расшифровки");
      showToast("Запущено переразделение спикеров", "info");
    },
    onError: (e) => setNotice(String(e)),
  });

  const undoMut = useMutation({
    mutationFn: () => api.undoSpeakerEdit(recordingId),
    onSuccess: () => {
      setNotice(null);
      refresh();
      showToast("Последнее изменение спикеров отменено", "success");
    },
  });

  if (!open) return null;

  const speakers = data?.speakers ?? [];

  return (
    <aside className="meet-drawer-enter absolute inset-y-0 right-0 z-20 flex h-full w-80 max-w-[85vw] shrink-0 flex-col border-l border-separator/80 bg-surface shadow-2xl xl:static xl:z-auto xl:bg-surface-secondary/35 xl:shadow-none">
      <div className="flex shrink-0 items-center justify-between gap-2 border-b border-separator/70 px-4 py-3">
        <div className="flex min-w-0 items-center gap-2">
          <Users className="h-4 w-4 shrink-0 text-accent" />
          <h3 className="whitespace-nowrap text-xs font-semibold">Спикеры</h3>
          {speakers.length > 0 && (
            <span className="rounded-md bg-surface-secondary px-1.5 py-0.5 font-mono text-[10px] tabular-nums text-muted">
              {speakers.length}
            </span>
          )}
        </div>
        <div className="flex shrink-0 items-center gap-1">
          {data?.can_undo && (
            <Button
              size="sm"
              variant="ghost"
              disabled={undoMut.isPending}
              onClick={() => undoMut.mutate()}
              className="h-7 gap-1 rounded-lg px-2 text-[11px] text-muted hover:text-foreground"
            >
              <Undo2 className="h-3.5 w-3.5" />
              Отменить
            </Button>
          )}
          <Tooltip>
            <TooltipTrigger asChild>
              <button
                type="button"
                onClick={onClose}
                aria-label="Закрыть панель спикеров"
                className="rounded-lg p-1 text-muted hover:bg-surface-secondary hover:text-foreground"
              >
                <X className="h-4 w-4" />
              </button>
            </TooltipTrigger>
            <TooltipContent side="left">Закрыть панель спикеров</TooltipContent>
          </Tooltip>
        </div>
      </div>

      {notice && (
        <div className="flex items-center justify-between gap-2 border-b border-separator/50 bg-surface px-3 py-1.5 text-[11px] text-muted">
          <span className="truncate">{notice}</span>
          <button
            type="button"
            onClick={() => setNotice(null)}
            aria-label="Скрыть сообщение"
            className="shrink-0 text-muted hover:text-foreground"
          >
            <X className="h-3 w-3" />
          </button>
        </div>
      )}

      <div className="flex-1 space-y-2.5 overflow-y-auto p-3">
        {speakers.length === 0 ? (
          <p className="py-10 text-center text-xs text-muted">
            В этой записи пока нет распознанных спикеров
          </p>
        ) : (
          speakers.map((spk) => {
            const isEditing = editing === spk.name;
            const suggestions = spk.suggestions ?? [];
            const sampleStart = sampleStartBySpeaker.get(spk.name);
            const isFiltered = speakerFilter === spk.name;

            return (
              <div
                key={spk.name}
                className={`rounded-xl border bg-surface p-3 shadow-2xs transition-colors ${
                  isFiltered ? "border-accent/60 ring-1 ring-accent/25" : "border-border/60"
                }`}
              >
                <div className="flex items-center justify-between gap-2">
                  <span
                    className={`truncate rounded-md px-2 py-0.5 text-xs font-medium ${speakerBadgeClass(
                      spk.name,
                    )}`}
                  >
                    {spk.name}
                  </span>
                  <div className="flex shrink-0 items-center gap-1">
                    <Tooltip>
                      <TooltipTrigger asChild>
                        <button
                          type="button"
                          aria-label={
                            isFiltered
                              ? `Снять фильтр по «${spk.name}»`
                              : `Показать только реплики «${spk.name}»`
                          }
                          onClick={() => {
                            setSpeakerFilter(isFiltered ? null : spk.name);
                            setCardTab("transcript");
                          }}
                          className={`flex h-6 w-6 items-center justify-center rounded-md transition-colors ${
                            isFiltered
                              ? "bg-accent/15 text-accent"
                              : "text-muted hover:bg-surface-secondary hover:text-foreground"
                          }`}
                        >
                          <Filter className="h-3 w-3" />
                        </button>
                      </TooltipTrigger>
                      <TooltipContent side="left">
                        {isFiltered ? "Снять фильтр реплик" : "Показать только реплики спикера"}
                      </TooltipContent>
                    </Tooltip>
                    <span className="font-mono text-[11px] tabular-nums text-muted">
                      {spk.share_pct}%
                    </span>
                  </div>
                </div>

                {/* Полоса доли речи */}
                <div className="mt-2 h-1.5 w-full overflow-hidden rounded-full bg-surface-secondary">
                  <div
                    className="h-full rounded-full bg-accent/75"
                    style={{ width: `${Math.max(4, spk.share_pct)}%` }}
                  />
                </div>

                <div className="mt-1.5 flex items-center justify-between text-[11px] text-muted">
                  <span>
                    {formatShortDuration(spk.duration_s)}, реплик: {spk.segment_count}
                  </span>
                  {spk.in_voice_db && (
                    <span className="flex items-center gap-0.5 text-emerald-600 dark:text-emerald-400">
                      <UserCheck className="h-3 w-3" />В базе
                    </span>
                  )}
                </div>

                {spk.sample_quote && (
                  <div className="mt-2 flex items-start gap-2 rounded-lg bg-surface-secondary/45 px-2 py-1.5">
                    {hasAudio && sampleStart !== undefined && (
                      <Tooltip>
                        <TooltipTrigger asChild>
                          <button
                            type="button"
                            aria-label={`Прослушать голос «${spk.name}»`}
                            onClick={() => playClock.seek(sampleStart)}
                            className="mt-0.5 flex h-5 w-5 shrink-0 items-center justify-center rounded-full bg-accent/15 text-accent transition-colors hover:bg-accent hover:text-accent-foreground"
                          >
                            <Play className="h-2.5 w-2.5 translate-x-[0.5px] fill-current" />
                          </button>
                        </TooltipTrigger>
                        <TooltipContent side="left">
                          Прослушать фрагмент ({formatDuration(sampleStart)})
                        </TooltipContent>
                      </Tooltip>
                    )}
                    <p className="line-clamp-2 flex-1 text-[11px] italic leading-relaxed text-muted">
                      «{spk.sample_quote}»
                    </p>
                  </div>
                )}

                {/* Подсказки похожих голосов из базы (в 1 клик) */}
                {suggestions.length > 0 && !isEditing && (
                  <div className="mt-2 flex flex-wrap items-center gap-1">
                    <span className="text-[10px] text-muted">Похож на:</span>
                    {suggestions.map((s) => (
                      <button
                        key={s.name}
                        type="button"
                        disabled={renameMut.isPending}
                        onClick={() =>
                          renameMut.mutate({
                            oldName: spk.name,
                            newName: s.name,
                            save: spk.has_embedding,
                          })
                        }
                        className="rounded-md bg-accent/10 px-1.5 py-0.5 text-[10px] font-medium text-accent transition-colors hover:bg-accent/20"
                      >
                        {s.name} ({s.score_pct}%)
                      </button>
                    ))}
                  </div>
                )}

                {isEditing ? (
                  <form
                    className="mt-2.5 space-y-2"
                    onSubmit={(e) => {
                      e.preventDefault();
                      const clean = draftName.trim();
                      if (clean && clean !== spk.name) {
                        renameMut.mutate({
                          oldName: spk.name,
                          newName: clean,
                          save: spk.has_embedding && saveVoice,
                        });
                      } else {
                        setEditing(null);
                      }
                    }}
                  >
                    <input
                      autoFocus
                      value={draftName}
                      onChange={(e) => setDraftName(e.target.value)}
                      onKeyDown={(e) => {
                        if (e.key === "Escape") setEditing(null);
                      }}
                      placeholder="Новое имя или выберите ниже…"
                      className="h-8 w-full rounded-lg border border-accent/60 bg-surface-secondary/70 px-2.5 text-xs outline-none ring-2 ring-accent/20"
                    />

                    {/* Кастомный список коллег из базы голосов вместо системного datalist */}
                    {voiceMatches.length > 0 && (
                      <div className="flex flex-wrap gap-1">
                        {voiceMatches.map((v) => (
                          <button
                            key={v.name}
                            type="button"
                            onClick={() => setDraftName(v.name)}
                            className={`rounded-md px-2 py-0.5 text-[11px] transition-colors ${
                              draftName.trim() === v.name
                                ? "bg-accent text-accent-foreground"
                                : "bg-surface-secondary text-muted hover:text-foreground"
                            }`}
                          >
                            {v.name}
                          </button>
                        ))}
                      </div>
                    )}

                    {spk.has_embedding && (
                      <label className="flex cursor-pointer items-center gap-2 text-[11px] text-muted hover:text-foreground">
                        <Checkbox
                          checked={saveVoice}
                          onCheckedChange={(v) => setSaveVoice(Boolean(v))}
                        />
                        Запомнить голос в базе
                      </label>
                    )}
                    <div className="flex items-center gap-1.5">
                      <Button
                        size="sm"
                        variant="default"
                        type="submit"
                        disabled={renameMut.isPending}
                        className="h-7 flex-1 gap-1 rounded-lg text-xs"
                      >
                        <Check className="h-3.5 w-3.5" />
                        Сохранить
                      </Button>
                      <Button
                        size="sm"
                        variant="ghost"
                        type="button"
                        onClick={() => setEditing(null)}
                        className="h-7 rounded-lg text-xs"
                      >
                        Отмена
                      </Button>
                    </div>
                  </form>
                ) : (
                  <div className="mt-2.5 flex items-center justify-between gap-2 border-t border-separator/50 pt-2">
                    <button
                      type="button"
                      onClick={() => {
                        setEditing(spk.name);
                        setDraftName(spk.name);
                        setSaveVoice(!spk.in_voice_db && spk.has_embedding);
                      }}
                      className="text-[11px] font-medium text-accent hover:underline"
                    >
                      Переименовать или объединить
                    </button>
                    {spk.segment_count >= 2 && (
                      <Tooltip>
                        <TooltipTrigger asChild>
                          <button
                            type="button"
                            disabled={splitMut.isPending}
                            onClick={() => setSplitTarget(spk.name)}
                            className="inline-flex items-center gap-1 text-[11px] text-muted hover:text-foreground"
                          >
                            <Scissors className="h-3 w-3" />
                            Разделить
                          </button>
                        </TooltipTrigger>
                        <TooltipContent side="left">
                          Разделить реплики этого спикера на два голоса
                        </TooltipContent>
                      </Tooltip>
                    )}
                  </div>
                )}
              </div>
            );
          })
        )}
      </div>

      <div className="shrink-0 border-t border-separator/70 bg-surface px-3 py-2.5">
        <Tooltip>
          <TooltipTrigger asChild>
            <Button
              size="sm"
              variant="outline"
              disabled={rediarizeMut.isPending || isJobRunning}
              onClick={() => setRediarizeConfirmOpen(true)}
              className="h-8 w-full gap-1.5 rounded-xl text-xs"
            >
              <RefreshCw className={`h-3.5 w-3.5 ${isJobRunning ? "animate-spin" : ""}`} />
              Переразделить спикеров
            </Button>
          </TooltipTrigger>
          <TooltipContent side="top">
            Переразделить спикеров и переузнать голоса без повторного ASR
          </TooltipContent>
        </Tooltip>
      </div>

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
        open={splitTarget !== null}
        onOpenChange={(v) => {
          if (!v) setSplitTarget(null);
        }}
        title="Разделить спикера на два голоса?"
        description={
          splitTarget
            ? `Реплики «${splitTarget}» будут разделены на два отдельных голоса по сходству речи. При необходимости изменение можно отменить кнопкой «Отменить».`
            : ""
        }
        confirmLabel="Разделить"
        pending={splitMut.isPending}
        onConfirm={() => {
          if (splitTarget) splitMut.mutate(splitTarget);
        }}
      />
    </aside>
  );
}
