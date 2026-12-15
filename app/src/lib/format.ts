export function formatDuration(seconds: number): string {
  if (!Number.isFinite(seconds) || seconds <= 0) return "0:00";
  const total = Math.round(seconds);
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = total % 60;
  if (h > 0) {
    return `${h}:${String(m).padStart(2, "0")}:${String(s).padStart(2, "0")}`;
  }
  return `${m}:${String(s).padStart(2, "0")}`;
}

export function formatShortDuration(seconds: number): string {
  if (!Number.isFinite(seconds) || seconds <= 0) return "0 мин";
  if (seconds < 60) return `${Math.round(seconds)} с`;
  const mins = Math.round(seconds / 60);
  const h = Math.floor(mins / 60);
  const m = mins % 60;
  if (h === 0) return `${m} мин`;
  return m > 0 ? `${h} ч ${m} мин` : `${h} ч`;
}

export function formatDateTime(iso: string): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  return new Intl.DateTimeFormat("ru-RU", {
    day: "numeric",
    month: "short",
    hour: "2-digit",
    minute: "2-digit",
  }).format(d);
}

export function formatDateFull(iso: string): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  return new Intl.DateTimeFormat("ru-RU", {
    day: "numeric",
    month: "long",
    year: "numeric",
    hour: "2-digit",
    minute: "2-digit",
  }).format(d);
}

const SPEAKER_PALETTE = [
  "bg-blue-500/15 text-blue-600 dark:text-blue-400",
  "bg-violet-500/15 text-violet-600 dark:text-violet-400",
  "bg-emerald-500/15 text-emerald-600 dark:text-emerald-400",
  "bg-amber-500/15 text-amber-700 dark:text-amber-400",
  "bg-rose-500/15 text-rose-600 dark:text-rose-400",
  "bg-cyan-500/15 text-cyan-700 dark:text-cyan-400",
];

export function speakerBadgeClass(name: string): string {
  if (name === "Вы") {
    return "bg-accent/15 text-accent";
  }
  let hash = 0;
  for (let i = 0; i < name.length; i++) {
    hash = (hash * 31 + name.charCodeAt(i)) | 0;
  }
  return SPEAKER_PALETTE[Math.abs(hash) % SPEAKER_PALETTE.length];
}

export const PHRASE_TYPE_LABELS: Record<
  string,
  { label: string; className: string }
> = {
  decision: {
    label: "Решение",
    className: "bg-emerald-500/15 text-emerald-600 dark:text-emerald-400",
  },
  task: {
    label: "Задача",
    className: "bg-blue-500/15 text-blue-600 dark:text-blue-400",
  },
  question: {
    label: "Вопрос",
    className: "bg-violet-500/15 text-violet-600 dark:text-violet-400",
  },
  risk: {
    label: "Риск",
    className: "bg-rose-500/15 text-rose-600 dark:text-rose-400",
  },
  idea: {
    label: "Идея",
    className: "bg-amber-500/15 text-amber-700 dark:text-amber-400",
  },
};

export const CATEGORY_LABELS: Record<string, string> = {
  daily: "Дейлик",
  planning: "Планирование",
  one_on_one: "1 на 1",
  client: "Встреча с клиентом",
  interview: "Собеседование",
  retro: "Ретро",
  demo: "Демо",
  design: "Дизайн и архитектура",
  other: "Другое",
};

export function categoryLabel(id: string | null): string | null {
  if (!id) return null;
  return CATEGORY_LABELS[id] ?? id;
}
