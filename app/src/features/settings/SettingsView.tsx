import { useMemo, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Button } from "../../components/ui/button";
import { Switch } from "../../components/ui/switch";
import { Spinner } from "../../components/ui/spinner";
import {
  AudioLines,
  Bot,
  Check,
  Cpu,
  ExternalLink,
  FolderOpen,
  FolderOutput,
  Palette,
  RefreshCw,
  Search,
  Wrench,
} from "lucide-react";
import { api } from "../../lib/ipc";
import { useUiStore, type SettingsSection } from "../../lib/store";
import type { BootstrapPayload, Settings, UpdateInfo } from "../../lib/types";
import { AiSettings } from "./AiSettings";
import { AudioSettings } from "./AudioSettings";
import { CategoriesGroupsCard } from "./CategoriesGroupsCard";
import { RecognitionSettings } from "./RecognitionSettings";

interface Props {
  bootstrap: BootstrapPayload;
  settings: Settings;
  onPatch: (patch: Record<string, unknown>) => void;
  saving: boolean;
  isMac: boolean;
  onOpenWizard: () => void;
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
    keywords: ["тема", "акцент", "палитра", "автозапуск", "папка", "записи", "модели", "анимации"],
  },
  {
    id: "audio",
    title: "Запись и звук",
    icon: AudioLines,
    keywords: ["микрофон", "системный", "автозапись", "bluetooth", "zoom", "teams", "dion", "process tap", "сайты", "процессы"],
  },
  {
    id: "recognition",
    title: "Распознавание и голоса",
    icon: Cpu,
    keywords: ["gigaam", "whisper", "onnx", "язык", "спикеры", "эхо", "голос", "мой голос", "словарь", "автозамены", "порог", "hotwords"],
  },
  {
    id: "ai",
    title: "ИИ и ассистент",
    icon: Bot,
    keywords: ["claude", "codex", "antigravity", "agy", "итоги", "анализ", "ассистент", "автономия", "модель", "карта", "база знаний"],
  },
  {
    id: "export",
    title: "Экспорт и интеграции",
    icon: FolderOutput,
    keywords: ["obsidian", "база знаний", "шаблон", "jira", "субтитры", "аудио", "имена файлов", "категории", "группы"],
  },
  {
    id: "system",
    title: "Система",
    icon: Wrench,
    keywords: ["диагностика", "config.json", "api", "разработчик", "версия", "воркер", "обновления", "диск", "порт"],
  },
];

const PALETTES: { id: Settings["ui"]["aurora"]; label: string; dot: string }[] = [
  { id: "blue", label: "Синий", dot: "bg-blue-500" },
  { id: "violet", label: "Фиолетовый", dot: "bg-violet-500" },
  { id: "green", label: "Зелёный", dot: "bg-emerald-500" },
  { id: "red", label: "Красный", dot: "bg-rose-500" },
  { id: "amber", label: "Янтарный", dot: "bg-amber-500" },
];

