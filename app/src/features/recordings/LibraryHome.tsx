import { AudioLines, ChevronRight, Circle, Upload } from "lucide-react";
import { Button } from "../../components/ui/button";
import { formatDateTime, formatShortDuration } from "../../lib/format";
import { api } from "../../lib/ipc";
import { useRecordingStore } from "../../lib/recordingStore";
import type { RecordingSummary } from "../../lib/types";

interface Props {
  recordings: RecordingSummary[];
  totalCount: number;
  autoRecordEnabled: boolean;
  onStartRecord: () => void;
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
 * Домашний экран раздела «Записи» (по структуре 0.6.8 в shadcn/ui),
 * показывается, когда в списке не выбрана конкретная встреча.
 */
export function LibraryHome({
  recordings,
  totalCount,
  autoRecordEnabled,
  onStartRecord,
  onSelectRecording,
}: Props) {
  const recording = useRecordingStore((s) => s.recording);
  const latest = recordings[0] ?? null;

  const handleImport = async () => {
    const imported = await api.pickAndImportAudio().catch(() => null);
    if (imported) onSelectRecording(imported.id);
  };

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

        {/* Карточка быстрого старта новой встречи (как в 0.6.8) */}
        <section className="rounded-2xl border border-border/75 bg-surface p-6 shadow-2xs">
          <div className="space-y-1.5">
            <h3 className="text-base font-semibold tracking-tight text-foreground">
              Новая встреча
            </h3>
            <p className="text-xs leading-relaxed text-muted">
              {autoRecordEnabled
                ? "Meet начнёт запись сам, когда начнётся звонок. Можно начать и вручную или импортировать готовый аудиофайл."
                : "Начните запись вручную или импортируйте готовый аудиофайл с диска."}
            </p>
          </div>

          <div className="mt-5 flex flex-wrap items-center gap-2.5">
            <Button
              size="default"
              variant="default"
              disabled={recording.active}
              className="h-9 gap-2 rounded-xl px-4 text-xs font-medium"
              onClick={onStartRecord}
            >
              <Circle className="h-2.5 w-2.5 fill-current" />
              {recording.active ? "Запись уже идёт" : "Начать запись"}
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
                autoRecordEnabled ? "bg-emerald-500" : "bg-muted/40"
              }`}
            />
            <span>
              {autoRecordEnabled
                ? "Автозапись звонков включена"
                : "Автозапись звонков выключена"}
            </span>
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
                <div className="mt-0.5 flex items-center gap-2 text-xs text-muted">
                  <span>{formatDateTime(latest.started_at)}</span>
                  <span className="font-mono tabular-nums">
                    {formatShortDuration(latest.duration_s)}
                  </span>
                </div>
              </div>
              <span
                className={`shrink-0 rounded-md px-2 py-0.5 text-[11px] font-medium ${
                  latest.has_transcript
                    ? "bg-emerald-500/12 text-emerald-600 dark:text-emerald-400"
                    : "bg-surface-secondary text-muted"
                }`}
              >
                {latest.has_transcript ? "Готово" : "Без текста"}
              </span>
              <ChevronRight className="h-4 w-4 shrink-0 text-muted transition-transform group-hover:translate-x-0.5 group-hover:text-foreground" />
            </button>
          </section>
        )}
      </div>
    </main>
  );
}
