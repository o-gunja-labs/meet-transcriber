import { useState } from "react";
import {
  ChevronDown,
  ChevronRight,
  Clock,
  History,
  ListChecks,
  Sparkles,
  UserCheck,
} from "lucide-react";
import { formatDateTime, formatDuration } from "../../lib/format";
import type { SpeakerBriefing } from "../../lib/types";

interface Props {
  briefings: SpeakerBriefing[];
  compact?: boolean;
  onAskAboutSpeaker?: (prompt: string) => void;
}

/**
 * Компактная стеклянная плашка «Брифинг по голосу»: появляется автоматически,
 * когда Meet узнаёт знакомого собеседника в первые секунды звонка.
 */
export function LiveBriefingStrip({
  briefings,
  compact = false,
  onAskAboutSpeaker,
}: Props) {
  const [collapsed, setCollapsed] = useState(false);
  const [activeIdx, setActiveIdx] = useState(0);

  if (briefings.length === 0) return null;

  const safeIdx = Math.min(activeIdx, briefings.length - 1);
  const current = briefings[safeIdx];

  return (
    <div className="meet-glass-pill shrink-0 rounded-2xl border border-accent/25 bg-accent/[0.06] px-3 py-2 text-xs">
      <div className="flex items-center justify-between gap-2">
        <button
          type="button"
          onClick={() => setCollapsed((v) => !v)}
          className="flex min-w-0 items-center gap-1.5 text-left font-medium text-foreground"
        >
          {collapsed ? (
            <ChevronRight className="h-3.5 w-3.5 shrink-0 text-accent" />
          ) : (
            <ChevronDown className="h-3.5 w-3.5 shrink-0 text-accent" />
          )}
          <UserCheck className="h-3.5 w-3.5 shrink-0 text-accent" />
          <span className="truncate">С прошлого раза</span>
          <span className="rounded-full bg-accent/15 px-1.5 py-0.5 text-[10px] font-semibold text-accent">
            {current.speaker}
          </span>
          {current.role && !compact && (
            <span className="truncate text-[11px] font-normal text-muted">
              ({current.role})
            </span>
          )}
        </button>

        <div className="flex shrink-0 items-center gap-1">
          {briefings.length > 1 && (
            <div className="flex items-center gap-1">
              {briefings.map((b, i) => (
                <button
                  key={b.speaker}
                  type="button"
                  onClick={() => {
                    setActiveIdx(i);
                    setCollapsed(false);
                  }}
                  className={`rounded-md px-1.5 py-0.5 text-[10px] transition-colors ${
                    i === safeIdx
                      ? "bg-accent text-white"
                      : "bg-surface/70 text-muted hover:text-foreground"
                  }`}
                >
                  {b.speaker.split(" ")[0]}
                </button>
              ))}
            </div>
          )}
          {onAskAboutSpeaker && (
            <button
              type="button"
              onClick={() =>
                onAskAboutSpeaker(
                  `Напомни кратко контекст прошлых встреч и открытых договорённостей с ${current.speaker}.`,
                )
              }
              title="Развернуть контекст через ассистента"
              className="inline-flex items-center gap-1 rounded-lg border border-accent/25 bg-surface/70 px-2 py-0.5 text-[10px] font-medium text-accent transition-colors hover:bg-accent/15"
            >
              <Sparkles className="h-2.5 w-2.5" />
              {!compact && <span>Подробнее</span>}
            </button>
          )}
        </div>
      </div>

      {!collapsed && (
        <div className="mt-2 space-y-2 border-t border-separator/50 pt-2">
          {current.recent_meetings.length > 0 && (
            <div className="space-y-1">
              <div className="flex items-center gap-1 text-[10px] font-semibold uppercase tracking-wide text-muted">
                <History className="h-3 w-3" />
                Прошлые встречи
              </div>
              {current.recent_meetings.slice(0, compact ? 1 : 2).map((m) => (
                <div
                  key={m.id}
                  className="rounded-xl border border-border/50 bg-surface/70 px-2.5 py-1.5"
                >
                  <div className="flex items-center justify-between gap-2">
                    <span className="truncate font-medium text-foreground">{m.title}</span>
                    <span className="shrink-0 text-[10px] text-muted">
                      {formatDateTime(m.started_at)}
                    </span>
                  </div>
                  {m.snippet && (
                    <p className="mt-0.5 line-clamp-2 text-[11px] leading-snug text-muted">
                      {m.snippet}
                    </p>
                  )}
                </div>
              ))}
            </div>
          )}

          {current.open_tasks.length > 0 && (
            <div className="space-y-1">
              <div className="flex items-center gap-1 text-[10px] font-semibold uppercase tracking-wide text-muted">
                <ListChecks className="h-3 w-3" />
                Открытые задачи ({current.open_tasks.length})
              </div>
              <ul className="space-y-1">
                {current.open_tasks.slice(0, compact ? 2 : 3).map((t) => (
                  <li
                    key={t.id}
                    className="flex items-start justify-between gap-2 rounded-lg bg-surface/65 px-2 py-1 text-[11px]"
                  >
                    <span className="min-w-0 flex-1 text-foreground/90">{t.what}</span>
                    {t.due && (
                      <span className="shrink-0 rounded bg-amber-500/12 px-1.5 py-0.5 text-[10px] text-amber-600 dark:text-amber-400">
                        {t.due}
                      </span>
                    )}
                  </li>
                ))}
              </ul>
            </div>
          )}

          {current.detected_at_s > 0 && (
            <div className="flex items-center gap-1 text-[10px] text-muted/80">
              <Clock className="h-2.5 w-2.5" />
              Узнан по голосу на {formatDuration(current.detected_at_s)}
            </div>
          )}
        </div>
      )}
    </div>
  );
}
