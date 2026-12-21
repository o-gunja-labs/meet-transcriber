import { useEffect, useState } from "react";
import {
  CheckCircle2,
  ChevronDown,
  ChevronUp,
  CircleHelp,
  Clock,
  Lightbulb,
  ListChecks,
  RefreshCw,
  Sparkles,
} from "lucide-react";
import { Button } from "../../components/ui/button";
import { Spinner } from "../../components/ui/spinner";
import type { LiveSummaryState } from "../../lib/types";

interface Props {
  summary: LiveSummaryState | null;
  busy: boolean;
  hasSegments: boolean;
  dnd?: boolean;
  compact?: boolean;
  defaultExpanded?: boolean;
  storageKey?: string;
  onRefresh: () => void;
}

function pluralRu(n: number, one: string, few: string, many: string): string {
  const mod10 = n % 10;
  const mod100 = n % 100;
  if (mod10 === 1 && mod100 !== 11) return `${n} ${one}`;
  if (mod10 >= 2 && mod10 <= 4 && (mod100 < 12 || mod100 > 14)) return `${n} ${few}`;
  return `${n} ${many}`;
}

function loadExpanded(key: string, defaultExpanded: boolean): boolean {
  try {
    const raw = localStorage.getItem(key);
    if (raw === "0") return false;
    if (raw === "1") return true;
  } catch {
    // ignore storage errors
  }
  return defaultExpanded;
}

/**
 * Сворачиваемая карточка живой сводки, закреплённая над чатом (в HUD и на экране записи).
 * Позволяет видеть тему, ключевые тезисы, решения и задачи прямо в единой вкладке «Чат».
 */
