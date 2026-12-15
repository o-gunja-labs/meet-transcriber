import { useMemo, useState } from "react";
import { Button, Switch } from "@heroui/react";
import {
  AudioLines,
  Bot,
  Check,
  Cpu,
  FolderOutput,
  Palette,
  Search,
  Wrench,
} from "lucide-react";
import { api } from "../../lib/ipc";
import { useUiStore, type SettingsSection } from "../../lib/store";
import type { BootstrapPayload, Settings } from "../../lib/types";
import { ModelsCatalog } from "./ModelsCatalog";

interface Props {
  bootstrap: BootstrapPayload;
  settings: Settings;
  onPatch: (patch: Record<string, unknown>) => void;
  saving: boolean;
  isMac: boolean;
}

const SECTIONS: {
  id: SettingsSection;
  title: string;
  icon: typeof Palette;
  keywords: string[];
}[] = [
  {
    id: "general",
    title: "Общее",
    icon: Palette,
    keywords: ["тема", "акцент", "палитра", "автозапуск", "папка", "записи", "модели"],
  },
  {
    id: "audio",
    title: "Запись и звук",
    icon: AudioLines,
    keywords: ["микрофон", "системный", "автозапись", "bluetooth", "zoom", "teams", "dion", "process tap"],
  },
  {
    id: "recognition",
    title: "Распознавание и голоса",
    icon: Cpu,
    keywords: ["gigaam", "whisper", "onnx", "язык", "спикеры", "эхо", "голос"],
  },
  {
    id: "ai",
    title: "ИИ и ассистент",
    icon: Bot,
    keywords: ["claude", "codex", "antigravity", "agy", "итоги", "анализ", "ассистент", "автономия"],
  },
  {
    id: "export",
    title: "Экспорт и интеграции",
    icon: FolderOutput,
    keywords: ["obsidian", "база знаний", "шаблон", "jira", "субтитры"],
  },
  {
    id: "system",
    title: "Система",
    icon: Wrench,
    keywords: ["диагностика", "config.json", "api", "разработчик", "версия", "воркер"],
  },
];

const PALETTES: { id: Settings["ui"]["aurora"]; label: string; dot: string }[] = [
  { id: "blue", label: "Синий", dot: "bg-blue-500" },
  { id: "violet", label: "Фиолетовый", dot: "bg-violet-500" },
  { id: "green", label: "Зелёный", dot: "bg-emerald-500" },
  { id: "red", label: "Красный", dot: "bg-rose-500" },
  { id: "amber", label: "Янтарный", dot: "bg-amber-500" },
];

