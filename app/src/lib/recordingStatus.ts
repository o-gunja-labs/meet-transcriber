import type { JobInfo, RecordingSnapshot, RecordingSummary, Settings } from "./types";

export interface RecordingBadge {
  text: string;
  tone: "recording" | "running" | "queued" | "error" | "muted";
}

function stageText(stage: string, message: string): string {
  if (message.trim()) return message.trim();
  switch (stage) {
    case "decode":
      return "Декодирование";
    case "vad":
      return "Поиск речи";
    case "asr":
    case "transcribe":
      return "Расшифровка";
    case "diarize":
    case "diarization":
      return "Спикеры";
    case "voices":
      return "Узнавание голосов";
    case "save":
      return "Сохранение";
    default:
      return "Обработка";
  }
}

/**
 * Бейдж текущего состояния записи для списка и LibraryHome.
 * Возвращает null, если встреча готова (есть расшифровка и нет активной задачи).
 */
export function getRecordingBadge(
  rec: RecordingSummary,
  job: JobInfo | undefined,
  activeRec: RecordingSnapshot | undefined,
): RecordingBadge | null {
  if (activeRec?.active && activeRec.id === rec.id) {
    return { text: "Идёт запись", tone: "recording" };
  }

  if (job) {
    if (job.status === "queued") {
      return { text: "В очереди", tone: "queued" };
    }
    if (job.status === "running") {
      const pct = Math.max(0, Math.min(100, Math.round(job.percent)));
      const label = stageText(job.stage, job.message);
      return {
        text: pct > 0 ? `${pct}% ${label}` : `${label}…`,
        tone: "running",
      };
    }
    if (job.status === "failed") {
      return { text: "Ошибка", tone: "error" };
    }
  }

  if (!rec.has_transcript) {
    return { text: "Не расшифровано", tone: "muted" };
  }

  if (rec.transcript_phase === "text_only") {
    return { text: "Без спикеров", tone: "muted" };
  }

  return null;
}

export function recordingBadgeClass(tone: RecordingBadge["tone"]): string {
  switch (tone) {
    case "recording":
      return "bg-rose-500/15 text-rose-600 dark:text-rose-400";
    case "running":
      return "bg-accent/15 text-accent";
    case "queued":
      return "bg-amber-500/15 text-amber-700 dark:text-amber-400";
    case "error":
      return "bg-danger/15 text-danger";
    case "muted":
      return "bg-surface-secondary text-muted";
  }
}

/** Человекочитаемое описание настроек автозаписи с программами звонков. */
export function formatAutoRecordSummary(auto: Settings["auto_record"]): string {
  if (!auto.enabled) {
    return "Автозапись звонков выключена";
  }
  const names: string[] = [];
  for (const raw of auto.processes) {
    const clean = raw.replace(/\.(exe|app)$/i, "").trim();
    if (clean && !names.includes(clean)) {
      names.push(clean);
    }
  }
  if (auto.call_sites.length > 0 && !names.includes("браузеры")) {
    names.push("браузеры");
  }
  if (names.length === 0) {
    return "Автозапись звонков включена";
  }
  return `Автозапись включена: ${names.join(", ")}`;
}