function formatBytesMb(bytes: number): string {
  if (bytes >= 1024 * 1024 * 1024) {
    return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} ГБ`;
  }
  return `${(bytes / (1024 * 1024)).toFixed(1)} МБ`;
}

export function SettingsView({
  bootstrap,
  settings,
  onPatch,
  saving,
  isMac,
  onOpenWizard,
}: Props) {
  const qc = useQueryClient();
  const active = useUiStore((s) => s.settingsSection);
  const setActive = useUiStore((s) => s.setSettingsSection);
  const [search, setSearch] = useState("");
  const [updateResult, setUpdateResult] = useState<UpdateInfo | null>(null);
  const [autostartError, setAutostartError] = useState<string | null>(null);

  const diagnosticsQ = useQuery({
    queryKey: ["diagnostics"],
    queryFn: api.getDiagnostics,
    enabled: active === "system",
  });

  const autostartMut = useMutation({
    mutationFn: (enabled: boolean) => api.setAutostart(enabled),
    onSuccess: () => {
      setAutostartError(null);
      qc.invalidateQueries({ queryKey: ["bootstrap"] });
      qc.invalidateQueries({ queryKey: ["diagnostics"] });
    },
    onError: (err) => setAutostartError(String(err)),
  });

  const updateMut = useMutation({
    mutationFn: () => api.checkForUpdates(),
    onSuccess: (info) => setUpdateResult(info),
    onError: (err) =>
      setUpdateResult({
        current: bootstrap.version,
        latest: null,
        has_update: false,
        url: null,
        notes: null,
        error: String(err),
      }),
  });

  async function pickAndPatchFolder(
    title: string,
    apply: (chosen: string) => Record<string, unknown>,
  ) {
    const chosen = await api.pickFolder(title);
    if (chosen) {
      onPatch(apply(chosen));
      setTimeout(() => {
        qc.invalidateQueries({ queryKey: ["bootstrap"] });
      }, 250);
    }
  }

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
                    checked={settings.ui.motion}
                    onCheckedChange={(v) => onPatch({ ui: { motion: v } })}
                  />
                </SettingRow>

                <SettingRow
                  label="Автозапуск при входе в систему"
                  hint={
                    autostartError
                      ? `Ошибка: ${autostartError}`
                      : "Meet запускается свернутым в трее и готов к автозаписи звонков"
                  }
                >
                  <Switch
                    checked={settings.ui.autostart}
                    disabled={autostartMut.isPending}
                    onCheckedChange={(v) => autostartMut.mutate(v)}
                  />
                </SettingRow>
              </SettingCard>

              <SettingCard title="Хранилище">
                <FolderSettingRow
                  label="Папка записей"
                  hint="Архив встреч в формате папок (совместим с 0.6.x и Syncthing)"
                  path={bootstrap.recordings_dir}
                  onPick={() =>
                    pickAndPatchFolder("Выберите папку записей", (p) => ({
                      recording: { out_dir: p },
                    }))
                  }
                  onOpen={() => api.openPath(bootstrap.recordings_dir)}
                />
                <FolderSettingRow
                  label="Папка базы голосов"
                  hint="Векторы WeSpeaker 256-dim"
                  path={bootstrap.voices_dir}
                  onPick={() =>
                    pickAndPatchFolder("Выберите папку базы голосов", (p) => ({
                      recording: { voices: p },
                    }))
                  }
                  onOpen={() => api.openPath(bootstrap.voices_dir)}
                />
                <FolderSettingRow
                  label="Папка моделей ONNX"
                  hint="Локальные веса GigaAM, Whisper и диаризации"
                  path={bootstrap.models_dir}
                  onPick={() =>
                    pickAndPatchFolder("Выберите папку моделей ONNX", (p) => ({
                      recording: { models_dir: p },
                    }))
                  }
                  onOpen={() => api.openPath(bootstrap.models_dir)}
                />
              </SettingCard>
            </>
          )}

          {active === "audio" && (
            <>
              <SectionHeader
                title="Запись и звук"
                subtitle="Двухдорожечный захват 48 кГц Fullband Opus без виртуальных кабелей и лишних процессов."
              />
              <AudioSettings
                settings={settings}
                onPatch={onPatch}
                isMac={isMac}
              />
            </>
          )}

          {active === "recognition" && (
            <>
              <SectionHeader
                title="Распознавание и голоса"
                subtitle="Нативный ONNX-движок без PyTorch и без токена Hugging Face, ваш голосовой профиль, словарь терминов и автозамены."
              />
              <RecognitionSettings settings={settings} onPatch={onPatch} />
            </>
          )}

          {active === "ai" && (
            <>
              <SectionHeader
                title="ИИ и ассистент"
                subtitle="Подключение нейросети (Antigravity CLI, Claude Code, Codex, Ollama/OpenAI) для итогов, анализа и чата по встрече."
              />
              <AiSettings settings={settings} onPatch={onPatch} />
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
                  <div className="flex items-center gap-1.5">
                    <input
                      key={settings.export.meetings_dir ?? ""}
                      defaultValue={settings.export.meetings_dir ?? ""}
                      placeholder="~/Vaults/Work/20 Meetings"
                      onBlur={(e) =>
                        onPatch({
                          export: {
                            meetings_dir: e.target.value.trim() || null,
                          },
                        })
                      }
                      className="w-56 rounded-xl bg-surface px-3 py-1.5 text-xs outline-none focus:ring-2 focus:ring-accent/50"
                    />
                    <Button
                      size="sm"
                      variant="secondary"
                      className="h-7 rounded-lg px-2.5 text-xs"
                      onClick={() =>
                        pickAndPatchFolder("Выберите папку встреч в Obsidian", (p) => ({
                          export: { meetings_dir: p },
                        }))
                      }
                    >
                      Выбрать…
                    </Button>
                    {settings.export.meetings_dir && (
                      <Button
                        size="icon-sm"
                        variant="ghost"
                        title="Открыть папку"
                        className="h-7 w-7 rounded-lg text-muted hover:text-foreground"
                        onClick={() =>
                          settings.export.meetings_dir &&
                          api.openPath(settings.export.meetings_dir)
                        }
                      >
                        <FolderOpen className="h-3.5 w-3.5" />
                      </Button>
                    )}
                  </div>
                </SettingRow>
                <SettingRow
                  label="Шаблон папки"
                  hint="Переменные: {date}, {time}, {title}"
                >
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
                <SettingRow
                  label="Имя файла итогов"
                  hint="Расширение .md добавляется автоматически"
                >
                  <input
                    defaultValue={settings.export.summary_name}
                    onBlur={(e) =>
                      onPatch({
                        export: { summary_name: e.target.value.trim() || "Итоги" },
                      })
                    }
                    className="w-48 rounded-xl bg-surface px-3 py-1.5 font-mono text-xs outline-none focus:ring-2 focus:ring-accent/50"
                  />
                </SettingRow>
                <SettingRow
                  label="Имя файла транскрипта"
                  hint="Расширение .md добавляется автоматически"
                >
                  <input
                    defaultValue={settings.export.transcript_name}
                    onBlur={(e) =>
                      onPatch({
                        export: { transcript_name: e.target.value.trim() || "Транскрипт" },
                      })
                    }
                    className="w-48 rounded-xl bg-surface px-3 py-1.5 font-mono text-xs outline-none focus:ring-2 focus:ring-accent/50"
                  />
                </SettingRow>
                <SettingRow label="Выгружать автоматически после расшифровки">
                  <Switch
                    checked={settings.export.auto_export}
                    onCheckedChange={(v) => onPatch({ export: { auto_export: v } })}
                  />
                </SettingRow>
                <SettingRow label="Добавлять субтитры (Транскрипт.srt)">
                  <Switch
                    checked={settings.export.include_srt}
                    onCheckedChange={(v) => onPatch({ export: { include_srt: v } })}
                  />
                </SettingRow>
                <SettingRow
                  label="Копировать аудиофайл записи"
                  hint="Вкладывает файл записи в папку встречи в Obsidian"
                >
                  <Switch
                    checked={settings.export.include_audio}
                    onCheckedChange={(v) => onPatch({ export: { include_audio: v } })}
                  />
                </SettingRow>
              </SettingCard>

              <SettingCard title="Ссылки на Jira">
                <SettingRow
                  label="Базовый URL Jira"
                  hint="Упоминания задач в тексте автоматически превращаются в ссылки"
                >
                  <input
                    defaultValue={settings.export.jira_base_url ?? ""}
                    placeholder="https://tasks.example.ru"
                    onBlur={(e) =>
                      onPatch({
                        export: { jira_base_url: e.target.value.trim() || null },
                      })
                    }
                    className="w-64 rounded-xl bg-surface px-3 py-1.5 font-mono text-xs outline-none focus:ring-2 focus:ring-accent/50"
                  />
                </SettingRow>
                <SettingRow
                  label="Ключи проектов (через запятую)"
                  hint="Например SMDEV, FACTORY, FEATURES"
                >
                  <input
                    defaultValue={(settings.export.jira_projects ?? []).join(", ")}
                    placeholder="SMDEV, FACTORY"
                    onBlur={(e) =>
                      onPatch({
                        export: {
                          jira_projects: e.target.value
                            .split(",")
                            .map((s) => s.trim().toUpperCase())
                            .filter(Boolean),
                        },
                      })
                    }
                    className="w-64 rounded-xl bg-surface px-3 py-1.5 font-mono text-xs outline-none focus:ring-2 focus:ring-accent/50"
                  />
                </SettingRow>
              </SettingCard>

              <CategoriesGroupsCard />
            </>
          )}

          {active === "system" && (
            <>
              <SectionHeader
                title="Система"
                subtitle="Сведения о приложении, индекс SQLite FTS5 и режим разработчика."
              />
              <SettingCard title="О программе">
                <SettingRow
                  label="Версия Meet"
                  hint={
                    updateResult
                      ? updateResult.error
                        ? `Не удалось проверить: ${updateResult.error}`
                        : updateResult.has_update
                          ? `Доступна новая версия ${updateResult.latest}`
                          : "Установлена актуальная версия"
                      : undefined
                  }
                >
                  <div className="flex items-center gap-2">
                    <span className="font-mono text-xs font-medium">
                      {bootstrap.version}
                    </span>
                    <Button
                      size="sm"
                      variant="secondary"
                      disabled={updateMut.isPending}
                      className="h-7 gap-1.5 rounded-lg px-2.5 text-xs"
                      onClick={() => updateMut.mutate()}
                    >
                      {updateMut.isPending ? (
                        <Spinner size="sm" />
                      ) : (
                        <RefreshCw className="h-3 w-3" />
                      )}
                      Проверить обновления
                    </Button>
                    {updateResult?.has_update && updateResult.url && (
                      <Button
                        size="sm"
                        variant="default"
                        className="h-7 gap-1 rounded-lg px-2.5 text-xs"
                        onClick={() => updateResult.url && api.openPath(updateResult.url)}
                      >
                        <ExternalLink className="h-3 w-3" />
                        Скачать
                      </Button>
                    )}
                  </div>
                </SettingRow>
                <SettingRow label="Индекс библиотеки">
                  <span className="text-xs text-muted">
                    {bootstrap.stats.total_recordings} встреч проиндексировано за{" "}
                    {bootstrap.stats.indexed_in_ms} мс
                  </span>
                </SettingRow>
                <SettingRow label="Мастер первоначальной настройки">
                  <Button
                    size="sm"
                    variant="secondary"
                    className="h-7 rounded-lg px-3 text-xs"
                    onClick={onOpenWizard}
                  >
                    Открыть мастер
                  </Button>
                </SettingRow>
              </SettingCard>

              <SettingCard title="Диагностика">
                {diagnosticsQ.isLoading ? (
                  <div className="flex items-center gap-2 py-4 text-xs text-muted">
                    <Spinner size="sm" />
                    Собираю сведения о диске и системе…
                  </div>
                ) : diagnosticsQ.data ? (
                  <>
                    <SettingRow
                      label="Занято на диске"
                      hint="Записи, локальные веса ONNX и временный кэш аудиоплеера"
                    >
                      <div className="flex flex-wrap justify-end gap-1.5 text-[11px]">
                        <span className="rounded-lg bg-surface px-2 py-1 font-mono text-muted">
                          Записи: {formatBytesMb(diagnosticsQ.data.recordings_bytes)}
                        </span>
                        <span className="rounded-lg bg-surface px-2 py-1 font-mono text-muted">
                          Модели: {formatBytesMb(diagnosticsQ.data.models_bytes)}
                        </span>
                        <span className="rounded-lg bg-surface px-2 py-1 font-mono text-muted">
                          Кэш: {formatBytesMb(diagnosticsQ.data.cache_bytes)}
                        </span>
                      </div>
                    </SettingRow>
                    <SettingRow
                      label="Разрешения и захват"
                      hint="Микрофон и нативный захват системного звука"
                    >
                      <div className="flex flex-wrap justify-end gap-1.5 text-[11px]">
                        <span
                          className={`rounded-lg px-2 py-1 font-medium ${
                            diagnosticsQ.data.permissions.microphone === "granted"
                              ? "bg-emerald-500/15 text-emerald-600 dark:text-emerald-400"
                              : "bg-amber-500/15 text-amber-600 dark:text-amber-400"
                          }`}
                        >
                          Микрофон: {diagnosticsQ.data.permissions.microphone}
                        </span>
                        <span
                          className={`rounded-lg px-2 py-1 font-medium ${
                            diagnosticsQ.data.permissions.process_tap_supported ||
                            diagnosticsQ.data.permissions.screen_recording
                              ? "bg-emerald-500/15 text-emerald-600 dark:text-emerald-400"
                              : "bg-amber-500/15 text-amber-600 dark:text-amber-400"
                          }`}
                        >
                          Системный звук:{" "}
                          {diagnosticsQ.data.permissions.process_tap_supported
                            ? "Process Tap"
                            : diagnosticsQ.data.permissions.screen_recording
                              ? "ScreenCaptureKit"
                              : "нет доступа"}
                        </span>
                      </div>
                    </SettingRow>
                    <SettingRow
                      label="Найденные AI-провайдеры"
                      hint="Доступные локальные CLI и API для итогов и ассистента"
                    >
                      <div className="flex flex-wrap justify-end gap-1.5 text-[11px]">
                        {diagnosticsQ.data.providers.map((p) => (
                          <span
                            key={p.id}
                            className={`rounded-lg px-2 py-1 ${
                              p.available
                                ? "bg-emerald-500/15 text-emerald-600 dark:text-emerald-400"
                                : "bg-surface text-muted"
                            }`}
                          >
                            {p.name}
                          </span>
                        ))}
                      </div>
                    </SettingRow>
                    <SettingRow
                      label="Служебная папка данных"
                      hint={diagnosticsQ.data.data_dir}
                    >
                      <div className="flex items-center gap-1.5">
                        <Button
                          size="sm"
                          variant="secondary"
                          className="h-7 gap-1.5 rounded-lg px-2.5 text-xs"
                          onClick={() => diagnosticsQ.refetch()}
                        >
                          <RefreshCw className="h-3 w-3" />
                          Обновить
                        </Button>
                        <Button
                          size="sm"
                          variant="secondary"
                          className="h-7 gap-1.5 rounded-lg px-2.5 text-xs"
                          onClick={() => api.openPath(diagnosticsQ.data!.data_dir)}
                        >
                          <FolderOpen className="h-3 w-3" />
                          Открыть
                        </Button>
                      </div>
                    </SettingRow>
                  </>
                ) : null}
              </SettingCard>

              <SettingCard title="Для разработчиков">
                <SettingRow
                  label="Показать инженерные настройки"
                  hint="Локальный HTTP API, TTL ML-воркера и прямой доступ к config.json"
                >
                  <Switch
                    checked={settings.developer.enabled}
                    onCheckedChange={(v) => onPatch({ developer: { enabled: v } })}
                  />
                </SettingRow>
                {settings.developer.enabled && (
                  <>
                    <SettingRow label="Локальный HTTP API (127.0.0.1)">
                      <Switch
                        checked={settings.developer.http_api_enabled}
                        onCheckedChange={(v) =>
                          onPatch({ developer: { http_api_enabled: v } })
                        }
                      />
                    </SettingRow>
                    <SettingRow
                      label="Порт HTTP API"
                      hint="Применяется после перезапуска Meet (по умолчанию 8766)"
                    >
                      <input
                        type="number"
                        min={1024}
                        max={65535}
                        defaultValue={settings.developer.http_api_port}
                        onBlur={(e) => {
                          const v = Number(e.target.value);
                          if (Number.isFinite(v) && v >= 1024 && v <= 65535) {
                            onPatch({ developer: { http_api_port: Math.round(v) } });
                          }
                        }}
                        className="w-28 rounded-xl bg-surface px-3 py-1.5 font-mono text-xs outline-none focus:ring-2 focus:ring-accent/50"
                      />
                    </SettingRow>
                    <SettingRow
                      label="Выгрузка ML-моделей из RAM (сек)"
                      hint="Через сколько секунд простоя освобождать память (0 — не выгружать)"
                    >
                      <input
                        type="number"
                        min={0}
                        max={3600}
                        defaultValue={settings.developer.worker_idle_seconds}
                        onBlur={(e) => {
                          const v = Number(e.target.value);
                          if (Number.isFinite(v) && v >= 0 && v <= 3600) {
                            onPatch({
                              developer: { worker_idle_seconds: Math.round(v) },
                            });
                          }
                        }}
                        className="w-28 rounded-xl bg-surface px-3 py-1.5 font-mono text-xs outline-none focus:ring-2 focus:ring-accent/50"
                      />
                    </SettingRow>
                    <SettingRow label="Файл конфигурации">
                      <Button
                        size="sm"
                        variant="secondary"
                        className="h-7 rounded-lg px-3 text-xs"
                        onClick={() => api.openConfigFile()}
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
      <div className="divide-y divide-separator/60 rounded-2xl border border-border/65 bg-surface-secondary/40 px-4 shadow-2xs">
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

function FolderSettingRow({
  label,
  hint,
  path,
  onPick,
  onOpen,
}: {
  label: string;
  hint?: string;
  path: string;
  onPick: () => void;
  onOpen: () => void;
}) {
  return (
    <SettingRow label={label} hint={hint}>
      <div className="flex items-center gap-1.5">
        <span
          title={path}
          className="max-w-[210px] truncate rounded-lg bg-surface px-2.5 py-1 font-mono text-[11px] text-muted"
        >
          {path}
        </span>
        <Button
          size="sm"
          variant="secondary"
          className="h-7 rounded-lg px-2.5 text-xs"
          onClick={onPick}
        >
          Выбрать…
        </Button>
        <Button
          size="icon-sm"
          variant="ghost"
          title="Открыть папку"
          className="h-7 w-7 rounded-lg text-muted hover:text-foreground"
          onClick={onOpen}
        >
          <FolderOpen className="h-3.5 w-3.5" />
        </Button>
      </div>
    </SettingRow>
  );
}
