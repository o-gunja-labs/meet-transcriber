import { useState } from "react";
import { Check, Circle, ListTodo, Plus, Trash2 } from "lucide-react";
import { Button } from "../../components/ui/button";
import { formatDuration } from "../../lib/format";
import type { AgendaItem } from "../../lib/types";

interface Props {
  items: AgendaItem[];
  onSaveItems: (items: AgendaItem[]) => void;
  onToggleItem: (id: string, done: boolean) => void;
  compact?: boolean;
}

const AGENDA_PRESETS: { label: string; lines: string[] }[] = [
  {
    label: "1-on-1",
    lines: [
      "Как прошла неделя и главные результаты",
      "Что мешает или блокирует работу",
      "Приоритеты и ожидания на следующую неделю",
      "Обратная связь и вопросы",
    ],
  },
  {
    label: "Стендап",
    lines: [
      "Что сделано со вчерашнего дня",
      "План задач на сегодня",
      "Блокеры и риски",
    ],
  },
  {
    label: "Демо",
    lines: [
      "Цель и контекст релиза",
      "Демонстрация новой функциональности",
      "Вопросы и замечания команды",
      "Следующие шаги и сроки",
    ],
  },
  {
    label: "Ретро",
    lines: [
      "Что получилось хорошо",
      "Что пошло не так и почему",
      "Конкретные улучшения на следующий спринт",
    ],
  },
  {
    label: "Пресейл",
    lines: [
      "Текущая инфраструктура и задачи заказчика",
      "Ключевые требования и ограничения",
      "Формат пилота и критерии успеха",
      "Ответственные и дата следующего контакта",
    ],
  },
];

function makeId() {
  return `ag_${Date.now().toString(36)}_${Math.random().toString(36).slice(2, 6)}`;
}

/**
 * Панель «Живая повестка»: пресеты, быстрое добавление пунктами (по одному на строку),
 * ручные чекбоксы и автоматическое вычёркивание по ходу разговора с таймкодом и итогом.
 */
