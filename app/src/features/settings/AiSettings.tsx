import { useEffect, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import {
  AlertCircle,
  CheckCircle2,
  CircleDashed,
  Loader2,
  Plus,
  RefreshCw,
  X,
} from "lucide-react";
import { Button } from "../../components/ui/button";
import { InfoTip } from "../../components/ui/info-tip";
import { SelectField } from "../../components/ui/select";
import { Switch } from "../../components/ui/switch";
import { Tooltip, TooltipContent, TooltipTrigger } from "../../components/ui/tooltip";
import { api } from "../../lib/ipc";
import type { ProviderCheckResult, Settings } from "../../lib/types";

interface Props {
  settings: Settings;
  onPatch: (patch: Record<string, unknown>) => void;
}

export function AiSettings({ settings, onPatch }: Props) {
  const [newExclude, setNewExclude] = useState("");
  const [newWakeWord, setNewWakeWord] = useState("");
  const [checkResults, setCheckResults] = useState<Record<string, ProviderCheckResult>>({});
  const [checkingIds, setCheckingIds] = useState<Record<string, boolean>>({});
  const wakeWords = settings.assist.wake_words ?? [];

  const { data: providers = [], refetch, isFetching } = useQuery({
    queryKey: ["llm-providers"],
    queryFn: api.listLlmProviders,
    staleTime: 15_000,
  });

  const checkProvider = async (providerId: string) => {
    // Если пользователь только что отредактировал поле (прокси/URL/ключ) и кликнул «Тест»,
    // даём onBlur сохранить патч в бэкенд перед запуском проверки.
    if (document.activeElement instanceof HTMLInputElement) {
      document.activeElement.blur();
      await new Promise((r) => window.setTimeout(r, 120));
    }
    setCheckingIds((prev) => ({ ...prev, [providerId]: true }));
    try {
      const res = await api.testLlmProvider(providerId);
      setCheckResults((prev) => ({ ...prev, [providerId]: res }));
    } catch (err) {
      setCheckResults((prev) => ({
        ...prev,
        [providerId]: {
          provider: providerId,
          ok: false,
          elapsed_ms: 0,
          message: err instanceof Error ? err.message : String(err),
          model: null,
          proxy_used: null,
        },
      }));
    } finally {
      setCheckingIds((prev) => ({ ...prev, [providerId]: false }));
    }
  };

  const checkAllAvailable = async () => {
    if (document.activeElement instanceof HTMLInputElement) {
      document.activeElement.blur();
      await new Promise((r) => window.setTimeout(r, 120));
    }
    const { data: fresh = providers } = await refetch();
    const targets = fresh.filter((p) => p.available).map((p) => p.id);
    await Promise.all(targets.map((id) => checkProvider(id)));
  };

  useEffect(() => {
    setCheckResults({});
  }, [
    settings.llm.proxy,
    settings.llm.openai_base_url,
    settings.llm.openai_api_key,
    settings.llm.model,
  ]);

  const {
    data: models = [],
    refetch: refetchModels,
    isFetching: modelsFetching,
  } = useQuery({
    queryKey: [
      "llm-models",
      settings.llm.provider,
      settings.llm.openai_base_url,
      settings.llm.proxy,
      settings.llm.openai_api_key,
    ],
    queryFn: () => api.listLlmModels(settings.llm.provider),
    staleTime: 30_000,
  });

  const addExclude = () => {
    const clean = newExclude.trim();
    if (!clean || settings.assist.kb_exclude.includes(clean)) return;
    onPatch({
      assist: { kb_exclude: [...settings.assist.kb_exclude, clean] },
    });
    setNewExclude("");
  };

  const addWakeWord = () => {
    const clean = newWakeWord.trim();
    if (
      !clean ||
      wakeWords.some((w) => w.toLowerCase() === clean.toLowerCase())
    ) {
      return;
    }
    onPatch({
      assist: { wake_words: [...wakeWords, clean] },
    });
    setNewWakeWord("");
  };

  return (
    <div className="space-y-6">
      {/* Обнаруженные провайдеры */}
      <section className="overflow-hidden rounded-2xl border border-border/70 bg-surface-secondary/35">
        <div className="flex items-center justify-between border-b border-separator/60 px-4 py-2.5">
          <span className="flex items-center gap-1.5 text-xs font-semibold text-foreground/90">
            <span>Сервисы ИИ на этом компьютере</span>
            <InfoTip text="Meet автоматически находит уже установленные и авторизованные инструменты ИИ, чтобы не просить лишние ключи." />
          </span>
          <Tooltip>
            <TooltipTrigger asChild>
              <button
                type="button"
                disabled={isFetching || Object.values(checkingIds).some(Boolean)}
                onClick={checkAllAvailable}
                className="flex items-center gap-1 text-[11px] text-muted hover:text-foreground disabled:opacity-50"
              >
                <RefreshCw
                  className={`h-3 w-3 ${
                    isFetching || Object.values(checkingIds).some(Boolean)
                      ? "animate-spin"
                      : ""
                  }`}
                />
                Проверить подключение
              </button>
            </TooltipTrigger>
            <TooltipContent side="bottom">
              Обновить список сервисов и проверить живое подключение ко всем найденным агентам
            </TooltipContent>
          </Tooltip>
        </div>
        <div className="divide-y divide-separator/50 px-4">
          {providers.map((p) => {
            const check = checkResults[p.id];
            const busy = Boolean(checkingIds[p.id]);
            return (
              <div key={p.id} className="space-y-1.5 py-3">
                <div className="flex items-center justify-between gap-4">
                  <div className="min-w-0">
                    <div className="text-xs font-medium">{p.name}</div>
                    <div className="truncate text-[11px] text-muted">
                      {p.binary_path ?? p.hint}
                    </div>
                  </div>
                  <div className="flex shrink-0 items-center gap-2">
                    {p.available && (
                      <button
                        type="button"
                        disabled={busy}
                        onClick={() => checkProvider(p.id)}
                        className="rounded-lg border border-border/70 bg-surface px-2 py-0.5 text-[11px] text-foreground/80 transition-colors hover:bg-surface-secondary disabled:opacity-50"
                      >
                        {busy ? (
                          <span className="flex items-center gap-1">
                            <Loader2 className="h-3 w-3 animate-spin" />
                            Проверка
                          </span>
                        ) : (
                          "Тест"
                        )}
                      </button>
                    )}
                    {check ? (
                      check.ok ? (
                        <span className="flex items-center gap-1 text-xs font-medium text-emerald-600 dark:text-emerald-400">
                          <CheckCircle2 className="h-3.5 w-3.5" />
                          Работает
                        </span>
                      ) : (
                        <span className="flex items-center gap-1 text-xs font-medium text-red-600 dark:text-red-400">
                          <AlertCircle className="h-3.5 w-3.5" />
                          Ошибка
                        </span>
                      )
                    ) : p.available ? (
                      <span className="flex items-center gap-1 text-xs font-medium text-emerald-600 dark:text-emerald-400">
                        <CheckCircle2 className="h-3.5 w-3.5" />
                        Найден
                      </span>
                    ) : (
                      <span className="flex items-center gap-1 text-xs text-muted">
                        <CircleDashed className="h-3.5 w-3.5" />
                        Не настроен
                      </span>
                    )}
                  </div>
                </div>
                {check && (
                  <div
                    className={`rounded-lg px-2.5 py-1.5 text-[11px] leading-snug ${
                      check.ok
                        ? "bg-emerald-500/10 text-emerald-700 dark:text-emerald-300"
                        : "bg-red-500/10 text-red-700 dark:text-red-300"
                    }`}
                  >
                    <div>
                      {check.message}
                      {check.elapsed_ms > 0 ? ` (${(check.elapsed_ms / 1000).toFixed(1)} с)` : ""}
                    </div>
                    {(check.model || check.proxy_used) && (
                      <div className="mt-0.5 text-[10px] opacity-80">
                        {check.model ? `Модель: ${check.model}` : ""}
                        {check.model && check.proxy_used ? ", " : ""}
                        {check.proxy_used ? `прокси: ${check.proxy_used}` : ""}
                      </div>
                    )}
                  </div>
                )}
              </div>
            );
          })}
        </div>
      </section>

      {/* Выбор провайдера, динамической модели и усилия рассуждений */}
      <section className="overflow-hidden rounded-2xl border border-border/70 bg-surface-secondary/35">
        <div className="flex items-center justify-between border-b border-separator/60 px-4 py-2.5">
          <span className="text-xs font-semibold text-foreground/90">
            Провайдер и модель
          </span>
          <button
            type="button"
            onClick={() => refetchModels()}
            className="flex items-center gap-1 text-[11px] text-muted hover:text-foreground"
          >
            <RefreshCw className={`h-3 w-3 ${modelsFetching ? "animate-spin" : ""}`} />
            Обновить модели
          </button>
        </div>
        <div className="divide-y divide-separator/50 px-4">
          <div className="flex items-center justify-between gap-4 py-3">
            <div>
              <div className="text-xs font-medium">Провайдер</div>
              <div className="text-[11px] text-muted">
                В режиме «Автоматически» выбирается первый готовый сервис
              </div>
            </div>
            <SelectField
              aria-label="Провайдер ИИ"
              value={settings.llm.provider}
              onValueChange={(v) =>
                onPatch({
                  llm: {
                    provider: v,
                    // Сбрасываем выбранную модель при смене провайдера, чтобы модель от одного
                    // агента (например gemini-4-neon) не уходила в другой (claude или codex).
                    ...(v !== settings.llm.provider ? { model: null } : {}),
                  },
                })
              }
              options={[
                { value: "auto", label: "Автоматически" },
                { value: "agy", label: "Antigravity" },
                { value: "claude", label: "Claude Code" },
                { value: "codex", label: "OpenAI Codex" },
                { value: "openai", label: "Свой сервер (OpenAI / Ollama)" },
              ]}
              className="w-60"
            />
          </div>

          <div className="flex items-center justify-between gap-4 py-3">
            <div>
              <div className="text-xs font-medium">Модель</div>
              <div className="text-[11px] text-muted">
                {models.length > 0
                  ? `Доступно моделей: ${models.length}`
                  : "Если оставить пустым — используется модель по умолчанию"}
              </div>
            </div>
            {models.length > 0 ? (
              <SelectField
                aria-label="Модель ИИ"
                value={settings.llm.model ?? ""}
                onValueChange={(v) =>
                  onPatch({ llm: { model: v || null } })
                }
                options={[
                  { value: "", label: "По умолчанию" },
                  ...models.map((m) => ({ value: m.id, label: m.label })),
                ]}
                className="w-60"
              />
            ) : (
              <input
                key={`${settings.llm.provider}:${settings.llm.model ?? ""}`}
                defaultValue={settings.llm.model ?? ""}
                onBlur={(e) =>
                  onPatch({ llm: { model: e.target.value.trim() || null } })
                }
                placeholder="По умолчанию"
                className="w-52 rounded-xl bg-surface px-2.5 py-1.5 text-xs outline-none ring-1 ring-border/50 focus:ring-2 focus:ring-accent/50"
              />
            )}
          </div>

          <div className="flex items-center justify-between gap-4 py-3">
            <div>
              <div className="flex items-center gap-1.5 text-xs font-medium">
                <span>Глубина анализа</span>
                <InfoTip text="Управляет уровнем рассуждений у агентов и моделей с поддержкой effort (Antigravity, Claude Code, Codex). Чем выше уровень, тем подробнее разбор, но ответ занимает больше времени." />
              </div>
              <div className="text-[11px] text-muted">
                Баланс между скоростью и подробностью
              </div>
            </div>
            <div className="inline-flex rounded-xl bg-surface p-0.5 text-xs">
              {(
                [
                  ["", "Авто"],
                  ["low", "Быстро"],
                  ["medium", "Средне"],
                  ["high", "Глубоко"],
                ] as const
              ).map(([id, label]) => (
                <button
                  key={id}
                  type="button"
                  onClick={() => onPatch({ llm: { effort: id || null } })}
                  className={`rounded-lg px-2 py-1 transition-colors ${
                    (settings.llm.effort ?? "") === id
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
              <div className="flex items-center gap-1.5 text-xs font-medium">
                <span>Адрес своего сервера</span>
                <InfoTip text="Нужно только если вы выбрали «Свой сервер (OpenAI / Ollama)» — например, локальная Ollama или корпоративный шлюз." />
              </div>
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

          {(settings.llm.provider === "openai" || Boolean(settings.llm.openai_base_url)) && (
            <div className="flex items-center justify-between gap-4 py-3">
              <div>
                <div className="flex items-center gap-1.5 text-xs font-medium">
                  <span>API-ключ сервера</span>
                  <InfoTip text="Не обязателен для локальной Ollama. Можно также передать через переменную среды OPENAI_API_KEY или MEET_OPENAI_API_KEY." />
                </div>
                <div className="text-[11px] text-muted">
                  Не попадает в резервные копии config.json
                </div>
              </div>
              <input
                type="password"
                defaultValue={settings.llm.openai_api_key ?? ""}
                onBlur={(e) =>
                  onPatch({
                    llm: { openai_api_key: e.target.value.trim() || null },
                  })
                }
                placeholder="sk-… (опционально)"
                className="w-56 rounded-xl bg-surface px-2.5 py-1.5 font-mono text-[11px] outline-none ring-1 ring-border/50 focus:ring-2 focus:ring-accent/50"
              />
            </div>
          )}

          <div className="flex items-center justify-between gap-4 py-3">
            <div>
              <div className="flex items-center gap-1.5 text-xs font-medium">
                <span>Прокси для ИИ</span>
                <InfoTip text="Если оставить пустым, Meet сам подхватит системный прокси или переменные HTTPS_PROXY. Чтобы отключить прокси полностью, введите none." />
              </div>
              <div className="text-[11px] text-muted">
                Например http://127.0.0.1:7890, socks5://127.0.0.1:1080 или none
              </div>
            </div>
            <input
              key={settings.llm.proxy ?? "__empty__"}
              defaultValue={settings.llm.proxy ?? ""}
              onBlur={(e) => {
                const raw = e.target.value.trim();
                const norm =
                  !raw ||
                  raw.toLowerCase() === "system" ||
                  raw.toLowerCase() === "auto"
                    ? null
                    : raw.toLowerCase() === "off" || raw.toLowerCase() === "direct"
                      ? "none"
                      : raw;
                e.currentTarget.value = norm ?? "";
                onPatch({
                  llm: { proxy: norm },
                });
              }}
              placeholder="Авто (системный)"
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
          <div className="flex items-center justify-between gap-4 py-3">
            <div>
              <div className="text-xs font-medium">Автоматически улучшать термины</div>
              <div className="text-[11px] text-muted">
                Исправляет искажённые технические термины и аббревиатуры
              </div>
            </div>
            <Switch
              checked={settings.llm.auto_improve}
              onCheckedChange={(v) => onPatch({ llm: { auto_improve: v } })}
            />
          </div>
        </div>
      </section>

      {/* Живой ассистент и права доступа */}
      <section className="overflow-hidden rounded-2xl border border-border/70 bg-surface-secondary/35">
        <div className="border-b border-separator/60 px-4 py-2.5 text-xs font-semibold text-foreground/90">
          Живой ассистент и права доступа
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
              <div className="flex items-center gap-1.5 text-xs font-medium">
                <span>Самостоятельность ассистента</span>
                <InfoTip text="«Только чтение» — только ответы и поиск; «С подтверждением» — чтение, скиллы и MCP на чтение свободны, а запись файлов и запуск команд запрашивают подтверждение карточкой в чате (Antigravity, Claude Code, Codex); «Авто» — чтение, запись и команды без запроса, удаление спрашивает карточкой." />
              </div>
              <div className="text-[11px] text-muted">
                Какие действия ассистент может делать без запроса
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

          <div className="flex items-center justify-between gap-4 py-3">
            <div>
              <div className="flex items-center gap-1.5 text-xs font-medium">
                <span>Режим живого ассистента</span>
                <InfoTip text="«Быстрый» запускает проактивные подсказки без загрузки MCP и плагинов (минимальная задержка и расход токенов), а MCP включаются при прямом вопросе. «Агент (MCP)» даёт доступ к вашим MCP и базе знаний на чтение на каждом ходе, включая проактивные подсказки — умнее, но медленнее и тратит больше токенов." />
              </div>
              <div className="text-[11px] text-muted">
                Быстрый экономит задержку и токены, Агент подключает ваши MCP на чтение к подсказкам
              </div>
            </div>
            <div className="inline-flex rounded-xl bg-surface p-0.5 text-xs">
              {(
                [
                  ["fast", "Быстрый"],
                  ["agent", "Агент (MCP)"],
                ] as const
              ).map(([id, label]) => (
                <button
                  key={id}
                  type="button"
                  onClick={() => onPatch({ assist: { live_mode: id } })}
                  className={`rounded-lg px-2.5 py-1 transition-colors ${
                    (settings.assist.live_mode ?? "fast") === id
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
              <div className="text-xs font-medium">Частота подсказок на звонке</div>
              <div className="text-[11px] text-muted">
                Насколько активно ассистент участвует в разговоре
              </div>
            </div>
            <div className="inline-flex rounded-xl bg-surface p-0.5 text-xs">
              {(
                [
                  ["less", "Реже"],
                  ["normal", "Обычно"],
                  ["more", "Чаще"],
                ] as const
              ).map(([id, label]) => (
                <button
                  key={id}
                  type="button"
                  onClick={() => onPatch({ assist: { frequency: id } })}
                  className={`rounded-lg px-2.5 py-1 transition-colors ${
                    settings.assist.frequency === id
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
              <div className="flex items-center gap-1.5 text-xs font-medium">
                <span>Голосовые ответы и кнопки на звонке</span>
                <InfoTip text="Во время встречи можно обратиться к ассистенту вслух («Ассистент, …», «Мит, …») или подтвердить предложенную им кнопку голосом («Да, проверь», «Глянь», «Не надо»)." />
              </div>
              <div className="text-[11px] text-muted">
                Позволяет подтверждать кнопки ассистента вслух без переключения окна
              </div>
            </div>
            <Switch
              checked={settings.assist.voice_buttons ?? true}
              onCheckedChange={(v) => onPatch({ assist: { voice_buttons: v } })}
            />
          </div>

          <div className="space-y-2 py-3">
            <div>
              <div className="flex items-center gap-1.5 text-xs font-medium">
                <span>Слова-обращения к ассистенту</span>
                <InfoTip text="Добавьте своё имя или фразу, по которой ассистент будет откликаться на ваш голос во время встречи (например, «Джарвис» или «Окей Боб»). Встроенные обращения «Ассистент», «Мит», «Агент» и «Помощник» работают всегда." />
              </div>
              <div className="text-[11px] text-muted">
                Реагирует только на ваш микрофон в начале фразы, чужие реплики игнорируются
              </div>
            </div>
            <div className="flex flex-wrap items-center gap-1.5">
              {["Ассистент", "Мит", "Агент", "Помощник"].map((builtin) => (
                <span
                  key={builtin}
                  className="inline-flex items-center rounded-lg bg-surface-secondary/75 px-2 py-1 text-[11px] text-muted"
                >
                  {builtin}
                </span>
              ))}
              {wakeWords.map((w) => (
                <span
                  key={w}
                  className="inline-flex items-center gap-1 rounded-lg bg-accent/12 px-2 py-1 text-[11px] font-medium text-accent ring-1 ring-accent/25"
                >
                  {w}
                  <button
                    type="button"
                    aria-label={`Удалить обращение ${w}`}
                    onClick={() =>
                      onPatch({
                        assist: {
                          wake_words: wakeWords.filter((x) => x !== w),
                        },
                      })
                    }
                    className="text-accent/70 hover:text-danger"
                  >
                    <X className="h-3 w-3" />
                  </button>
                </span>
              ))}
            </div>
            <div className="flex gap-1.5">
              <input
                value={newWakeWord}
                onChange={(e) => setNewWakeWord(e.target.value)}
                onKeyDown={(e) => e.key === "Enter" && addWakeWord()}
                placeholder="Например Джарвис, Пятница или Окей Боб"
                className="flex-1 rounded-lg bg-surface px-2.5 py-1 text-xs outline-none ring-1 ring-border/50"
              />
              <Button size="sm" variant="secondary" onClick={addWakeWord}>
                <Plus className="h-3.5 w-3.5" />
                Добавить
              </Button>
            </div>
          </div>

          <div className="flex items-center justify-between gap-4 py-3">
            <div>
              <div className="text-xs font-medium">Карта базы знаний</div>
              <div className="text-[11px] text-muted">
                Помогает ассистенту ориентироваться в структуре вашей базы Obsidian
              </div>
            </div>
            <Switch
              checked={settings.assist.kb_map}
              onCheckedChange={(v) => onPatch({ assist: { kb_map: v } })}
            />
          </div>

          <div className="space-y-2 py-3">
            <div>
              <div className="text-xs font-medium">Исключения базы знаний (запрет чтения)</div>
              <div className="text-[11px] text-muted">
                Папки или файлы, куда ассистенту запрещён доступ в любом режиме
              </div>
            </div>
            {settings.assist.kb_exclude.length > 0 && (
              <div className="flex flex-wrap gap-1.5">
                {settings.assist.kb_exclude.map((ex) => (
                  <span
                    key={ex}
                    className="inline-flex items-center gap-1 rounded-lg bg-surface px-2 py-1 font-mono text-[11px] ring-1 ring-border/50"
                  >
                    {ex}
                    <button
                      type="button"
                      onClick={() =>
                        onPatch({
                          assist: {
                            kb_exclude: settings.assist.kb_exclude.filter((x) => x !== ex),
                          },
                        })
                      }
                      className="text-muted hover:text-danger"
                    >
                      <X className="h-3 w-3" />
                    </button>
                  </span>
                ))}
              </div>
            )}
            <div className="flex gap-1.5">
              <input
                value={newExclude}
                onChange={(e) => setNewExclude(e.target.value)}
                onKeyDown={(e) => e.key === "Enter" && addExclude()}
                placeholder="Например Personal/Passwords или Работа.kdbx"
                className="flex-1 rounded-lg bg-surface px-2.5 py-1 text-xs outline-none ring-1 ring-border/50"
              />
              <Button size="sm" variant="secondary" onClick={addExclude}>
                <Plus className="h-3.5 w-3.5" />
                Добавить
              </Button>
            </div>
          </div>
        </div>
      </section>
    </div>
  );
}
