import { useMemo, useState } from "react";
import { Button } from "../../components/ui/button";
import { Checkbox } from "../../components/ui/checkbox";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Check, RefreshCw, Scissors, Undo2, UserCheck, Users, X } from "lucide-react";
import { formatShortDuration, speakerBadgeClass } from "../../lib/format";
import { api } from "../../lib/ipc";
import { useJobsStore } from "../../lib/jobsStore";

interface Props {
  recordingId: string;
  open: boolean;
  onClose: () => void;
}

export function SpeakersDrawer({ recordingId, open, onClose }: Props) {
  const qc = useQueryClient();
  const [editing, setEditing] = useState<string | null>(null);
  const [draftName, setDraftName] = useState("");
  const [saveVoice, setSaveVoice] = useState(true);
  const [notice, setNotice] = useState<string | null>(null);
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

  const refresh = () => {
    qc.invalidateQueries({ queryKey: ["recording-speakers", recordingId] });
    qc.invalidateQueries({ queryKey: ["recording-detail", recordingId] });
    qc.invalidateQueries({ queryKey: ["recordings"] });
    qc.invalidateQueries({ queryKey: ["voices"] });
  };

  const renameMut = useMutation({
    mutationFn: (p: { oldName: string; newName: string; save: boolean }) =>
      api.renameRecordingSpeaker(recordingId, p.oldName, p.newName, p.save),
    onSuccess: () => {
      setEditing(null);
      setNotice(null);
      refresh();
    },
    onError: (e) => setNotice(String(e)),
  });

  const splitMut = useMutation({
    mutationFn: (speakerName: string) =>
      api.splitRecordingSpeaker(recordingId, speakerName),
    onSuccess: (res) => {
      setNotice(`Разделено на «${res.name_a}» и «${res.name_b}»`);
      refresh();
    },
    onError: (e) => setNotice(String(e)),
  });

  const rediarizeMut = useMutation({
    mutationFn: () => api.rediarizeRecording(recordingId),
    onSuccess: (job) => {
      useJobsStore.getState().upsertJob(job);
      setNotice("Запущено переразделение спикеров без повторной расшифровки");
    },
    onError: (e) => setNotice(String(e)),
  });

  const undoMut = useMutation({
    mutationFn: () => api.undoSpeakerEdit(recordingId),
    onSuccess: () => {
      setNotice(null);
      refresh();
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
          <button
            type="button"
            onClick={onClose}
            aria-label="Закрыть панель спикеров"
            className="rounded-lg p-1 text-muted hover:bg-surface-secondary hover:text-foreground"
          >
            <X className="h-4 w-4" />
          </button>
        </div>
      </div>

      {notice && (
        <div className="flex items-center justify-between gap-2 border-b border-separator/50 bg-surface px-3 py-1.5 text-[11px] text-muted">
          <span className="truncate">{notice}</span>
          <button
            type="button"
            onClick={() => setNotice(null)}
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
            return (
              <div
                key={spk.name}
                className="rounded-xl border border-border/60 bg-surface p-3 shadow-2xs"
              >
                <div className="flex items-center justify-between gap-2">
                  <span
                    className={`truncate rounded-md px-2 py-0.5 text-xs font-medium ${speakerBadgeClass(
                      spk.name,
                    )}`}
                  >
                    {spk.name}
                  </span>
                  <span className="shrink-0 font-mono text-[11px] tabular-nums text-muted">
                    {spk.share_pct}%
                  </span>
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
                  <p className="mt-2 line-clamp-2 text-[11px] italic text-muted">
                    «{spk.sample_quote}»
                  </p>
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
                      <button
                        type="button"
                        disabled={splitMut.isPending}
                        title="Разделить реплики этого спикера на два голоса"
                        onClick={() => splitMut.mutate(spk.name)}
                        className="inline-flex items-center gap-1 text-[11px] text-muted hover:text-foreground"
                      >
                        <Scissors className="h-3 w-3" />
                        Разделить
                      </button>
                    )}
                  </div>
                )}
              </div>
            );
          })
        )}
      </div>

      <div className="shrink-0 border-t border-separator/70 bg-surface px-3 py-2.5">
        <Button
          size="sm"
          variant="outline"
          title="Переразделить спикеров и переузнать голоса без повторного ASR"
          disabled={rediarizeMut.isPending || isJobRunning}
          onClick={() => rediarizeMut.mutate()}
          className="h-8 w-full gap-1.5 rounded-xl text-xs"
        >
          <RefreshCw className={`h-3.5 w-3.5 ${isJobRunning ? "animate-spin" : ""}`} />
          Переразделить спикеров
        </Button>
      </div>
    </aside>
  );
}
