/**
 * Превращает упоминания задач Jira (`SMDEV-123`, `SMDEV 123`) и устные кириллические алиасы
 * (`смдев 123`, `фабрика-42`) в Markdown-ссылки `[SMDEV-123](https://.../browse/SMDEV-123)`,
 * не затрагивая уже оформленные ссылки и URL.
 */
export function linkJiraMarkdown(
  text: string,
  baseUrl?: string | null,
  projects?: string[] | null,
  aliases?: Record<string, string[]> | null,
): string {
  const base = baseUrl?.trim().replace(/\/+$/, "");
  if (!base) return text;
  const projList = (projects ?? []).map((p) => p.trim().toUpperCase()).filter(Boolean);
  const aliasEntries = Object.entries(aliases ?? {});
  if (projList.length === 0 && aliasEntries.length === 0) return text;

  let out = text;

  // 1. Прямые ключи `PROJ-123` и `PROJ 123`
  for (const code of projList) {
    const escaped = escapeRegExp(code);
    const re = new RegExp(`(^|[^\\p{L}\\p{N}[/_])(${escaped})[-–—\\s#]+(\\d+)(?![\\p{L}\\p{N}])`, "gu");
    out = out.replace(re, (_m, lead: string, _p: string, num: string) => {
      const key = `${code}-${num}`;
      return `${lead}[${key}](${base}/browse/${key})`;
    });
  }

  // 2. Устные алиасы (без учёта регистра, ё -> е)
  for (const [rawCode, list] of aliasEntries) {
    const code = rawCode.trim().toUpperCase();
    if (!code || !Array.isArray(list)) continue;
    const sorted = [...list]
      .map((a) => a.trim())
      .filter((a) => a.length >= 2)
      .sort((a, b) => b.length - a.length);
    for (const alias of sorted) {
      const pattern = escapeRegExp(alias).replace(/[её]/gi, "[её]");
      const re = new RegExp(
        `(^|[^\\p{L}\\p{N}[/_])(${pattern})[-–—\\s#]+(\\d+)(?![\\p{L}\\p{N}])`,
        "giu",
      );
      out = out.replace(re, (_m, lead: string, _a: string, num: string) => {
        const key = `${code}-${num}`;
        return `${lead}[${key}](${base}/browse/${key})`;
      });
    }
  }

  return out;
}

function escapeRegExp(s: string): string {
  return s.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}
