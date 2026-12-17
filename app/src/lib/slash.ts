import type { HarnessCommand } from "./types";

export const FALLBACK_MEET_COMMANDS: HarnessCommand[] = [
  { name: "summary", hint: "", description: "Краткие промежуточные итоги обсуждения", source: "meet" },
  { name: "tasks", hint: "", description: "Список задач и договорённостей со звонка", source: "meet" },
  { name: "decisions", hint: "", description: "Какие решения уже приняты", source: "meet" },
  { name: "risks", hint: "", description: "Риски и открытые вопросы прямо сейчас", source: "meet" },
  { name: "brief", hint: "", description: "Что было за последние 5 минут и что ждут от вас", source: "meet" },
  { name: "help", hint: "", description: "Показать все команды и доступные навыки харнесса", source: "meet" },
  { name: "mcp", hint: "", description: "Список настроенных MCP-серверов харнесса", source: "meet" },
  { name: "model", hint: "[модель]", description: "Показать текущую модель или переключить модель", source: "meet" },
  { name: "clear", hint: "", description: "Очистить переписку текущей сессии", source: "meet" },
];

export const MEET_PROMPT_EXPANSIONS: Record<string, string> = {
  summary: "Кратко подведи промежуточные итоги того, что уже обсудили.",
  tasks: "Выпиши все задачи и договорённости, которые прозвучали на этом созвоне.",
  decisions: "Какие решения уже приняты на этом звонке?",
  risks: "Какие риски или открытые вопросы сейчас звучат?",
  brief: "Кратко перескажи, что обсуждали за последние 5 минут и что от меня ждут.",
};

export interface SlashSuggestion {
  key: string;
  name: string;
  rawName: string;
  hint?: string;
  description: string;
  source: string;
  tag?: string;
  /** Если `true` — Enter сразу отправляет команду; иначе подставляет `/name ` для ввода аргументов. */
  sendOnSelect: boolean;
  completionText: string;
}

/** Разобрать слэш-запрос в начале поля ввода (`/new` -> `"new"`, `/` -> `""`; иначе `null`). */
export function parseSlashQuery(input: string): string | null {
  const trimmed = input.trimStart();
  if (!trimmed.startsWith("/") || trimmed.startsWith("//")) return null;
  if (/\s/.test(trimmed)) return null;
  return trimmed.slice(1);
}

/** Отфильтровать команды Meet, встроенные команды CLI и навыки (skills) харнесса. */
export function matchSlashSuggestions(
  commands: HarnessCommand[],
  input: string,
  limit = 40,
): SlashSuggestion[] {
  const query = parseSlashQuery(input);
  if (query === null) return [];
  const q = query.toLowerCase();

  const pool = commands.length > 0 ? commands : FALLBACK_MEET_COMMANDS;
  const seen = new Set<string>();
  const unique = pool.filter((c) => {
    const k = c.name.trim().toLowerCase();
    if (!k || seen.has(k)) return false;
    seen.add(k);
    return true;
  });

  const starts: HarnessCommand[] = [];
  const contains: HarnessCommand[] = [];
  for (const c of unique) {
    const nl = c.name.toLowerCase();
    const dl = c.description.toLowerCase();
    const pl = (c.plugin ?? "").toLowerCase();
    if (!q || nl.startsWith(q)) {
      starts.push(c);
    } else if (nl.includes(q) || dl.includes(q) || pl.includes(q)) {
      contains.push(c);
    }
  }

  return [...starts, ...contains].slice(0, limit).map((c) => {
    const needsArg = Boolean(c.hint?.trim()) || c.source === "skill";
    const tag =
      c.source === "skill"
        ? c.plugin
          ? `${c.plugin}`
          : "навык"
        : c.source === "cli"
          ? "CLI"
          : undefined;
    return {
      key: `${c.source}:${c.name}`,
      name: `/${c.name}`,
      rawName: c.name,
      hint: c.hint?.trim() || undefined,
      description: c.description,
      source: c.source,
      tag,
      sendOnSelect: !needsArg,
      completionText: needsArg ? `/${c.name} ` : `/${c.name}`,
    };
  });
}