export function SettingsView({
  bootstrap,
  settings,
  onPatch,
  saving,
  isMac,
}: Props) {
  const active = useUiStore((s) => s.settingsSection);
  const setActive = useUiStore((s) => s.setSettingsSection);
  const [search, setSearch] = useState("");

  const filteredSections = useMemo(() => {
    const q = search.trim().toLowerCase();
    if (!q) return SECTIONS;
    return SECTIONS.filter(
      (s) =>
        s.title.toLowerCase().includes(q) ||
        s.keywords.some((k) => k.includes(q)),
    );
  }, [search]);

  return (
    <div className="flex h-full flex-1 overflow-hidden bg-background">
      {/* Левое меню из 6 разделов (вместо 14) */}
      <aside className="flex h-full w-64 shrink-0 flex-col border-r border-separator/70 bg-surface-secondary/35 px-3 pb-4">
        <div
          data-tauri-drag-region
          className={`mb-3 space-y-2.5 ${isMac ? "pt-9" : "pt-4"}`}
        >
          <div className="flex items-center justify-between px-1">
            <h1 className="text-sm font-semibold tracking-tight">Настройки</h1>
            <span className="flex items-center gap-1 text-[11px] text-muted">
              <Check className={`h-3 w-3 ${saving ? "text-accent" : "text-emerald-500"}`} />
              {saving ? "Сохраняю…" : "Автосохранение"}
            </span>
          </div>

          <div className="flex items-center gap-2 rounded-xl bg-surface px-2.5 py-1.5 ring-1 ring-border/50 focus-within:ring-2 focus-within:ring-accent/60">
            <Search className="h-3.5 w-3.5 text-muted" />
            <input
              value={search}
              onChange={(e) => setSearch(e.target.value)}
              placeholder="Найти настройку…"
              className="w-full bg-transparent text-xs outline-none placeholder:text-muted"
            />
          </div>
        </div>

        <nav className="flex flex-col gap-1" aria-label="Разделы настроек">
          {filteredSections.map((sec) => {
            const Icon = sec.icon;
            const isCurrent = active === sec.id;
            return (
              <button
                key={sec.id}
                type="button"
                onClick={() => setActive(sec.id)}
                className={`flex items-center gap-2.5 rounded-xl px-3 py-2 text-left text-xs font-medium transition-colors ${
                  isCurrent
                    ? "bg-surface text-foreground shadow-xs"
                    : "text-muted hover:bg-surface/60 hover:text-foreground"
                }`}
              >
                <Icon className="h-4 w-4 shrink-0" />
                {sec.title}
              </button>
            );
          })}
        </nav>
      </aside>

      {/* Контент выбранного раздела */}
      <main className="flex-1 overflow-y-auto px-8 pb-12 pt-10">
        <div className="mx-auto max-w-2xl space-y-6">
          {active === "general" && (
            <>
              <SectionHeader
                title="Общее"
                subtitle="Внешний вид, автозапуск и расположение данных. Изменения применяются сразу."
              />

              <SettingCard title="Оформление">
                <SettingRow
                  label="Тема"
                  hint="Светлая, тёмная или как в системе"
                >
                  <div className="inline-flex rounded-xl bg-surface p-0.5 text-xs">
                    {(
                      [
                        ["system", "Системная"],
                        ["light", "Светлая"],
                        ["dark", "Тёмная"],
                      ] as const
                    ).map(([id, label]) => (
                      <button
                        key={id}
                        type="button"
                        onClick={() => onPatch({ ui: { theme: id } })}
                        className={`rounded-lg px-2.5 py-1 transition-colors ${
                          settings.ui.theme === id
                            ? "bg-surface-secondary font-medium text-foreground shadow-2xs"
                            : "text-muted hover:text-foreground"
                        }`}
                      >
                        {label}
                      </button>
                    ))}
                  </div>
                </SettingRow>

                <SettingRow label="Цвет акцента">
                  <div className="flex items-center gap-2">
                    {PALETTES.map((p) => (
                      <button
                        key={p.id}
                        type="button"
                        title={p.label}
                        onClick={() => onPatch({ ui: { aurora: p.id } })}
                        className={`flex h-6 w-6 items-center justify-center rounded-full transition-transform ${
                          settings.ui.aurora === p.id
                            ? "scale-110 ring-2 ring-foreground ring-offset-2 ring-offset-surface-secondary"
                            : "opacity-75 hover:opacity-100"
                        }`}
                      >
                        <span className={`h-4 w-4 rounded-full ${p.dot}`} />
                      </button>
                    ))}
                  </div>
                </SettingRow>

                <SettingRow
                  label="Плавные анимации"
                  hint="Отключите для мгновенного отклика без переходов"
                >
                  <Switch
                    isSelected={settings.ui.motion}
                    onChange={(v) => onPatch({ ui: { motion: v } })}
                  />
                </SettingRow>
              </SettingCard>

              <SettingCard title="Хранилище">
                <SettingRow
                  label="Папка записей"
                  hint="Архив встреч в формате папок (совместим с 0.6.x и Syncthing)"
                >
                  <span className="max-w-[260px] truncate rounded-lg bg-surface px-2.5 py-1 font-mono text-[11px] text-muted">
                    {bootstrap.recordings_dir}
                  </span>
                </SettingRow>
                <SettingRow
                  label="Папка базы голосов"
                  hint="Векторы WeSpeaker 256-dim"
                >
                  <span className="max-w-[260px] truncate rounded-lg bg-surface px-2.5 py-1 font-mono text-[11px] text-muted">
                    {bootstrap.voices_dir}
                  </span>
                </SettingRow>
                <SettingRow
                  label="Папка моделей ONNX"
                  hint="Локальные веса GigaAM, Whisper и диаризации"
                >
                  <span className="max-w-[260px] truncate rounded-lg bg-surface px-2.5 py-1 font-mono text-[11px] text-muted">
                    {bootstrap.models_dir}
                  </span>
                </SettingRow>
              </SettingCard>
            </>
          )}

          {active === "audio" && (
            <>
              <SectionHeader
                title="Запись и звук"
                subtitle="Нативный аудиоконтур без виртуальных кабелей (подключается на Этапе 3)."
              />
              <SettingCard title="Автозапись звонков">
                <SettingRow
                  label="Автоматически записывать звонки"
                  hint="Запускать запись при старте созвона в Zoom, Teams, Dion, Телемосте и браузере"
                >
                  <Switch
                    isSelected={settings.auto_record.enabled}
                    onChange={(v) => onPatch({ auto_record: { enabled: v } })}
                  />
                </SettingRow>
                <SettingRow
                  label="Ждать возвращения после обрыва, мин"
                  hint="Обрыв связи не разделит встречу на две"
                >
                  <input
                    type="number"
                    min={1}
                    max={60}
                    defaultValue={settings.auto_record.grace_minutes}
                    onBlur={(e) =>
                      onPatch({
                        auto_record: {
                          grace_minutes: Math.max(1, Number(e.target.value) || 10),
                        },
                      })
                    }
                    className="w-20 rounded-xl bg-surface px-2.5 py-1 text-right text-xs outline-none focus:ring-2 focus:ring-accent/50"
                  />
                </SettingRow>
                {isMac && (
                  <SettingRow
                    label="Не брать Bluetooth-микрофон без звонка"
                    hint="Предотвращает переход наушников в режим HFP при обычном прослушивании"
                  >
                    <Switch
                      isSelected={settings.recording.skip_bluetooth_mic}
                      onChange={(v) =>
                        onPatch({ recording: { skip_bluetooth_mic: v } })
                      }
                    />
                  </SettingRow>
                )}
              </SettingCard>
            </>
          )}

          {active === "recognition" && (
            <>
              <SectionHeader
                title="Распознавание и голоса"
                subtitle="Нативный ONNX-движок без PyTorch и без токена Hugging Face."
              />
              <SettingCard title="Модель речи">
                <SettingRow
                  label="Расшифровывать сразу после записи"
                  hint="Запускать локальный ONNX-воркер автоматически"
                >
                  <Switch
                    isSelected={settings.asr.auto_transcribe}
                    onChange={(v) => onPatch({ asr: { auto_transcribe: v } })}
                  />
                </SettingRow>
                <SettingRow
                  label="Основная модель"
                  hint="GigaAM-v4 (248 МБ) для русского, Whisper для других языков"
                >
                  <select
                    value={settings.asr.preset}
                    onChange={(e) =>
                      onPatch({ asr: { preset: e.target.value } })
                    }
                    className="rounded-xl bg-surface px-3 py-1.5 text-xs outline-none"
                  >
                    <option value="gigaam-v4">GigaAM-v4 (Русский + EN, быстро)</option>
                    <option value="whisper-turbo">Whisper large-v3 turbo (Мультиязычный)</option>
                    <option value="whisper-large-v3">Whisper large-v3 (Максимальная точность)</option>
                  </select>
                </SettingRow>
                <SettingRow
                  label="Убирать эхо колонок с микрофона"
                  hint="Очищает повторы собеседников, попавшие в микрофон ноутбука"
                >
                  <Switch
                    isSelected={settings.asr.mic_dedupe}
                    onChange={(v) => onPatch({ asr: { mic_dedupe: v } })}
                  />
                </SettingRow>
              </SettingCard>

              <section className="space-y-2">
                <h3 className="px-1 text-xs font-semibold text-muted">
                  Модели речи и спикеров на компьютере
                </h3>
                <ModelsCatalog />
              </section>
            </>
          )}

          {active === "ai" && (
            <>
              <SectionHeader
                title="ИИ и ассистент"
                subtitle="Подключение нейросети для итогов, анализа и живого участника встречи."
              />
              <SettingCard title="Нейросеть">
                <SettingRow label="Провайдер">
                  <select
                    value={settings.llm.provider}
                    onChange={(e) =>
                      onPatch({ llm: { provider: e.target.value } })
                    }
                    className="rounded-xl bg-surface px-3 py-1.5 text-xs outline-none"
                  >
                    <option value="auto">Автовыбор</option>
                    <option value="claude">Claude Code</option>
                    <option value="codex">Codex</option>
                    <option value="agy">Antigravity CLI (agy)</option>
                    <option value="openai">Локальная / OpenAI API</option>
                  </select>
                </SettingRow>
                <SettingRow
                  label="Режим автономии ассистента"
                  hint="Управляет правом ассистента на правку файлов и команды"
                >
                  <select
                    value={settings.assist.autonomy}
                    onChange={(e) =>
                      onPatch({ assist: { autonomy: e.target.value } })
                    }
                    className="rounded-xl bg-surface px-3 py-1.5 text-xs outline-none"
                  >
                    <option value="readonly">Только чтение</option>
                    <option value="confirm">С подтверждением действий</option>
                    <option value="auto">Автономный (опасное под защитой)</option>
                  </select>
                </SettingRow>
              </SettingCard>

              <SettingCard title="Автоматически после встречи">
                <SettingRow label="Составлять итоги (summary.md)">
                  <Switch
                    isSelected={settings.llm.auto_summary}
                    onChange={(v) => onPatch({ llm: { auto_summary: v } })}
                  />
                </SettingRow>
                <SettingRow label="Анализ встречи (главы, важность, типы реплик)">
                  <Switch
                    isSelected={settings.llm.auto_analysis}
                    onChange={(v) => onPatch({ llm: { auto_analysis: v } })}
                  />
                </SettingRow>
                <SettingRow label="Придумывать название встречи">
                  <Switch
                    isSelected={settings.llm.auto_title}
                    onChange={(v) => onPatch({ llm: { auto_title: v } })}
                  />
                </SettingRow>
              </SettingCard>
            </>
          )}

          {active === "export" && (
            <>
              <SectionHeader
                title="Экспорт и интеграции"
                subtitle="Выгрузка встреч в Obsidian с защитой ваших правок по SHA-256 и ссылки Jira."
              />
              <SettingCard title="База знаний (Obsidian)">
                <SettingRow label="Папка встреч в базе знаний">
                  <input
                    defaultValue={settings.export.meetings_dir ?? ""}
                    placeholder="~/Vaults/Work/20 Meetings"
                    onBlur={(e) =>
                      onPatch({
                        export: {
                          meetings_dir: e.target.value.trim() || null,
                        },
                      })
                    }
                    className="w-64 rounded-xl bg-surface px-3 py-1.5 text-xs outline-none focus:ring-2 focus:ring-accent/50"
                  />
                </SettingRow>
                <SettingRow label="Шаблон папки">
                  <input
                    defaultValue={settings.export.folder_template}
                    onBlur={(e) =>
                      onPatch({
                        export: { folder_template: e.target.value.trim() || "{date} - {title}" },
                      })
                    }
                    className="w-64 rounded-xl bg-surface px-3 py-1.5 font-mono text-xs outline-none focus:ring-2 focus:ring-accent/50"
                  />
                </SettingRow>
                <SettingRow label="Выгружать автоматически после расшифровки">
                  <Switch
                    isSelected={settings.export.auto_export}
                    onChange={(v) => onPatch({ export: { auto_export: v } })}
                  />
                </SettingRow>
              </SettingCard>
            </>
          )}

          {active === "system" && (
            <>
              <SectionHeader
                title="Система"
                subtitle="Сведения о приложении, индекс SQLite FTS5 и режим разработчика."
              />
              <SettingCard title="О программе">
                <SettingRow label="Версия Meet">
                  <span className="font-mono text-xs font-medium">
                    {bootstrap.version}
                  </span>
                </SettingRow>
                <SettingRow label="Индекс библиотеки">
                  <span className="text-xs text-muted">
                    {bootstrap.stats.total_recordings} встреч проиндексировано за{" "}
                    {bootstrap.stats.indexed_in_ms} мс
                  </span>
                </SettingRow>
              </SettingCard>

              <SettingCard title="Для разработчиков">
                <SettingRow
                  label="Показать инженерные настройки"
                  hint="Локальный HTTP API, TTL ML-воркера и прямой доступ к config.json"
                >
                  <Switch
                    isSelected={settings.developer.enabled}
                    onChange={(v) => onPatch({ developer: { enabled: v } })}
                  />
                </SettingRow>
                {settings.developer.enabled && (
                  <>
                    <SettingRow label="Локальный HTTP API (127.0.0.1)">
                      <Switch
                        isSelected={settings.developer.http_api_enabled}
                        onChange={(v) =>
                          onPatch({ developer: { http_api_enabled: v } })
                        }
                      />
                    </SettingRow>
                    <SettingRow label="Файл конфигурации">
                      <Button
                        size="sm"
                        variant="secondary"
                        className="h-7 rounded-lg px-3 text-xs"
                        onPress={() => api.openConfigFile()}
                      >
                        Открыть config.json
                      </Button>
                    </SettingRow>
                  </>
                )}
              </SettingCard>
            </>
          )}
        </div>
      </main>
    </div>
  );
}

function SectionHeader({ title, subtitle }: { title: string; subtitle: string }) {
  return (
    <div>
      <h2 className="text-lg font-semibold tracking-tight">{title}</h2>
      <p className="mt-0.5 text-xs text-muted">{subtitle}</p>
    </div>
  );
}

function SettingCard({
  title,
  children,
}: {
  title: string;
  children: React.ReactNode;
}) {
  return (
    <section className="space-y-2">
      <h3 className="px-1 text-xs font-semibold text-muted">{title}</h3>
      <div className="divide-y divide-separator/60 rounded-2xl bg-surface-secondary/55 px-4">
        {children}
      </div>
    </section>
  );
}

function SettingRow({
  label,
  hint,
  children,
}: {
  label: string;
  hint?: string;
  children: React.ReactNode;
}) {
  return (
    <div className="flex items-center justify-between gap-4 py-3">
      <div className="min-w-0">
        <div className="text-[13px] font-medium text-foreground">{label}</div>
        {hint && <div className="mt-0.5 text-xs text-muted">{hint}</div>}
      </div>
      <div className="shrink-0">{children}</div>
    </div>
  );
}
