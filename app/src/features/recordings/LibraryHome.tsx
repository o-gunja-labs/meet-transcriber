import { useEffect, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { AudioLines, ChevronRight, Mic, Sparkles, Upload } from "lucide-react";
import { MeetRingMark } from "../../components/MeetRingMark";
import { Button } from "../../components/ui/button";
import { categoryLabel, formatDateTime, formatShortDuration } from "../../lib/format";
import { trackActivity } from "../../lib/activityStore";
import { api } from "../../lib/ipc";
import { useJobsStore } from "../../lib/jobsStore";
import { useRecordingStore } from "../../lib/recordingStore";
import {
  formatAutoRecordSummary,
  getRecordingBadge,
  recordingBadgeClass,
} from "../../lib/recordingStatus";
import { useUiStore } from "../../lib/store";
import type { RecordingSummary, Settings } from "../../lib/types";

interface Props {
  recordings: RecordingSummary[];
  totalCount: number;
  autoRecord: Settings["auto_record"];
  onStartRecord: (withAssistant: boolean) => void;
  onSelectRecording: (id: string) => void;
}

function pluralRecordings(n: number): string {
  const mod10 = n % 10;
  const mod100 = n % 100;
  if (mod10 === 1 && mod100 !== 11) return "запись";
  if (mod10 >= 2 && mod10 <= 4 && (mod100 < 12 || mod100 > 14)) return "записи";
  return "записей";
}

/**
 * Домашний экран раздела «Записи» (по структуре 0.6.8 в shadcn/ui):
 * при пустой библиотеке показывает приветственный экран с drag-and-drop,
 * при наличии записей — карточку «Новая встреча» и блок «Последняя».
 */
export function LibraryHome({
  recordings,
  totalCount,
  autoRecord,
  onStartRecord,
  onSelectRecording,
}: Props) {
  const recording = useRecordingStore((s) => s.recording);
  const jobs = useJobsStore((s) => s.jobs);
  const showToast = useUiStore((s) => s.showToast);
  const [dragging, setDragging] = useState(false);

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

  // Перетаскивание обрабатывается единым слушателем в RecordingsSidebar (чтобы не дублировать импорт),
  // здесь слушаем только визуальную подсветку зоны при пустой библиотеке.
  useEffect(() => {
    if (totalCount > 0) return;
    let unlisten: (() => void) | undefined;
    let cancelled = false;

    const attach = async () => {
      try {
        const fn = await getCurrentWebview().onDragDropEvent((event) => {
          const t = event.payload.type;
          if (t === "enter" || t === "over") {
            setDragging(true);
          } else {
            setDragging(false);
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
  }, [totalCount]);

  const latest = recordings[0] ?? null;
  const autoSummary = formatAutoRecordSummary(autoRecord);

  const handleImport = async () => {
    try {
      const imported = await trackActivity(
        { id: "import-audio", label: "Импортирую аудиофайл" },
        () => api.pickAndImportAudio(),
      );
      if (imported) onSelectRecording(imported.id);
    } catch (err) {
      showToast(`Не удалось импортировать файл: ${String(err)}`, "error");
    }
  };

  // Пустая библиотека — экран «Записей пока нет»
  if (totalCount === 0) {
    return (
      <main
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
        className="meet-panel-enter relative flex h-full flex-1 flex-col items-center justify-center overflow-y-auto bg-background px-8 py-12"
      >
        <div className="meet-glass-hero flex w-full max-w-md flex-col items-center rounded-2xl border px-7 py-8 text-center">
          <MeetRingMark
            variant="ring"
            size={48}
            recording={recording.active}
            glow
            alt="Meet"
          />
          <h2 className="mt-4 text-lg font-semibold tracking-tight text-foreground">
            Записей пока нет
          </h2>
          <p className="mt-1.5 text-xs leading-relaxed text-muted">
            {autoRecord.enabled
              ? "Meet начнёт запись сам, когда начнётся звонок. Можно начать вручную, импортировать аудиофайл или перетащить его прямо сюда."
              : "Начните запись вручную, импортируйте готовый аудиофайл или перетащите его прямо в это окно."}
          </p>

          <div className="mt-5 flex flex-wrap items-center justify-center gap-2.5">
            <Button
              size="default"
              variant="default"
              disabled={recording.active}
              className="h-9 gap-2 rounded-xl px-4 text-xs font-medium"
              onClick={() => onStartRecord(true)}
            >
              <Sparkles className="h-3.5 w-3.5" />
              {recording.active ? "Запись уже идёт" : "С ассистентом"}
            </Button>
            <Button
              size="default"
              variant="secondary"
              disabled={recording.active}
              className="h-9 gap-2 rounded-xl px-4 text-xs font-medium"
              onClick={() => onStartRecord(false)}
            >
              <Mic className="h-3.5 w-3.5" />
              Без ассистента
            </Button>
            <Button
              size="default"
              variant="outline"
              className="h-9 gap-2 rounded-xl px-4 text-xs font-medium"
              onClick={handleImport}
            >
              <Upload className="h-3.5 w-3.5 text-muted" />
              Импортировать файл
            </Button>
          </div>

          <div className="mt-5 flex w-full items-center justify-center gap-2 border-t border-separator/60 pt-4 text-xs text-muted">
            <span
              aria-hidden="true"
              className={`h-2 w-2 shrink-0 rounded-full ${
                autoRecord.enabled ? "bg-emerald-500" : "bg-muted/40"
              }`}
            />
            <span className="leading-snug">{autoSummary}</span>
          </div>
        </div>

        {dragging && (
          <div className="pointer-events-none absolute inset-4 z-20 flex flex-col items-center justify-center gap-2 rounded-2xl bg-surface/95 text-center ring-2 ring-accent">
            <Upload className="h-6 w-6 text-accent" />
            <p className="text-xs font-medium text-foreground">
              Отпустите аудиофайл для импорта и расшифровки
            </p>
          </div>
        )}
      </main>
    );
  }

  const latestBadge = latest
    ? getRecordingBadge(latest, jobs[latest.id], recording)
    : null;
  const latestGroup = latest?.group_id
    ? groups.find((g) => g.id === latest.group_id) ?? null
    : null;
  const latestCategory = latest?.category_id
    ? categories.find((c) => c.id === latest.category_id)?.label ??
      categoryLabel(latest.category_id)
    : null;

  return (
    <main className="meet-panel-enter flex h-full flex-1 flex-col overflow-y-auto bg-background px-8 py-12">
      <div className="mx-auto flex w-full max-w-xl flex-col gap-6">
        <header className="flex items-baseline justify-between gap-4">
          <h2 className="text-xl font-semibold tracking-tight text-foreground">
            Записи
          </h2>
          <span className="font-mono text-xs tabular-nums text-muted">
            {totalCount} {pluralRecordings(totalCount)}
          </span>
        </header>

        {/* Карточка быстрого старта новой встречи */}
        <section className="meet-glass-hero rounded-2xl border p-6">
          <div className="flex items-start gap-4">
            <MeetRingMark
              variant="ring"
              size={44}
              recording={recording.active}
              glow
              className="mt-0.5"
              alt="Meet"
            />
            <div className="min-w-0 flex-1 space-y-1.5">
              <h3 className="text-base font-semibold tracking-tight text-foreground">
                Новая встреча
              </h3>
              <p className="text-xs leading-relaxed text-muted">
                {autoRecord.enabled
                  ? "Meet начнёт запись сам, когда начнётся звонок. Можно начать вручную или загрузить готовый аудиофайл."
                  : "Начните запись вручную или загрузите готовый аудиофайл."}
              </p>
            </div>
          </div>

          <div className="mt-5 flex flex-wrap items-center gap-2.5">
            <Button
              size="default"
              variant="default"
              disabled={recording.active}
              className="meet-glass-cta h-9 gap-2 rounded-xl px-4 text-xs font-medium"
              onClick={() => onStartRecord(true)}
            >
              <Sparkles className="h-3.5 w-3.5" />
              {recording.active ? "Запись уже идёт" : "С ассистентом"}
            </Button>
            <Button
              size="default"
              variant="secondary"
              disabled={recording.active}
              className="h-9 gap-2 rounded-xl px-4 text-xs font-medium"
              onClick={() => onStartRecord(false)}
            >
              <Mic className="h-3.5 w-3.5" />
              Без ассистента
            </Button>
            <Button
              size="default"
              variant="outline"
              className="h-9 gap-2 rounded-xl px-4 text-xs font-medium"
              onClick={handleImport}
            >
              <Upload className="h-3.5 w-3.5 text-muted" />
              Импортировать файл
            </Button>
          </div>

          <div className="mt-4 flex items-center gap-2 border-t border-separator/60 pt-3.5 text-xs text-muted">
            <span
              aria-hidden="true"
              className={`h-2 w-2 shrink-0 rounded-full ${
                autoRecord.enabled ? "bg-emerald-500" : "bg-muted/40"
              }`}
            />
            <span className="leading-snug">{autoSummary}</span>
          </div>
        </section>

        {/* Блок «Последняя» — быстрый переход к самой свежей записи */}
        {latest && (
          <section className="space-y-2.5">
            <h3 className="px-1 text-xs font-semibold text-muted">Последняя</h3>
            <button
              type="button"
              onClick={() => onSelectRecording(latest.id)}
              className="group flex w-full items-center gap-3.5 rounded-2xl border border-border/75 bg-surface px-4 py-3.5 text-left shadow-2xs transition-colors hover:border-accent/45 hover:bg-surface-secondary/40"
            >
              <div className="flex h-9 w-9 shrink-0 items-center justify-center rounded-xl bg-surface-secondary text-muted transition-colors group-hover:text-accent">
                <AudioLines className="h-4 w-4" />
              </div>
              <div className="min-w-0 flex-1">
                <div className="truncate text-sm font-medium text-foreground">
                  {latest.title}
                </div>
                <div className="mt-1 flex flex-wrap items-center gap-2 text-xs text-muted">
                  <span>{formatDateTime(latest.started_at)}</span>
                  <span className="font-mono tabular-nums">
                    {formatShortDuration(latest.duration_s)}
                  </span>
                  {latestGroup && (
                    <span className="inline-flex items-center gap-1 rounded-md bg-accent/10 px-1.5 py-0.5 text-[10.5px] font-medium text-accent">
                      {latestGroup.color && (
                        <span
                          aria-hidden="true"
                          className="h-1.5 w-1.5 rounded-full"
                          style={{ backgroundColor: latestGroup.color }}
                        />
                      )}
                      <span className="max-w-[120px] truncate">{latestGroup.name}</span>
                    </span>
                  )}
                  {latestCategory && (
                    <span className="max-w-[110px] truncate rounded-md bg-surface-secondary px-1.5 py-0.5 text-[10.5px] text-muted">
                      {latestCategory}
                    </span>
                  )}
                </div>
              </div>
              {latestBadge ? (
                <span
                  className={`shrink-0 rounded-md px-2 py-0.5 text-[11px] font-medium ${recordingBadgeClass(
                    latestBadge.tone,
                  )}`}
                >
                  {latestBadge.text}
                </span>
              ) : (
                <span className="shrink-0 rounded-md bg-emerald-500/12 px-2 py-0.5 text-[11px] font-medium text-emerald-600 dark:text-emerald-400">
                  Готово
                </span>
              )}
              <ChevronRight className="h-4 w-4 shrink-0 text-muted transition-transform group-hover:translate-x-0.5 group-hover:text-foreground" />
            </button>
          </section>
        )}
      </div>
    </main>
  );
}
