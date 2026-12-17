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

const DATE_TIME_FMT = new Intl.DateTimeFormat("ru-RU", {
  day: "numeric",
  month: "short",
  hour: "2-digit",
  minute: "2-digit",
});

const DATE_FULL_FMT = new Intl.DateTimeFormat("ru-RU", {
  day: "numeric",
  month: "long",
  year: "numeric",
  hour: "2-digit",
  minute: "2-digit",
});

export function formatDateTime(iso: string): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  return DATE_TIME_FMT.format(d);
}

export function formatDateFull(iso: string): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  return DATE_FULL_FMT.format(d);
}

export function formatStorageBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 Б";
  const units = ["Б", "КБ", "МБ", "ГБ"];
  let val = bytes;
  let idx = 0;
  while (val >= 1024 && idx < units.length - 1) {
    val /= 1024;
    idx++;
  }
  return idx === 0 ? `${Math.round(val)} Б` : `${val.toFixed(val >= 10 ? 0 : 1)} ${units[idx]}`;
}

const SPEAKER_PALETTE = [
  "bg-blue-500/14 text-blue-700 dark:text-blue-400",
  "bg-violet-500/14 text-violet-700 dark:text-violet-400",
  "bg-emerald-500/14 text-emerald-700 dark:text-emerald-400",
  "bg-amber-500/14 text-amber-700 dark:text-amber-400",
  "bg-rose-500/14 text-rose-700 dark:text-rose-400",
  "bg-cyan-500/14 text-cyan-700 dark:text-cyan-400",
];

const SPEAKER_BAR_PALETTE = [
  "bg-blue-500/80",
  "bg-violet-500/80",
  "bg-emerald-500/80",
  "bg-amber-500/80",
  "bg-rose-500/80",
  "bg-cyan-500/80",
];

function speakerPaletteIndex(name: string): number {
  let hash = 0;
  for (let i = 0; i < name.length; i++) {
    hash = (hash * 31 + name.charCodeAt(i)) | 0;
  }
  return Math.abs(hash) % SPEAKER_PALETTE.length;
}

export function speakerBadgeClass(name: string): string {
  if (name === "Вы") {
    return "bg-accent/15 text-accent";
  }
  return SPEAKER_PALETTE[speakerPaletteIndex(name)];
}

export function speakerBarClass(name: string): string {
  if (name === "Вы") {
    return "bg-accent/80";
  }
  return SPEAKER_BAR_PALETTE[speakerPaletteIndex(name)];
}

export interface PhraseTypeMeta {
  label: string;
  className: string;
  dotClass: string;
}

export const PHRASE_TYPE_LABELS: Record<string, PhraseTypeMeta> = {
  decision: {
    label: "Решение",
    className: "bg-emerald-500/14 text-emerald-700 dark:text-emerald-400",
    dotClass: "bg-emerald-500",
  },
  task: {
    label: "Задача",
    className: "bg-blue-500/14 text-blue-700 dark:text-blue-400",
    dotClass: "bg-blue-500",
  },
  action: {
    label: "Задача",
    className: "bg-blue-500/14 text-blue-700 dark:text-blue-400",
    dotClass: "bg-blue-500",
  },
  risk: {
    label: "Риск",
    className: "bg-rose-500/14 text-rose-700 dark:text-rose-400",
    dotClass: "bg-rose-500",
  },
  question: {
    label: "Вопрос",
    className: "bg-violet-500/14 text-violet-700 dark:text-violet-400",
    dotClass: "bg-violet-500",
  },
  objection: {
    label: "Возражение",
    className: "bg-orange-500/14 text-orange-700 dark:text-orange-400",
    dotClass: "bg-orange-500",
  },
  agreement: {
    label: "Согласие",
    className: "bg-teal-500/14 text-teal-700 dark:text-teal-400",
    dotClass: "bg-teal-500",
  },
  idea: {
    label: "Идея",
    className: "bg-amber-500/14 text-amber-700 dark:text-amber-400",
    dotClass: "bg-amber-500",
  },
  blocker: {
    label: "Блокер",
    className: "bg-rose-500/14 text-rose-700 dark:text-rose-400",
    dotClass: "bg-rose-500",
  },
  followup: {
    label: "Продолжение",
    className: "bg-cyan-500/14 text-cyan-700 dark:text-cyan-400",
    dotClass: "bg-cyan-500",
  },
  key_point: {
    label: "Ключевое",
    className: "bg-amber-500/14 text-amber-700 dark:text-amber-400",
    dotClass: "bg-amber-500",
  },
  insight: {
    label: "Наблюдение",
    className: "bg-indigo-500/14 text-indigo-700 dark:text-indigo-400",
    dotClass: "bg-indigo-500",
  },
  note: {
    label: "Заметка",
    className: "bg-surface-secondary text-foreground/80",
    dotClass: "bg-muted",
  },
  statement: {
    label: "Утверждение",
    className: "bg-surface-secondary text-muted",
    dotClass: "bg-muted",
  },
};

export const PHRASE_TYPE_ORDER = [
  "decision",
  "task",
  "risk",
  "question",
  "objection",
  "agreement",
  "idea",
  "blocker",
  "followup",
  "key_point",
  "insight",
  "note",
] as const;

export function normalizePhraseType(raw: string | null | undefined): string {
  const key = (raw ?? "").trim().toLowerCase();
  if (key === "action") return "task";
  if (key === "follow_up") return "followup";
  return key;
}

/** Обычные утверждения (statement) не выделяются как отдельные метки и фильтры. */
export function isVisiblePhraseType(raw: string | null | undefined): boolean {
  const key = normalizePhraseType(raw);
  return key.length > 0 && key !== "statement";
}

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

const CATEGORY_ALIASES: Record<string, string> = {
  standup: "Дейлик",
  architecture: "Архитектура",
  "1on1": "1 на 1",
  meeting: "Встреча",
  personal: "Личное",
  sync: "Синхронизация",
  brainstorm: "Мозговой штурм",
  status: "Статус",
  review: "Ревью",
  sales: "Продажи",
  support: "Поддержка",
};

export function categoryLabel(id: string | null): string | null {
  if (!id) return null;
  return CATEGORY_LABELS[id] ?? CATEGORY_ALIASES[id.toLowerCase()] ?? id;
}
