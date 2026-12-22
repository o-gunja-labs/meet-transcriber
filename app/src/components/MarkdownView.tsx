import { memo, useCallback, useMemo, type ReactNode } from "react";
import { api } from "../lib/ipc";
import { playClock } from "../lib/store";

interface Props {
  content: string;
  className?: string;
  onSeekTimecode?: (seconds: number) => void;
}

const TIMECODE_RE = /\[(\d{1,2}):(\d{2})(?::(\d{2}))?\]/;

function parseTimecode(a: string, b: string, c?: string): number {
  if (c !== undefined) {
    return Number(a) * 3600 + Number(b) * 60 + Number(c);
  }
  return Number(a) * 60 + Number(b);
}

/**
 * Безопасный рендерер Markdown с кликабельными таймкодами [MM:SS] / [H:MM:SS],
 * таблицами, списками, цитатами и кодом.
 */
export const MarkdownView = memo(function MarkdownView({
  content,
  className = "",
  onSeekTimecode,
}: Props) {
  const seek = useCallback(
    (sec: number) => {
      if (onSeekTimecode) {
        onSeekTimecode(sec);
      } else {
        playClock.seek(sec);
      }
    },
    [onSeekTimecode],
  );

  const blocks = useMemo(() => {
    const lines = content.replace(/\r\n/g, "\n").split("\n");
    const blocks: ReactNode[] = [];
    let i = 0;

  while (i < lines.length) {
    const line = lines[i];

    // Пустая строка
    if (!line.trim()) {
      i++;
      continue;
    }

    // Блок кода ```
    if (line.trimStart().startsWith("```")) {
      const codeLines: string[] = [];
      i++;
      while (i < lines.length && !lines[i].trimStart().startsWith("```")) {
        codeLines.push(lines[i]);
        i++;
      }
      if (i < lines.length) i++;
      blocks.push(
        <pre
          key={`code-${i}`}
          className="overflow-x-auto rounded-xl bg-surface-secondary/80 p-3 font-mono text-xs leading-relaxed text-foreground/90"
        >
          <code>{codeLines.join("\n")}</code>
        </pre>,
      );
      continue;
    }

    // Заголовки #..###### (включая возможные ведущие пробелы)
    const headingMatch = line.match(/^\s*(#{1,6})\s+(.+)$/);
    if (headingMatch) {
      const level = headingMatch[1].length;
      const text = headingMatch[2].trim();
      const cls =
        level === 1
          ? "mt-6 border-b border-separator/60 pb-2 text-[17px] font-semibold tracking-tight text-foreground first:mt-0"
          : level === 2
            ? "mt-5 text-[15px] font-semibold tracking-tight text-foreground first:mt-0"
            : "mt-3.5 text-[13.5px] font-semibold text-foreground/95 first:mt-0";
      blocks.push(
        <div key={`h-${i}`} className={cls}>
          {renderInline(text, seek)}
        </div>,
      );
      i++;
      continue;
    }

    // Горизонтальная линия
    if (/^\s*([-*_])\1{2,}\s*$/.test(line)) {
      blocks.push(<hr key={`hr-${i}`} className="my-3 border-separator/60" />);
      i++;
      continue;
    }

    // Цитата >
    if (line.trimStart().startsWith(">")) {
      const quoteLines: string[] = [];
      while (i < lines.length && lines[i].trimStart().startsWith(">")) {
        quoteLines.push(lines[i].trimStart().replace(/^>\s?/, ""));
        i++;
      }
      blocks.push(
        <blockquote
          key={`q-${i}`}
          className="border-l-2 border-accent/60 pl-3 text-sm italic text-muted"
        >
          {renderInline(quoteLines.join(" "), seek)}
        </blockquote>,
      );
      continue;
    }

    // Таблица Markdown
    if (
      line.includes("|") &&
      i + 1 < lines.length &&
      /^\s*\|?[\s:-]+\|[\s|:-]*$/.test(lines[i + 1])
    ) {
      const parseRow = (row: string) =>
        row
          .trim()
          .replace(/^\|/, "")
          .replace(/\|$/, "")
          .split("|")
          .map((cell) => cell.trim());

      const headers = parseRow(line);
      i += 2;
      const rows: string[][] = [];
      while (i < lines.length && lines[i].includes("|") && lines[i].trim()) {
        rows.push(parseRow(lines[i]));
        i++;
      }
      blocks.push(
        <div
          key={`tbl-${i}`}
          className="overflow-x-auto rounded-xl border border-border/60"
        >
          <table className="w-full border-collapse text-left text-xs">
            <thead className="bg-surface-secondary/70 text-muted">
              <tr>
                {headers.map((h, hi) => (
                  <th key={hi} className="px-3 py-2 font-semibold">
                    {renderInline(h, seek)}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody className="divide-y divide-separator/50">
              {rows.map((row, ri) => (
                <tr key={ri} className="hover:bg-surface-secondary/30">
                  {row.map((cell, ci) => (
                    <td key={ci} className="px-3 py-2 align-top text-foreground/90">
                      {renderInline(cell, seek)}
                    </td>
                  ))}
                </tr>
              ))}
            </tbody>
          </table>
        </div>,
      );
      continue;
    }

    // Маркированный список (включая чеклисты - [ ] / - [x])
    if (/^\s*[-*•]\s+/.test(line)) {
      const items: string[] = [];
      while (i < lines.length && /^\s*[-*•]\s+/.test(lines[i])) {
        items.push(lines[i].replace(/^\s*[-*•]\s+/, ""));
        i++;
      }
      const hasCheckboxes = items.some((it) => /^\[[ xX]\]\s+/.test(it));
      blocks.push(
        <ul
          key={`ul-${i}`}
          className={
            hasCheckboxes
              ? "space-y-1.5 text-[13.5px] leading-relaxed"
              : "list-disc space-y-1.5 pl-5 text-[13.5px] leading-relaxed marker:text-muted/70"
          }
        >
          {items.map((item, idx) => {
            const chk = item.match(/^\[([ xX])\]\s+(.+)$/);
            if (chk) {
              const done = chk[1].toLowerCase() === "x";
              return (
                <li
                  key={idx}
                  className="flex items-start gap-2 text-foreground/95"
                >
                  <span
                    aria-hidden="true"
                    className={`mt-1 flex h-3.5 w-3.5 shrink-0 items-center justify-center rounded-[4px] border text-[10px] ${
                      done
                        ? "border-accent bg-accent text-accent-foreground"
                        : "border-border bg-surface"
                    }`}
                  >
                    {done ? "✓" : ""}
                  </span>
                  <span className={done ? "text-muted line-through" : ""}>
                    {renderInline(chk[2], seek)}
                  </span>
                </li>
              );
            }
            return (
              <li key={idx} className="text-foreground/95">
                {renderInline(item, seek)}
              </li>
            );
          })}
        </ul>,
      );
      continue;
    }

    // Нумерованный список
    if (/^\s*\d+[.)]\s+/.test(line)) {
      const items: string[] = [];
      while (i < lines.length && /^\s*\d+[.)]\s+/.test(lines[i])) {
        items.push(lines[i].replace(/^\s*\d+[.)]\s+/, ""));
        i++;
      }
      blocks.push(
        <ol
          key={`ol-${i}`}
          className="list-decimal space-y-1 pl-5 text-sm leading-relaxed"
        >
          {items.map((item, idx) => (
            <li key={idx} className="text-foreground/95">
              {renderInline(item, seek)}
            </li>
          ))}
        </ol>,
      );
      continue;
    }

    // Обычный абзац (собираем подряд идущие текстовые строки)
    const para: string[] = [];
    while (
      i < lines.length &&
      lines[i].trim() &&
      !/^\s*#{1,6}\s+\S/.test(lines[i]) &&
      !lines[i].trimStart().startsWith("```") &&
      !lines[i].trimStart().startsWith(">") &&
      !/^\s*[-*•]\s+/.test(lines[i]) &&
      !/^\s*\d+[.)]\s+/.test(lines[i])
    ) {
      para.push(lines[i].trim());
      i++;
    }
    if (para.length === 0) {
      // Гарантия прогресса цикла на любых неполных маркерах (например, одинокий `#` при стриминге)
      para.push(lines[i].trim());
      i++;
    }
    blocks.push(
      <p key={`p-${i}`} className="text-sm leading-relaxed text-foreground/95">
        {renderInline(para.join(" "), seek)}
      </p>,
    );
    }
    return blocks;
  }, [content, seek]);

  return <div className={`space-y-2.5 ${className}`}>{blocks}</div>;
});

function renderInline(
  text: string,
  onSeek: (sec: number) => void,
  depth = 0,
): ReactNode[] {
  const tokenRe =
    /(\*\*[^*]+\*\*|`[^`]+`|\[[^\]]+\]\(https?:\/\/[^)]+\)|\[\d{1,2}:\d{2}(?::\d{2})?\]|\*[^*]+\*)/g;
  const parts = text.split(tokenRe);
  return parts.map((part, idx) => {
    if (!part) return null;

    if (part.startsWith("**") && part.endsWith("**") && part.length > 4) {
      return (
        <strong key={idx} className="font-semibold text-foreground">
          {depth < 4 ? renderInline(part.slice(2, -2), onSeek, depth + 1) : part.slice(2, -2)}
        </strong>
      );
    }

    if (part.startsWith("`") && part.endsWith("`") && part.length > 2) {
      return (
        <code
          key={idx}
          className="rounded-md bg-surface-secondary px-1.5 py-0.5 font-mono text-[12px] text-foreground"
        >
          {part.slice(1, -1)}
        </code>
      );
    }

    const linkMatch = part.match(/^\[([^\]]+)\]\((https?:\/\/[^)]+)\)$/);
    if (linkMatch) {
      const url = linkMatch[2];
      return (
        <a
          key={idx}
          href={url}
          target="_blank"
          rel="noreferrer"
          onClick={(e) => {
            e.preventDefault();
            api.openPath(url).catch(() => window.open(url, "_blank"));
          }}
          className="font-medium text-accent underline-offset-2 hover:underline"
        >
          {linkMatch[1]}
        </a>
      );
    }

    const tcMatch = part.match(TIMECODE_RE);
    if (tcMatch && tcMatch[0] === part) {
      const sec = parseTimecode(tcMatch[1], tcMatch[2], tcMatch[3]);
      return (
        <button
          key={idx}
          type="button"
          onClick={() => onSeek(sec)}
          title="Перейти к этому моменту в записи"
          className="ml-1 inline-flex items-center rounded-md bg-accent/12 px-1.5 py-0.5 font-mono text-[11px] font-medium tabular-nums text-accent transition-colors hover:bg-accent/22"
        >
          {part.slice(1, -1)}
        </button>
      );
    }

    if (part.startsWith("*") && part.endsWith("*") && part.length > 2) {
      return (
        <em key={idx} className="italic">
          {part.slice(1, -1)}
        </em>
      );
    }

    return <span key={idx}>{part}</span>;
  });
}
