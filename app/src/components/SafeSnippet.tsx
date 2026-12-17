import { memo } from "react";

interface Props {
  snippet: string;
  className?: string;
}

/**
 * Безопасный рендер FTS5-сниппетов без `dangerouslySetInnerHTML`:
 * превращает только `<mark>...</mark>` в JSX `<mark>`, а весь остальной текст
 * (включая XML/HTML-теги из обсуждений кода) экранирует автоматически через React.
 */
export const SafeSnippet = memo(function SafeSnippet({ snippet, className }: Props) {
  const parts: Array<{ text: string; mark: boolean }> = [];
  const re = /<mark>([\s\S]*?)<\/mark>/g;
  let last = 0;
  let m: RegExpExecArray | null;
  while ((m = re.exec(snippet)) !== null) {
    if (m.index > last) {
      parts.push({ text: snippet.slice(last, m.index), mark: false });
    }
    parts.push({ text: m[1], mark: true });
    last = m.index + m[0].length;
  }
  if (last < snippet.length) {
    parts.push({ text: snippet.slice(last), mark: false });
  }

  return (
    <span className={className}>
      {parts.map((p, idx) =>
        p.mark ? (
          <mark
            key={idx}
            className="rounded-xs bg-accent/20 px-0.5 text-foreground"
          >
            {p.text}
          </mark>
        ) : (
          <span key={idx}>{p.text}</span>
        ),
      )}
    </span>
  );
});