export function LiveSummaryBanner({
  summary,
  busy,
  hasSegments,
  dnd = false,
  compact = false,
  defaultExpanded = true,
  storageKey = "meet.live_summary.expanded",
  onRefresh,
}: Props) {
  const [expanded, setExpanded] = useState<boolean>(() =>
    loadExpanded(storageKey, defaultExpanded),
  );

  const hasContent = Boolean(
    summary &&
      (summary.topic.trim() ||
        summary.points.length > 0 ||
        summary.decisions.length > 0 ||
        summary.tasks.length > 0 ||
        summary.open_questions.length > 0),
  );

  useEffect(() => {
    try {
      localStorage.setItem(storageKey, expanded ? "1" : "0");
    } catch {
      // ignore storage errors
    }
  }, [expanded, storageKey]);

  const counts: string[] = [];
  if (summary) {
    if (summary.points.length > 0) {
      counts.push(pluralRu(summary.points.length, "тезис", "тезиса", "тезисов"));
    }
    if (summary.decisions.length > 0) {
      counts.push(pluralRu(summary.decisions.length, "решение", "решения", "решений"));
    }
    if (summary.tasks.length > 0) {
      counts.push(pluralRu(summary.tasks.length, "задача", "задачи", "задач"));
    }
    if (summary.open_questions.length > 0) {
      counts.push(pluralRu(summary.open_questions.length, "вопрос", "вопроса", "вопросов"));
    }
  }

  return (
    <div className="shrink-0 border-b border-separator/65 bg-surface-secondary/35">
      <div className={`flex items-center justify-between gap-2 ${compact ? "px-3 py-1.5" : "px-3.5 py-2"}`}>
        <button
          type="button"
          aria-expanded={hasContent ? expanded : false}
          onClick={() => {
            if (hasContent) setExpanded((v) => !v);
          }}
          className={`flex min-w-0 flex-1 items-center gap-1.5 text-left ${
            hasContent ? "cursor-pointer" : "cursor-default"
          }`}
        >
          <Sparkles className="h-3.5 w-3.5 shrink-0 text-accent" />
          <span className="shrink-0 text-[11.5px] font-semibold text-foreground">
            Сводка
          </span>
          {hasContent && summary?.topic.trim() ? (
            <span className="min-w-0 truncate text-[11.5px] text-foreground/80">
              {summary.topic}
            </span>
          ) : (
            <span className="min-w-0 truncate text-[11px] text-muted">
              {busy
                ? "Собираю сводку…"
                : dnd
                  ? "Автообновление выключено"
                  : hasSegments
                    ? "Обновится по ходу встречи"
                    : "Появится по ходу разговора"}
            </span>
          )}
          {hasContent && counts.length > 0 && !expanded && (
            <span className="hidden shrink-0 text-[10.5px] text-muted sm:inline">
              ({counts.join(", ")})
            </span>
          )}
        </button>

        <div className="flex shrink-0 items-center gap-1">
          <Button
            size="sm"
            variant={hasContent ? "ghost" : "secondary"}
            disabled={busy || !hasSegments}
            onClick={onRefresh}
            className={`gap-1 rounded-md px-2 text-[11px] ${compact ? "h-6" : "h-6.5"}`}
          >
            {busy ? (
              <Spinner size="sm" />
            ) : (
              <RefreshCw className="h-3 w-3 text-accent" />
            )}
            <span>{busy ? "Обновляю…" : hasContent ? "Обновить" : "Собрать"}</span>
          </Button>
          {hasContent && (
            <button
              type="button"
              aria-label={expanded ? "Свернуть сводку" : "Развернуть сводку"}
              onClick={() => setExpanded((v) => !v)}
              className="flex h-6 w-6 items-center justify-center rounded-md text-muted transition-colors hover:bg-surface-secondary hover:text-foreground"
            >
              {expanded ? (
                <ChevronUp className="h-3.5 w-3.5" />
              ) : (
                <ChevronDown className="h-3.5 w-3.5" />
              )}
            </button>
          )}
        </div>
      </div>

      {hasContent && expanded && summary && (
        <div
          className={`space-y-2.5 overflow-y-auto border-t border-separator/45 ${
            compact ? "max-h-[38vh] px-3 py-2.5" : "max-h-[240px] px-3.5 py-2.5"
          }`}
        >
          {summary.topic.trim() && (
            <div className="rounded-lg border border-border/50 bg-surface px-2.5 py-1.5">
              <p className="text-[10px] font-medium uppercase tracking-wide text-muted">
                Тема
              </p>
              <p className="mt-0.5 text-xs font-semibold text-foreground">
                {summary.topic}
              </p>
            </div>
          )}

          {summary.points.length > 0 && (
            <div className="space-y-1">
              <div className="flex items-center gap-1.5 text-[11px] font-semibold text-foreground/90">
                <Lightbulb className="h-3 w-3 text-accent" />
                Главное
              </div>
              <ul className="space-y-1 text-[11.5px] leading-relaxed text-foreground/90">
                {summary.points.map((p) => (
                  <li key={p.id} className="flex items-start gap-2">
                    <span className="mt-1.5 h-1.5 w-1.5 shrink-0 rounded-full bg-accent/70" />
                    <span>{p.text}</span>
                  </li>
                ))}
              </ul>
            </div>
          )}

          {summary.decisions.length > 0 && (
            <div className="space-y-1">
              <div className="flex items-center gap-1.5 text-[11px] font-semibold text-foreground/90">
                <CheckCircle2 className="h-3 w-3 text-emerald-500" />
                Решения
              </div>
              <ul className="space-y-1 text-[11.5px] leading-relaxed text-foreground/90">
                {summary.decisions.map((d) => (
                  <li key={d.id} className="flex items-start gap-2">
                    <span className="mt-1.5 h-1.5 w-1.5 shrink-0 rounded-full bg-emerald-500/80" />
                    <span>{d.text}</span>
                  </li>
                ))}
              </ul>
            </div>
          )}

          {summary.tasks.length > 0 && (
            <div className="space-y-1">
              <div className="flex items-center gap-1.5 text-[11px] font-semibold text-foreground/90">
                <ListChecks className="h-3 w-3 text-amber-500" />
                Задачи
              </div>
              <ul className="space-y-1 text-[11.5px] leading-relaxed text-foreground/90">
                {summary.tasks.map((t) => (
                  <li key={t.id} className="rounded-md bg-surface px-2 py-1">
                    <p>{t.what}</p>
                    {(t.who || t.due) && (
                      <p className="mt-0.5 flex items-center gap-1.5 text-[10.5px] text-muted">
                        {t.who && <span>{t.who}</span>}
                        {t.due && (
                          <span className="inline-flex items-center gap-0.5">
                            <Clock className="h-2.5 w-2.5" />
                            {t.due}
                          </span>
                        )}
                      </p>
                    )}
                  </li>
                ))}
              </ul>
            </div>
          )}

          {summary.open_questions.length > 0 && (
            <div className="space-y-1">
              <div className="flex items-center gap-1.5 text-[11px] font-semibold text-foreground/90">
                <CircleHelp className="h-3 w-3 text-muted" />
                Открытые вопросы
              </div>
              <ul className="space-y-1 text-[11.5px] leading-relaxed text-foreground/90">
                {summary.open_questions.map((q) => (
                  <li key={q.id} className="flex items-start gap-2">
                    <span className="mt-1.5 h-1.5 w-1.5 shrink-0 rounded-full bg-muted" />
                    <span>{q.text}</span>
                  </li>
                ))}
              </ul>
            </div>
          )}
        </div>
      )}
    </div>
  );
}
