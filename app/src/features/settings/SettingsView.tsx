import { useEffect, useMemo, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { listen } from "@tauri-apps/api/event";
import { Button } from "../../components/ui/button";
import { MeetRingMark } from "../../components/MeetRingMark";
import { ConfirmDialog } from "../../components/ui/confirm-dialog";
import { InfoTip } from "../../components/ui/info-tip";
import { Switch } from "../../components/ui/switch";
import { Spinner } from "../../components/ui/spinner";
import { Tooltip, TooltipContent, TooltipTrigger } from "../../components/ui/tooltip";
import {
  Archive,
  AudioLines,
  Bot,
  Check,
  Cpu,
  Download,
  ExternalLink,
  FolderOpen,
  FolderOutput,
  Palette,
  RefreshCw,
  Search,
  Terminal,
  Trash2,
  Wrench,
} from "lucide-react";
import { trackActivity } from "../../lib/activityStore";
import { api } from "../../lib/ipc";
import { useUiStore, type SettingsSection } from "../../lib/store";
import type {
  BackupResult,
  BootstrapPayload,
  KbRelocatePreview,
  LegacyCleanupReport,
  Settings,
  UpdateInfo,
  UpdateInstallResult,
  UpdateProgress,
} from "../../lib/types";
import { formatStorageBytes } from "../../components/LegacyCleanupDialog";
import { AiSettings } from "./AiSettings";
import { AudioSettings } from "./AudioSettings";
import { CategoriesGroupsCard } from "./CategoriesGroupsCard";
import { HooksCard } from "./HooksCard";
import { RecognitionSettings } from "./RecognitionSettings";

interface Props {
  bootstrap: BootstrapPayload;
  settings: Settings;
  onPatch: (patch: Record<string, unknown>) => void;
  saving: boolean;
  isMac: boolean;
  onOpenWizard: () => void;
  onOpenWhatsNew?: () => void;
  legacyReport?: LegacyCleanupReport | null;
  onOpenLegacyCleanup?: () => void;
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
    keywords: ["тема", "акцент", "палитра", "автозапуск", "папка", "записи", "модели", "анимации", "трей", "индикатор", "таймер"],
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
    keywords: ["gigaam", "whisper", "parakeet", "onnx", "язык", "спикеры", "комната", "микрофон", "эхо", "голос", "мой голос", "словарь", "глоссарий", "glossary", "автозамены", "порог", "hotwords"],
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
    keywords: ["obsidian", "база знаний", "шаблон", "jira", "субтитры", "аудио", "имена файлов", "категории", "группы", "хук", "hooks", "команда", "автоматизация", "скрипт", "claude"],
  },
  {
    id: "system",
    title: "Система",
    icon: Wrench,
    keywords: ["диагностика", "config.json", "api", "разработчик", "версия", "воркер", "обновления", "диск", "порт", "очистка", "движок", "0.6", "мусор", "cli", "path", "терминал", "meet", "бэкап", "резервная копия", "backup"],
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
  onOpenWhatsNew,
  legacyReport,
  onOpenLegacyCleanup,
}: Props) {
  const qc = useQueryClient();
  const active = useUiStore((s) => s.settingsSection);
  const setActive = useUiStore((s) => s.setSettingsSection);
  const [search, setSearch] = useState("");
  const cachedUpdateQ = useQuery({
    queryKey: ["app-update"],
    queryFn: api.checkForUpdates,
    enabled: false,
  });
  const [manualUpdateResult, setUpdateResult] = useState<UpdateInfo | null>(null);
  const updateResult = manualUpdateResult ?? cachedUpdateQ.data ?? null;
  const [updateProgress, setUpdateProgress] = useState<UpdateProgress | null>(null);
  const [updateInstallMsg, setUpdateInstallMsg] = useState<string | null>(null);
  const [updateInstallErr, setUpdateInstallErr] = useState<string | null>(null);
  const [autostartError, setAutostartError] = useState<string | null>(null);

  useEffect(() => {
    if (typeof window === "undefined" || !("__TAURI_INTERNALS__" in window)) {
      return;
    }
    let unlisten: (() => void) | null = null;
    let cancelled = false;
    void listen<UpdateProgress>("update:progress", (ev) => {
      setUpdateProgress(ev.payload);
    }).then((fn) => {
      if (cancelled) fn();
      else unlisten = fn;
    });
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, []);

  const diagnosticsQ = useQuery({
    queryKey: ["diagnostics"],
    queryFn: api.getDiagnostics,
    enabled: active === "system",
  });

  const cliStatusQ = useQuery({
    queryKey: ["cli-status"],
    queryFn: api.getCliStatus,
    enabled: active === "system",
  });

  const [cliError, setCliError] = useState<string | null>(null);
  const installCliMut = useMutation({
    mutationFn: () => api.installCliInPath(),
    onSuccess: (st) => {
      setCliError(null);
      qc.setQueryData(["cli-status"], st);
    },
    onError: (err) => setCliError(String(err)),
  });

  const [backupResult, setBackupResult] = useState<BackupResult | null>(null);
  const [backupError, setBackupError] = useState<string | null>(null);
  const backupMut = useMutation({
    mutationFn: () => api.createBackup(),
    onSuccess: (res) => {
      setBackupError(null);
      setBackupResult(res);
    },
    onError: (err) => setBackupError(String(err)),
  });

  const [relocatePreview, setRelocatePreview] = useState<KbRelocatePreview | null>(null);
  const [relocateConfirmOpen, setRelocateConfirmOpen] = useState(false);
  const [relocateStatus, setRelocateStatus] = useState<string | null>(null);
  const previewRelocateMut = useMutation({
    mutationFn: () => api.previewKbRelocate(),
    onSuccess: (prev) => {
      setRelocatePreview(prev);
      if (prev.count === 0) {
        setRelocateStatus("Все выгруженные встречи уже находятся по актуальным путям");
      } else {
        setRelocateStatus(null);
        setRelocateConfirmOpen(true);
      }
    },
    onError: (err) => setRelocateStatus(`Ошибка проверки: ${String(err)}`),
  });
  const runRelocateMut = useMutation({
    mutationFn: () => api.runKbRelocate(),
    onSuccess: (res) => {
      setRelocateConfirmOpen(false);
      setRelocateStatus(
        res.errors.length > 0
          ? `Перенесено: ${res.moved}, ошибок: ${res.errors.length}`
          : `Перенесено папок встреч: ${res.moved}`,
      );
      qc.invalidateQueries({ queryKey: ["recordings"] });
    },
    onError: (err) => {
      setRelocateConfirmOpen(false);
      setRelocateStatus(`Ошибка переноса: ${String(err)}`);
    },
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
    mutationFn: () =>
      trackActivity({ id: "check-updates", label: "Проверяю обновления" }, () =>
        api.checkForUpdates(),
      ),
    onSuccess: (info) => {
      qc.setQueryData(["app-update"], info);
      setUpdateResult(info);
      setUpdateInstallMsg(null);
      setUpdateInstallErr(null);
    },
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

  const installUpdateMut = useMutation<UpdateInstallResult, unknown, UpdateInfo>({
    mutationFn: (info) => {
      if (!info.asset_url || !info.asset_name) {
        throw new Error("В этом релизе нет готового установщика для вашей системы");
      }
      setUpdateInstallErr(null);
      setUpdateInstallMsg(null);
      setUpdateProgress({ stage: "downloading", downloaded_bytes: 0, total_bytes: info.asset_size ?? 0 });
      return trackActivity(
        { id: "install-update", label: `Загружаю Meet ${info.latest ?? ""}`.trim() },
        () =>
          api.downloadAndInstallUpdate(
            info.asset_url!,
            info.asset_name!,
            info.checksums_url ?? null,
          ),
      );
    },
    onSuccess: (res) => {
      setUpdateProgress(null);
      setUpdateInstallMsg(res.message);
    },
    onError: (err) => {
      setUpdateProgress(null);
      setUpdateInstallErr(String(err));
    },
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
        <div key={active} className="meet-panel-enter mx-auto max-w-2xl space-y-6">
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

                <SettingRow
                  label="Цвет акцента"
                  hint="Перекрашивает интерфейс, иконку приложения и значок в трее"
                >
                  <div className="flex flex-wrap items-center justify-end gap-2.5">
                    <Tooltip>
                      <TooltipTrigger asChild>
                        <div className="meet-glass-pill flex shrink-0 items-center gap-1.5 rounded-xl border px-2 py-1">
                          <MeetRingMark
                            variant="squircle"
                            size={24}
                            aurora={settings.ui.aurora}
                            alt="Иконка Meet"
                          />
                          <MeetRingMark
                            variant="ring"
                            size={18}
                            aurora={settings.ui.aurora}
                            alt="Значок трея"
                          />
                        </div>
                      </TooltipTrigger>
                      <TooltipContent side="top">
                        Предпросмотр иконки приложения и значка в трее
                      </TooltipContent>
                    </Tooltip>

                    <div className="flex items-center gap-2">
                      {PALETTES.map((p) => (
                        <Tooltip key={p.id}>
                          <TooltipTrigger asChild>
                            <button
                              type="button"
                              aria-label={p.label}
                              onClick={() => onPatch({ ui: { aurora: p.id } })}
                              className={`flex h-6 w-6 items-center justify-center rounded-full transition-transform ${
                                settings.ui.aurora === p.id
                                  ? "scale-110 ring-2 ring-foreground ring-offset-2 ring-offset-surface-secondary"
                                  : "opacity-75 hover:opacity-100"
                              }`}
                            >
                              <span className={`h-4 w-4 rounded-full ${p.dot}`} />
                            </button>
                          </TooltipTrigger>
                          <TooltipContent side="bottom">{p.label}</TooltipContent>
                        </Tooltip>
                      ))}
                    </div>
                  </div>
                </SettingRow>

                <SettingRow
                  label="Плавные анимации"
                  hint="Отключите для мгновенного отклика"
                  tip="Убирает плавные переходы панелей, вкладок и окон — полезно, если нужен максимально быстрый интерфейс."
                >
                  <Switch
                    checked={settings.ui.motion}
                    onCheckedChange={(v) => onPatch({ ui: { motion: v } })}
                  />
                </SettingRow>

                <SettingRow
                  label="Индикатор записи в трее"
                  hint="Показывать красную иконку и таймер в строке меню во время записи"
                  tip="Отключите, если делитесь всем экраном и не хотите показывать статус записи в верхней панели или трее. Управлять записью по-прежнему можно из меню трея и окна Meet."
                >
                  <Switch
                    checked={settings.ui.tray_recording_indicator ?? true}
                    onCheckedChange={(v) =>
                      onPatch({ ui: { tray_recording_indicator: v } })
                    }
                  />
                </SettingRow>

                <SettingRow
                  label="Автозапуск при входе в систему"
                  hint={
                    autostartError
                      ? `Ошибка: ${autostartError}`
                      : "Открывать Meet свернутым в трее при запуске компьютера"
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
                  hint="Где хранятся встречи, аудио и расшифровки"
                  tip="Каждая встреча хранится в отдельной папке — удобно синхронизировать между устройствами через Syncthing или облако."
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
                  hint="Сохранённые профили голосов"
                  tip="Здесь хранятся только цифровые слепки голосов, без исходных аудиозаписей."
                  path={bootstrap.voices_dir}
                  onPick={() =>
                    pickAndPatchFolder("Выберите папку базы голосов", (p) => ({
                      recording: { voices: p },
                    }))
                  }
                  onOpen={() => api.openPath(bootstrap.voices_dir)}
                />
                <FolderSettingRow
                  label="Папка моделей"
                  hint="Файлы для распознавания речи и голосов"
                  tip="Локальные модели позволяют расшифровывать встречи и различать спикеров без интернета."
                  path={bootstrap.models_dir}
                  onPick={() =>
                    pickAndPatchFolder("Выберите папку моделей", (p) => ({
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
                subtitle="Запись вашего микрофона и звука собеседников на отдельные дорожки."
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
                subtitle="Язык расшифровки, ваш голос, словарь терминов и автозамены."
              />
              <RecognitionSettings settings={settings} onPatch={onPatch} />
            </>
          )}

          {active === "ai" && (
            <>
              <SectionHeader
                title="ИИ и ассистент"
                subtitle="Подключение ИИ для итогов, глав, анализа и чата по встрече."
              />
              <AiSettings settings={settings} onPatch={onPatch} />
            </>
          )}

          {active === "export" && (
            <>
              <SectionHeader
                title="Экспорт и интеграции"
                subtitle="Выгрузка заметок в Obsidian и автоматические ссылки на задачи Jira."
              />
              <SettingCard
                title="База знаний (Obsidian)"
                tip="Если вы отредактировали заметку в Obsidian вручную, Meet заметит это и не затрёт ваши правки при повторной выгрузке."
              >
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
                      <Tooltip>
                        <TooltipTrigger asChild>
                          <Button
                            size="icon-sm"
                            variant="ghost"
                            aria-label="Открыть папку"
                            className="h-7 w-7 rounded-lg text-muted hover:text-foreground"
                            onClick={() =>
                              settings.export.meetings_dir &&
                              api.openPath(settings.export.meetings_dir)
                            }
                          >
                            <FolderOpen className="h-3.5 w-3.5" />
                          </Button>
                        </TooltipTrigger>
                        <TooltipContent side="bottom">Открыть папку</TooltipContent>
                      </Tooltip>
                    )}
                  </div>
                </SettingRow>
                <SettingRow
                  label="Шаблон папки"
                  hint="Переменные: {date}, {year}, {month}, {day}, {time}, {title}, {id}"
                >
                  <input
                    key={settings.export.folder_template}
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
                <SettingRow label="Включать файл итогов">
                  <Switch
                    checked={settings.export.include_summary ?? true}
                    onCheckedChange={(v) => onPatch({ export: { include_summary: v } })}
                  />
                </SettingRow>
                <SettingRow label="Включать файл транскрипта">
                  <Switch
                    checked={settings.export.include_transcript ?? true}
                    onCheckedChange={(v) => onPatch({ export: { include_transcript: v } })}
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
                {settings.export.meetings_dir && (
                  <SettingRow
                    label="Перенести ранее выгруженные встречи"
                    hint={
                      relocateStatus ??
                      "Если вы сменили папку или шаблон имени, Meet перенесёт старые папки и обновит ссылки"
                    }
                  >
                    <Button
                      size="sm"
                      variant="secondary"
                      disabled={previewRelocateMut.isPending || runRelocateMut.isPending}
                      className="h-7 gap-1.5 rounded-lg px-2.5 text-xs"
                      onClick={() => previewRelocateMut.mutate()}
                    >
                      {previewRelocateMut.isPending ? (
                        <Spinner size="sm" className="h-3 w-3" />
                      ) : (
                        <FolderOutput className="h-3 w-3" />
                      )}
                      Проверить и перенести
                    </Button>
                  </SettingRow>
                )}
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
                <div className="space-y-1.5 py-3">
                  <div className="flex items-center gap-1.5 text-[13px] font-medium text-foreground">
                    <span>Устные алиасы проектов</span>
                    <InfoTip text="Если на созвоне произносят «смдев 123» или «фабрика 42», Meet превратит упоминание в ссылку [SMDEV-123]. Формат: одна строка на проект — КЛЮЧ: алиас1, алиас2." />
                  </div>
                  <div className="text-xs text-muted">
                    По одному проекту на строку: SMDEV: смдев, эсэмдев
                  </div>
                  <textarea
                    rows={2}
                    defaultValue={Object.entries(settings.export.jira_project_aliases ?? {})
                      .map(([k, v]) => `${k}: ${v.join(", ")}`)
                      .join("\n")}
                    placeholder={"SMDEV: смдев, эсэмдев\nFACTORY: фабрика"}
                    onBlur={(e) => {
                      const next: Record<string, string[]> = {};
                      for (const line of e.target.value.split("\n")) {
                        const idx = line.indexOf(":");
                        if (idx <= 0) continue;
                        const key = line.slice(0, idx).trim().toUpperCase();
                        const vals = line
                          .slice(idx + 1)
                          .split(",")
                          .map((s) => s.trim())
                          .filter(Boolean);
                        if (key && vals.length > 0) {
                          next[key] = vals;
                        }
                      }
                      onPatch({ export: { jira_project_aliases: next } });
                    }}
                    className="w-full rounded-xl bg-surface px-3 py-2 font-mono text-xs outline-none ring-1 ring-border/50 focus:ring-2 focus:ring-accent/50"
                  />
                </div>
              </SettingCard>

              <HooksCard settings={settings} onPatch={onPatch} />

              <CategoriesGroupsCard />
            </>
          )}

          {active === "system" && (
            <>
              <SectionHeader
                title="Система"
                subtitle="Версия приложения, состояние системы и инструменты диагностики."
              />
              <SettingCard title="О программе">
                <SettingRow
                  label="Версия Meet"
                  hint={
                    updateResult
                      ? updateResult.error
                        ? `Не удалось проверить: ${updateResult.error}`
                        : updateResult.has_update
                          ? undefined
                          : "Установлена актуальная версия"
                      : undefined
                  }
                >
                  <div className="flex items-center gap-2">
                    <span className="font-mono text-xs font-medium">
                      {bootstrap.version}
                    </span>
                    {onOpenWhatsNew && (
                      <Button
                        size="sm"
                        variant="outline"
                        className="h-7 rounded-lg px-2.5 text-xs"
                        onClick={onOpenWhatsNew}
                      >
                        Что нового
                      </Button>
                    )}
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
                  </div>
                </SettingRow>
                {updateResult?.has_update && (
                  <div className="space-y-2.5 border-t border-separator/60 bg-accent/[0.04] px-4 py-3 text-xs">
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <div className="min-w-0">
                        <div className="font-medium text-foreground">
                          {updateResult.is_prerelease
                            ? `Доступна бета-версия ${updateResult.latest}`
                            : `Доступна новая версия ${updateResult.latest}`}
                        </div>
                        {updateResult.asset_size ? (
                          <div className="mt-0.5 text-[11px] text-muted">
                            Установщик {formatStorageBytes(updateResult.asset_size)} с проверкой SHA-256
                          </div>
                        ) : null}
                      </div>
                      <div className="flex flex-wrap items-center gap-2">
                        {updateResult.asset_url && updateResult.asset_name && (
                          <Button
                            size="sm"
                            variant="default"
                            disabled={installUpdateMut.isPending}
                            className="h-7 gap-1.5 rounded-lg px-2.5 text-xs"
                            onClick={() => installUpdateMut.mutate(updateResult)}
                          >
                            {installUpdateMut.isPending ? (
                              <Spinner size="sm" />
                            ) : (
                              <Download className="h-3 w-3" />
                            )}
                            {installUpdateMut.isPending
                              ? updateProgress?.stage === "verifying"
                                ? "Проверка SHA-256…"
                                : updateProgress?.stage === "installing"
                                  ? "Установка…"
                                  : "Скачивание…"
                              : "Скачать и установить"}
                          </Button>
                        )}
                        {updateResult.url && (
                          <Button
                            size="sm"
                            variant={updateResult.asset_url ? "outline" : "default"}
                            className="h-7 gap-1 rounded-lg px-2.5 text-xs"
                            onClick={() => updateResult.url && api.openPath(updateResult.url)}
                          >
                            <ExternalLink className="h-3 w-3" />
                            {updateResult.asset_url ? "Страница релиза" : "Скачать"}
                          </Button>
                        )}
                      </div>
                    </div>
                    {installUpdateMut.isPending && updateProgress && (
                      <div className="space-y-1.5">
                        <div className="flex items-center justify-between text-[11px] text-muted">
                          <span>
                            {updateProgress.stage === "verifying"
                              ? "Проверяю контрольную сумму SHA-256…"
                              : updateProgress.stage === "installing"
                                ? "Распаковываю и запускаю обновление…"
                                : "Загрузка установщика…"}
                          </span>
                          {updateProgress.total_bytes > 0 && (
                            <span className="font-mono tabular-nums">
                              {formatStorageBytes(updateProgress.downloaded_bytes)} из{" "}
                              {formatStorageBytes(updateProgress.total_bytes)}
                            </span>
                          )}
                        </div>
                        <div className="h-1.5 w-full overflow-hidden rounded-full bg-surface-secondary">
                          <div
                            className="h-full rounded-full bg-accent transition-[width] duration-200"
                            style={{
                              width:
                                updateProgress.stage === "installing"
                                  ? "100%"
                                  : updateProgress.stage === "verifying"
                                    ? "94%"
                                    : updateProgress.total_bytes > 0
                                      ? `${Math.min(
                                          92,
                                          Math.round(
                                            (updateProgress.downloaded_bytes /
                                              updateProgress.total_bytes) *
                                              92,
                                          ),
                                        )}%`
                                      : "30%",
                            }}
                          />
                        </div>
                      </div>
                    )}
                    {updateInstallMsg && (
                      <p className="text-emerald-600 dark:text-emerald-400">
                        {updateInstallMsg}
                      </p>
                    )}
                    {updateInstallErr && (
                      <p className="text-destructive">{updateInstallErr}</p>
                    )}
                  </div>
                )}
                <SettingRow
                  label="Библиотека встреч"
                  tip="Поисковый индекс обновляется автоматически и позволяет мгновенно искать по всем расшифровкам."
                >
                  <span className="text-xs text-muted">
                    {bootstrap.stats.total_recordings} встреч в быстром поиске (
                    {bootstrap.stats.indexed_in_ms} мс)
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
                <SettingRow
                  label="Команда meet в терминале (CLI)"
                  hint={
                    cliError
                      ? `Ошибка: ${cliError}`
                      : cliStatusQ.data?.installed_path
                        ? `Доступна: ${cliStatusQ.data.installed_path}`
                        : cliStatusQ.data?.hint ?? "Встроенный CLI для скриптов и агентских скиллов"
                  }
                >
                  <div className="flex items-center gap-2">
                    {cliStatusQ.data?.in_path && (
                      <span className="rounded-lg bg-emerald-500/15 px-2 py-1 text-[11px] font-medium text-emerald-700 dark:text-emerald-400">
                        В PATH
                      </span>
                    )}
                    <Button
                      size="sm"
                      variant={cliStatusQ.data?.in_path ? "outline" : "secondary"}
                      disabled={installCliMut.isPending || !cliStatusQ.data?.bundled_path}
                      className="h-7 gap-1.5 rounded-lg px-2.5 text-xs"
                      onClick={() => installCliMut.mutate()}
                    >
                      {installCliMut.isPending ? (
                        <Spinner size="sm" className="h-3 w-3" />
                      ) : (
                        <Terminal className="h-3 w-3" />
                      )}
                      {cliStatusQ.data?.in_path ? "Обновить ссылку" : "Установить в PATH"}
                    </Button>
                  </div>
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
                      hint="Записи, модели распознавания и кэш плеера"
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
                    {legacyReport && legacyReport.total_bytes > 0 && onOpenLegacyCleanup && (
                      <SettingRow
                        label="Файлы прошлой версии 0.6.x"
                        hint="Старый Python-движок, прежние модели и служебные файлы"
                        tip="Записи, база голосов, настройки и модели Meet 1.0 не затрагиваются. Очистка освобождает место на диске; при откате на 0.6.8 старый движок скачается заново."
                      >
                        <div className="flex items-center gap-2">
                          <span className="rounded-lg bg-surface px-2 py-1 font-mono text-[11px] text-muted">
                            {formatStorageBytes(legacyReport.total_bytes)}
                          </span>
                          <Button
                            size="sm"
                            variant="secondary"
                            className="h-7 gap-1.5 rounded-lg px-2.5 text-xs"
                            onClick={onOpenLegacyCleanup}
                          >
                            <Trash2 className="h-3 w-3" />
                            Очистить…
                          </Button>
                        </div>
                      </SettingRow>
                    )}
                    <SettingRow
                      label="Разрешения и захват"
                      hint="Доступ к микрофону и звуку собеседников"
                    >
                      <div className="flex flex-wrap justify-end gap-1.5 text-[11px]">
                        <span
                          className={`rounded-lg px-2 py-1 font-medium ${
                            diagnosticsQ.data.permissions.microphone === "granted"
                              ? "bg-emerald-500/15 text-emerald-700 dark:text-emerald-400"
                              : "bg-amber-500/15 text-amber-700 dark:text-amber-400"
                          }`}
                        >
                          Микрофон:{" "}
                          {diagnosticsQ.data.permissions.microphone === "granted"
                            ? "разрешён"
                            : "нет доступа"}
                        </span>
                        <Tooltip>
                          <TooltipTrigger asChild>
                            <span
                              className={`rounded-lg px-2 py-1 font-medium ${
                                diagnosticsQ.data.permissions.process_tap_supported ||
                                diagnosticsQ.data.permissions.screen_recording
                                  ? "bg-emerald-500/15 text-emerald-700 dark:text-emerald-400"
                                  : "bg-amber-500/15 text-amber-700 dark:text-amber-400"
                              }`}
                            >
                              Системный звук:{" "}
                              {diagnosticsQ.data.permissions.process_tap_supported ||
                              diagnosticsQ.data.permissions.screen_recording
                                ? "готов"
                                : "нет доступа"}
                            </span>
                          </TooltipTrigger>
                          <TooltipContent side="bottom">
                            {diagnosticsQ.data.permissions.process_tap_supported
                              ? "Используется прямой захват звука (Process Tap)"
                              : diagnosticsQ.data.permissions.screen_recording
                                ? "Используется системный захват (ScreenCaptureKit)"
                                : "Выдайте разрешение на запись аудио в системных настройках"}
                          </TooltipContent>
                        </Tooltip>
                      </div>
                    </SettingRow>
                    <div className="space-y-2 py-3">
                      <div>
                        <div className="text-[13px] font-medium text-foreground">
                          Подключения ИИ
                        </div>
                        <div className="mt-0.5 text-xs text-muted">
                          Найденные сервисы на этом компьютере
                        </div>
                      </div>
                      <div className="flex flex-wrap gap-1.5 text-[11px]">
                        {diagnosticsQ.data.providers.map((p) => (
                          <span
                            key={p.id}
                            className={`rounded-lg px-2 py-1 ${
                              p.available
                                ? "bg-emerald-500/15 font-medium text-emerald-700 dark:text-emerald-400"
                                : "bg-surface text-muted"
                            }`}
                          >
                            {p.name}
                          </span>
                        ))}
                      </div>
                    </div>
                    <SettingRow
                      label="Резервная копия настроек и голосов"
                      hint={
                        backupError
                          ? `Ошибка: ${backupError}`
                          : backupResult
                            ? `Сохранено ${backupResult.files_count} файлов (${formatStorageBytes(backupResult.size_bytes)})`
                            : "Упаковывает config.json (без секретов), словари и всю базу голосов в архив .tar.bz2"
                      }
                    >
                      <div className="flex items-center gap-1.5">
                        {backupResult && (
                          <Button
                            size="sm"
                            variant="outline"
                            className="h-7 gap-1 rounded-lg px-2.5 text-xs"
                            onClick={() => api.openPath(backupResult.path)}
                          >
                            <FolderOpen className="h-3 w-3" />
                            Показать
                          </Button>
                        )}
                        <Button
                          size="sm"
                          variant="secondary"
                          disabled={backupMut.isPending}
                          className="h-7 gap-1.5 rounded-lg px-2.5 text-xs"
                          onClick={() => backupMut.mutate()}
                        >
                          {backupMut.isPending ? (
                            <Spinner size="sm" className="h-3 w-3" />
                          ) : (
                            <Archive className="h-3 w-3" />
                          )}
                          Создать копию
                        </Button>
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
                  label="Показать расширенные параметры"
                  hint="Локальный API, управление памятью и файл настроек"
                  tip="Обычно не требуется: нужно для интеграций с внешними скриптами и тонкой отладки."
                >
                  <Switch
                    checked={settings.developer.enabled}
                    onCheckedChange={(v) => onPatch({ developer: { enabled: v } })}
                  />
                </SettingRow>
                {settings.developer.enabled && (
                  <>
                    <SettingRow
                      label="Локальный HTTP API"
                      hint="Применяется после перезапуска"
                      tip="Открывает доступ к API на 127.0.0.1 только с этого компьютера."
                    >
                      <Switch
                        checked={settings.developer.http_api_enabled}
                        onCheckedChange={(v) =>
                          onPatch({ developer: { http_api_enabled: v } })
                        }
                      />
                    </SettingRow>
                    <SettingRow
                      label="Порт HTTP API"
                      hint="Применяется после перезапуска (по умолчанию 8766)"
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
                      label="Выгрузка моделей из памяти (сек)"
                      hint="Через сколько секунд простоя освобождать память"
                      tip="Укажите 0, чтобы держать модели загруженными для мгновенного старта расшифровки."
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

      <ConfirmDialog
        open={relocateConfirmOpen}
        onOpenChange={setRelocateConfirmOpen}
        title={`Перенести ${relocatePreview?.count ?? 0} выгруженных встреч?`}
        description="Папки встреч в базе знаний будут переименованы и перенесены по текущему шаблону, а ссылки в Meet обновятся."
        confirmLabel="Перенести"
        pending={runRelocateMut.isPending}
        onConfirm={() => runRelocateMut.mutate()}
      />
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
  tip,
  children,
}: {
  title: string;
  tip?: string;
  children: React.ReactNode;
}) {
  return (
    <section className="space-y-2">
      <div className="flex items-center gap-1.5 px-1">
        <h3 className="text-xs font-semibold text-muted">{title}</h3>
        {tip && <InfoTip text={tip} />}
      </div>
      <div className="divide-y divide-separator/60 rounded-2xl border border-border/65 bg-surface-secondary/40 px-4 shadow-2xs">
        {children}
      </div>
    </section>
  );
}

function SettingRow({
  label,
  hint,
  tip,
  children,
}: {
  label: string;
  hint?: string;
  tip?: string;
  children: React.ReactNode;
}) {
  return (
    <div className="flex items-center justify-between gap-4 py-3">
      <div className="min-w-0">
        <div className="flex items-center gap-1.5 text-[13px] font-medium text-foreground">
          <span>{label}</span>
          {tip && <InfoTip text={tip} />}
        </div>
        {hint && <div className="mt-0.5 text-xs text-muted">{hint}</div>}
      </div>
      <div className="shrink-0">{children}</div>
    </div>
  );
}

function FolderSettingRow({
  label,
  hint,
  tip,
  path,
  onPick,
  onOpen,
}: {
  label: string;
  hint?: string;
  tip?: string;
  path: string;
  onPick: () => void;
  onOpen: () => void;
}) {
  return (
    <SettingRow label={label} hint={hint} tip={tip}>
      <div className="flex items-center gap-1.5">
        <Tooltip>
          <TooltipTrigger asChild>
            <span className="max-w-[210px] truncate rounded-lg bg-surface px-2.5 py-1 font-mono text-[11px] text-muted">
              {path}
            </span>
          </TooltipTrigger>
          <TooltipContent side="bottom" className="max-w-[360px] break-all font-mono text-[11px]">
            {path}
          </TooltipContent>
        </Tooltip>
        <Button
          size="sm"
          variant="secondary"
          className="h-7 rounded-lg px-2.5 text-xs"
          onClick={onPick}
        >
          Выбрать…
        </Button>
        <Tooltip>
          <TooltipTrigger asChild>
            <Button
              size="icon-sm"
              variant="ghost"
              aria-label="Открыть папку"
              className="h-7 w-7 rounded-lg text-muted hover:text-foreground"
              onClick={onOpen}
            >
              <FolderOpen className="h-3.5 w-3.5" />
            </Button>
          </TooltipTrigger>
          <TooltipContent side="bottom">Открыть папку</TooltipContent>
        </Tooltip>
      </div>
    </SettingRow>
  );
}