export function LiveAgendaPanel({
  items,
  onSaveItems,
  onToggleItem,
  compact = false,
}: Props) {
  const [draft, setDraft] = useState("");

  const doneCount = items.filter((i) => i.done).length;
  const pct = items.length > 0 ? Math.round((doneCount / items.length) * 100) : 0;

  const addDraftLines = () => {
    const lines = draft
      .split(/\r?\n/)
      .map((l) => l.replace(/^[-*•\d.)\s]+/, "").trim())
      .filter(Boolean);
    if (lines.length === 0) return;
    const added: AgendaItem[] = lines.map((text) => ({
      id: makeId(),
      text,
      done: false,
      at_s: null,
      note: null,
    }));
    onSaveItems([...items, ...added]);
    setDraft("");
  };

  const applyPreset = (lines: string[]) => {
    const presetItems: AgendaItem[] = lines.map((text) => ({
      id: makeId(),
      text,
      done: false,
      at_s: null,
      note: null,
    }));
    onSaveItems([...items, ...presetItems]);
  };

  const removeItem = (id: string) => {
    onSaveItems(items.filter((i) => i.id !== id));
  };

  return (
    <div className="flex h-full flex-col gap-3 overflow-y-auto px-3 py-3">
      {/* Прогресс повестки */}
      {items.length > 0 && (
        <div className="space-y-1.5 rounded-xl border border-border/70 bg-surface-secondary/35 px-3 py-2">
          <div className="flex items-center justify-between text-xs">
            <span className="font-medium text-foreground">
              Пройдено {doneCount} из {items.length}
            </span>
            <div className="flex items-center gap-2">
              <span className="font-mono text-[11px] tabular-nums text-muted">{pct}%</span>
              <button
                type="button"
                onClick={() => onSaveItems([])}
                className="text-[11px] text-muted transition-colors hover:text-rose-500"
              >
                Очистить
              </button>
            </div>
          </div>
          <div className="h-1.5 w-full overflow-hidden rounded-full bg-surface-secondary">
            <div
              className="h-full rounded-full bg-emerald-500 transition-all duration-300"
              style={{ width: `${pct}%` }}
            />
          </div>
        </div>
      )}

      {/* Список пунктов */}
      {items.length > 0 ? (
        <div className="space-y-1.5">
          {items.map((item) => (
            <div
              key={item.id}
              className={`group flex items-start gap-2.5 rounded-xl border px-3 py-2 transition-all ${
                item.done
                  ? "border-emerald-500/25 bg-emerald-500/[0.06]"
                  : "border-border/70 bg-surface hover:border-accent/35"
              }`}
            >
              <button
                type="button"
                aria-label={item.done ? "Вернуть пункт в открытые" : "Отметить пункт пройденным"}
                onClick={() => onToggleItem(item.id, !item.done)}
                className={`mt-0.5 flex h-4 w-4 shrink-0 items-center justify-center rounded-full border transition-colors ${
                  item.done
                    ? "border-emerald-500 bg-emerald-500 text-white"
                    : "border-border text-transparent hover:border-accent"
                }`}
              >
                {item.done ? (
                  <Check className="h-2.5 w-2.5 stroke-[3]" />
                ) : (
                  <Circle className="h-2.5 w-2.5 opacity-0" />
                )}
              </button>

              <div className="min-w-0 flex-1">
                <div
                  className={`text-xs leading-snug ${
                    item.done ? "text-muted line-through" : "font-medium text-foreground"
                  }`}
                >
                  {item.text}
                </div>
                {(item.note || typeof item.at_s === "number") && (
                  <div className="mt-1 flex flex-wrap items-center gap-1.5 text-[11px] text-muted">
                    {typeof item.at_s === "number" && (
                      <span className="rounded bg-emerald-500/12 px-1.5 py-0.5 font-mono text-[10px] text-emerald-600 dark:text-emerald-400">
                        {formatDuration(item.at_s)}
                      </span>
                    )}
                    {item.note && <span className="text-foreground/75">{item.note}</span>}
                  </div>
                )}
              </div>

              <button
                type="button"
                aria-label="Удалить пункт"
                onClick={() => removeItem(item.id)}
                className="shrink-0 rounded p-0.5 text-muted opacity-0 transition-opacity hover:text-rose-500 group-hover:opacity-100"
              >
                <Trash2 className="h-3.5 w-3.5" />
              </button>
            </div>
          ))}
        </div>
      ) : (
        <div className="rounded-xl border border-dashed border-border/70 bg-surface-secondary/20 px-3 py-4 text-center">
          <ListTodo className="mx-auto mb-1.5 h-6 w-6 text-muted/60" />
          <div className="text-xs font-medium text-foreground">Повестка встречи пока пуста</div>
          <p className="mt-1 text-[11px] text-muted">
            Накидайте пункты ниже или выберите шаблон — Meet сам будет вычёркивать обсуждённые темы
            по ходу звонка и фиксировать таймкод.
          </p>
          <div className="mt-3 flex flex-wrap justify-center gap-1.5">
            {AGENDA_PRESETS.map((p) => (
              <button
                key={p.label}
                type="button"
                onClick={() => applyPreset(p.lines)}
                className="rounded-lg border border-border/70 bg-surface px-2.5 py-1 text-[11px] font-medium text-foreground/85 transition-colors hover:border-accent/50 hover:text-accent"
              >
                {p.label}
              </button>
            ))}
          </div>
        </div>
      )}

      {/* Поле добавления пунктов */}
      <div className="mt-auto space-y-1.5 border-t border-separator/50 pt-2.5">
        <textarea
          rows={compact ? 2 : 3}
          value={draft}
          onChange={(e) => setDraft(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter" && (e.metaKey || e.ctrlKey)) {
              e.preventDefault();
              addDraftLines();
            }
          }}
          placeholder="Добавьте пункты повестки (каждый с новой строки)..."
          className="w-full resize-none rounded-xl border border-border/80 bg-surface px-3 py-2 text-xs outline-none focus:border-accent"
        />
        <div className="flex items-center justify-between gap-2">
          <span className="text-[10px] text-muted">
            Автоотметка проверяет новые реплики каждые ~35 с
          </span>
          <Button
            size="sm"
            variant="secondary"
            disabled={!draft.trim()}
            onClick={addDraftLines}
            className="h-7 gap-1 rounded-lg px-2.5 text-xs"
          >
            <Plus className="h-3.5 w-3.5" />
            Добавить
          </Button>
        </div>
      </div>
    </div>
  );
}
