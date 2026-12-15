import { Switch } from "../../components/ui/switch";
import { useQuery } from "@tanstack/react-query";
import { CheckCircle2, CircleDashed, RefreshCw } from "lucide-react";
import { api } from "../../lib/ipc";
import type { Settings } from "../../lib/types";

interface Props {
  settings: Settings;
  onPatch: (patch: Record<string, unknown>) => void;
}

export function AiSettings({ settings, onPatch }: Props) {
  const { data: providers = [], refetch, isFetching } = useQuery({
    queryKey: ["llm-providers"],
    queryFn: api.listLlmProviders,
    staleTime: 15_000,
  });

  return (
    <div className="space-y-6">
      {/* Обнаруженные провайдеры */}
      <section className="overflow-hidden rounded-2xl border border-border/70 bg-surface-secondary/35">
        <div className="flex items-center justify-between border-b border-separator/60 px-4 py-2.5">
          <span className="text-xs font-semibold text-foreground/90">
            Доступные нейросети на этом компьютере
          </span>
          <button
            type="button"
            onClick={() => refetch()}
            className="flex items-center gap-1 text-[11px] text-muted hover:text-foreground"
          >
            <RefreshCw className={`h-3 w-3 ${isFetching ? "animate-spin" : ""}`} />
            Проверить
          </button>
        </div>
        <div className="divide-y divide-separator/50 px-4">
          {providers.map((p) => (
            <div key={p.id} className="flex items-center justify-between gap-4 py-3">
              <div className="min-w-0">
                <div className="text-xs font-medium">{p.name}</div>
                <div className="truncate text-[11px] text-muted">
                  {p.binary_path ?? p.hint}
                </div>
              </div>
              {p.available ? (
                <span className="flex shrink-0 items-center gap-1 text-xs font-medium text-emerald-600 dark:text-emerald-400">
                  <CheckCircle2 className="h-3.5 w-3.5" />
                  Готов
                </span>
              ) : (
                <span className="flex shrink-0 items-center gap-1 text-xs text-muted">
                  <CircleDashed className="h-3.5 w-3.5" />
                  Не настроен
                </span>
              )}
            </div>
          ))}
        </div>
      </section>

      {/* Выбор провайдера и модели */}
      <section className="overflow-hidden rounded-2xl border border-border/70 bg-surface-secondary/35">
        <div className="border-b border-separator/60 px-4 py-2.5 text-xs font-semibold text-foreground/90">
          Провайдер и модель
        </div>
        <div className="divide-y divide-separator/50 px-4">
          <div className="flex items-center justify-between gap-4 py-3">
            <div>
              <div className="text-xs font-medium">Провайдер</div>
              <div className="text-[11px] text-muted">
                В режиме «Авто» выбирается первый доступный CLI или API
              </div>
            </div>
            <select
              value={settings.llm.provider}
              onChange={(e) => onPatch({ llm: { provider: e.target.value } })}
              className="rounded-xl bg-surface px-2.5 py-1.5 text-xs outline-none ring-1 ring-border/50 focus:ring-2 focus:ring-accent/50"
            >
              <option value="auto">Автоматически</option>
              <option value="agy">Antigravity CLI (agy)</option>
              <option value="claude">Claude Code</option>
              <option value="codex">OpenAI Codex</option>
              <option value="openai">OpenAI-совместимый API / Ollama</option>
            </select>
          </div>

          <div className="flex items-center justify-between gap-4 py-3">
            <div>
              <div className="text-xs font-medium">Модель (необязательно)</div>
              <div className="text-[11px] text-muted">
                Пусто — модель по умолчанию выбранного CLI
              </div>
            </div>
            <input
              defaultValue={settings.llm.model ?? ""}
              onBlur={(e) =>
                onPatch({ llm: { model: e.target.value.trim() || null } })
              }
              placeholder="По умолчанию"
              className="w-52 rounded-xl bg-surface px-2.5 py-1.5 text-xs outline-none ring-1 ring-border/50 focus:ring-2 focus:ring-accent/50"
            />
          </div>

          <div className="flex items-center justify-between gap-4 py-3">
            <div>
              <div className="text-xs font-medium">URL OpenAI-совместимого API</div>
              <div className="text-[11px] text-muted">
                Например http://127.0.0.1:11434/v1 для Ollama
              </div>
            </div>
            <input
              defaultValue={settings.llm.openai_base_url ?? ""}
              onBlur={(e) =>
                onPatch({
                  llm: { openai_base_url: e.target.value.trim() || null },
                })
              }
              placeholder="http://127.0.0.1:11434/v1"
              className="w-56 rounded-xl bg-surface px-2.5 py-1.5 font-mono text-[11px] outline-none ring-1 ring-border/50 focus:ring-2 focus:ring-accent/50"
            />
          </div>
        </div>
      </section>

      {/* Автоматические действия после встречи */}
      <section className="overflow-hidden rounded-2xl border border-border/70 bg-surface-secondary/35">
        <div className="border-b border-separator/60 px-4 py-2.5 text-xs font-semibold text-foreground/90">
          После окончания расшифровки
        </div>
        <div className="divide-y divide-separator/50 px-4">
          <div className="flex items-center justify-between gap-4 py-3">
            <div>
              <div className="text-xs font-medium">Автоматически составлять итоги</div>
              <div className="text-[11px] text-muted">Решения, задачи и открытые вопросы</div>
            </div>
            <Switch
              checked={settings.llm.auto_summary}
              onCheckedChange={(v) => onPatch({ llm: { auto_summary: v } })}
            />
          </div>
          <div className="flex items-center justify-between gap-4 py-3">
            <div>
              <div className="text-xs font-medium">Анализ глав, важности и типов фраз</div>
              <div className="text-[11px] text-muted">Заполняет полосу глав и фильтр «Только важное»</div>
            </div>
            <Switch
              checked={settings.llm.auto_analysis}
              onCheckedChange={(v) => onPatch({ llm: { auto_analysis: v } })}
            />
          </div>
          <div className="flex items-center justify-between gap-4 py-3">
            <div>
              <div className="text-xs font-medium">Придумывать название встречи</div>
              <div className="text-[11px] text-muted">Если вы не указали название вручную</div>
            </div>
            <Switch
              checked={settings.llm.auto_title}
              onCheckedChange={(v) => onPatch({ llm: { auto_title: v } })}
            />
          </div>
        </div>
      </section>

      {/* Профиль и автономия ассистента */}
      <section className="overflow-hidden rounded-2xl border border-border/70 bg-surface-secondary/35">
        <div className="border-b border-separator/60 px-4 py-2.5 text-xs font-semibold text-foreground/90">
          Ассистент и права доступа
        </div>
        <div className="divide-y divide-separator/50 px-4">
          <div className="flex items-center justify-between gap-4 py-3">
            <div>
              <div className="text-xs font-medium">Профиль встреч</div>
              <div className="text-[11px] text-muted">Влияет на стиль ответов и контекст</div>
            </div>
            <div className="inline-flex rounded-xl bg-surface p-0.5 text-xs">
              {(
                [
                  ["work", "Рабочая"],
                  ["personal", "Личная"],
                ] as const
              ).map(([id, label]) => (
                <button
                  key={id}
                  type="button"
                  onClick={() => onPatch({ assist: { profile: id } })}
                  className={`rounded-lg px-2.5 py-1 transition-colors ${
                    settings.assist.profile === id
                      ? "bg-surface-secondary font-medium text-foreground shadow-2xs"
                      : "text-muted hover:text-foreground"
                  }`}
                >
                  {label}
                </button>
              ))}
            </div>
          </div>

          <div className="flex items-center justify-between gap-4 py-3">
            <div>
              <div className="text-xs font-medium">Режим автономии</div>
              <div className="text-[11px] text-muted">
                Определяет, какие действия ассистент может выполнять без запроса
              </div>
            </div>
            <div className="inline-flex rounded-xl bg-surface p-0.5 text-xs">
              {(
                [
                  ["readonly", "Только чтение"],
                  ["confirm", "С подтверждением"],
                  ["auto", "Авто"],
                ] as const
              ).map(([id, label]) => (
                <button
                  key={id}
                  type="button"
                  onClick={() => onPatch({ assist: { autonomy: id } })}
                  className={`rounded-lg px-2.5 py-1 transition-colors ${
                    settings.assist.autonomy === id
                      ? "bg-surface-secondary font-medium text-foreground shadow-2xs"
                      : "text-muted hover:text-foreground"
                  }`}
                >
                  {label}
                </button>
              ))}
            </div>
          </div>
        </div>
      </section>
    </div>
  );
}
