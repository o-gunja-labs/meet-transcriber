import {
  AlertTriangle,
  ArrowDownToLine,
  AudioLines,
  ListChecks,
  Megaphone,
  Mic,
  RefreshCw,
  Search,
  Settings as SettingsIcon,
  Sparkles,
  Square,
  Users,
} from "lucide-react";
import { api } from "../lib/ipc";
import { useRecordingStore } from "../lib/recordingStore";
import { useUiStore, type AppSection } from "../lib/store";
import { RecordingElapsed } from "./RecordingLiveTelemetry";
import { Button } from "./ui/button";
import { Tooltip, TooltipContent, TooltipTrigger } from "./ui/tooltip";

interface Props {
  isMac: boolean;
  syncing: boolean;
  openTasksCount?: number;
  hasUnreadWhatsNew?: boolean;
  availableUpdateVersion?: string | null;
  onSync: () => void;
  onToggleRecord: () => void;
  onOpenWhatsNew?: () => void;
  onOpenUpdate?: () => void;
}

const TOP_NAV_ITEMS: {
  id: AppSection;
  label: string;
  shortcutMac: string;
  shortcutWin: string;
  icon: typeof AudioLines;
}[] = [
  {
    id: "recordings",
    label: "Записи",
    shortcutMac: "⌘1",
    shortcutWin: "Ctrl+1",
    icon: AudioLines,
  },
  {
    id: "tasks",
    label: "Задачи",
    shortcutMac: "⌘2",
    shortcutWin: "Ctrl+2",
    icon: ListChecks,
  },
  {
    id: "voices",
    label: "Голоса",
    shortcutMac: "⌘3",
    shortcutWin: "Ctrl+3",
    icon: Users,
  },
];

/**
 * Левая рейка разделов (структура 0.6.8 на shadcn/ui):
 * сверху запись, «Записи» и «Голоса», внизу HUD, поиск, синхронизация и «Настройки».
 */
export function AppRail({
  isMac,
  syncing,
  openTasksCount = 0,
  hasUnreadWhatsNew,
  availableUpdateVersion,
  onSync,
  onToggleRecord,
  onOpenWhatsNew,
  onOpenUpdate,
}: Props) {
  const section = useUiStore((s) => s.section);
  const setSection = useUiStore((s) => s.setSection);
  const setCommandPaletteOpen = useUiStore((s) => s.setCommandPaletteOpen);
  const recording = useRecordingStore((s) => s.recording);
  const watcher = useRecordingStore((s) => s.watcher);

  const settingsActive = section === "settings";
  const hasCallDetected = !recording.active && watcher.in_call;
  const recordTooltip = recording.active
    ? "Остановить запись"
    : hasCallDetected
      ? `Обнаружен звонок${watcher.active_app ? ` (${watcher.active_app})` : ""}, нажмите для записи`
      : `Начать запись (${isMac ? "⌘R" : "Ctrl+R"})`;

  return (
    <aside
      data-tauri-drag-region
      className={`flex h-full shrink-0 flex-col items-center justify-between border-r border-separator/70 bg-surface-secondary/55 py-3 select-none ${
        isMac ? "w-[80px]" : "w-[58px]"
      }`}
    >
      <div className={`flex flex-col items-center gap-2 ${isMac ? "pt-8" : "pt-1"}`}>
        <Tooltip>
          <TooltipTrigger asChild>
            <Button
              size="icon"
              variant={recording.active ? "destructive" : "default"}
              aria-label={recording.active ? "Остановить запись" : "Начать запись"}
              className={`meet-glass-cta relative h-9 w-9 rounded-xl ${
                recording.active ? "animate-pulse" : ""
              }`}
              onClick={onToggleRecord}
            >
              {recording.active ? (
                <Square className="h-3.5 w-3.5 fill-current" />
              ) : (
                <Mic className="h-4 w-4" />
              )}
              {hasCallDetected && (
                <span
                  aria-hidden="true"
                  className="absolute -right-0.5 -top-0.5 h-2.5 w-2.5 rounded-full border-2 border-surface bg-emerald-500"
                />
              )}
            </Button>
          </TooltipTrigger>
          <TooltipContent side="right">{recordTooltip}</TooltipContent>
        </Tooltip>

        {recording.active && (
          <RecordingElapsed className="font-mono text-[10px] font-semibold tabular-nums text-rose-500" />
        )}

        <div className="my-1 h-px w-6 bg-separator/70" />

        <nav className="flex flex-col items-center gap-1" aria-label="Разделы">
          {TOP_NAV_ITEMS.map((item) => {
            const Icon = item.icon;
            const active = section === item.id;
            return (
              <Tooltip key={item.id}>
                <TooltipTrigger asChild>
                  <Button
                    size="icon"
                    variant={active ? "secondary" : "ghost"}
                    aria-label={item.label}
                    aria-current={active ? "page" : undefined}
                    className={`relative h-9 w-9 rounded-xl transition-all ${
                      active
                        ? "meet-glass-pill border text-foreground"
                        : "text-muted hover:text-foreground"
                    }`}
                    onClick={() => setSection(item.id)}
                  >
                    <Icon className="h-[18px] w-[18px]" />
                    {item.id === "tasks" && openTasksCount > 0 && (
                      <span
                        aria-hidden="true"
                        className="absolute -right-0.5 -top-0.5 flex h-4 min-w-4 items-center justify-center rounded-full bg-accent px-1 text-[9px] font-bold leading-none text-white"
                      >
                        {openTasksCount > 99 ? "99+" : openTasksCount}
                      </span>
                    )}
                  </Button>
                </TooltipTrigger>
                <TooltipContent side="right">
                  {item.label} ({isMac ? item.shortcutMac : item.shortcutWin})
                </TooltipContent>
              </Tooltip>
            );
          })}
        </nav>
      </div>

      <div className="flex flex-col items-center gap-1">
        {recording.active && recording.warnings.length > 0 && (
          <Tooltip>
            <TooltipTrigger asChild>
              <Button
                size="icon"
                variant="ghost"
                aria-label="Предупреждения записи"
                className="h-9 w-9 rounded-xl text-amber-500 hover:bg-amber-500/10 hover:text-amber-600 dark:hover:text-amber-400"
                onClick={() => setSection("settings")}
              >
                <AlertTriangle className="h-[17px] w-[17px]" />
              </Button>
            </TooltipTrigger>
            <TooltipContent side="right" className="max-w-xs space-y-1">
              {recording.warnings.map((w, i) => (
                <div key={i}>{w}</div>
              ))}
            </TooltipContent>
          </Tooltip>
        )}

        <Tooltip>
          <TooltipTrigger asChild>
            <Button
              size="icon"
              variant="ghost"
              aria-label="Плавающий ассистент (HUD)"
              className="h-9 w-9 rounded-xl text-muted hover:text-accent"
              onClick={() => api.openLiveHud().catch(() => {})}
            >
              <Sparkles className="h-[17px] w-[17px]" />
            </Button>
          </TooltipTrigger>
          <TooltipContent side="right">Плавающий ассистент (HUD)</TooltipContent>
        </Tooltip>

        <Tooltip>
          <TooltipTrigger asChild>
            <Button
              size="icon"
              variant="ghost"
              aria-label="Палитра команд"
              className="h-9 w-9 rounded-xl text-muted hover:text-foreground"
              onClick={() => setCommandPaletteOpen(true)}
            >
              <Search className="h-[17px] w-[17px]" />
            </Button>
          </TooltipTrigger>
          <TooltipContent side="right">
            Палитра команд ({isMac ? "⌘K" : "Ctrl+K"})
          </TooltipContent>
        </Tooltip>

        <Tooltip>
          <TooltipTrigger asChild>
            <Button
              size="icon"
              variant="ghost"
              aria-label="Синхронизировать библиотеку"
              className="h-9 w-9 rounded-xl text-muted hover:text-foreground"
              onClick={onSync}
            >
              <RefreshCw
                className={`h-[16px] w-[16px] ${syncing ? "animate-spin text-accent" : ""}`}
              />
            </Button>
          </TooltipTrigger>
          <TooltipContent side="right">Обновить список встреч</TooltipContent>
        </Tooltip>

        <div className="my-1 h-px w-6 bg-separator/70" />

        {availableUpdateVersion && onOpenUpdate && (
          <Tooltip>
            <TooltipTrigger asChild>
              <Button
                size="icon"
                variant="ghost"
                aria-label={`Доступно обновление Meet ${availableUpdateVersion}`}
                className="group relative h-9 w-9 rounded-xl text-emerald-600 hover:bg-emerald-500/12 hover:text-emerald-500 dark:text-emerald-400"
                onClick={onOpenUpdate}
              >
                <ArrowDownToLine className="h-[17px] w-[17px] transition-transform duration-150 group-hover:translate-y-0.5" />
                <span
                  aria-hidden="true"
                  className="absolute right-1.5 top-1.5 h-2 w-2 rounded-full bg-emerald-500 ring-2 ring-surface"
                />
              </Button>
            </TooltipTrigger>
            <TooltipContent side="right">
              Доступен Meet {availableUpdateVersion} — открыть установку
            </TooltipContent>
          </Tooltip>
        )}

        {onOpenWhatsNew && (
          <Tooltip>
            <TooltipTrigger asChild>
              <Button
                size="icon"
                variant="ghost"
                aria-label="Что нового"
                className="group relative h-9 w-9 rounded-xl text-muted hover:text-foreground"
                onClick={onOpenWhatsNew}
              >
                <Megaphone className="h-[17px] w-[17px] transition-transform duration-150 group-hover:scale-110" />
                {hasUnreadWhatsNew && (
                  <span
                    aria-hidden="true"
                    className="absolute right-1.5 top-1.5 h-2 w-2 rounded-full bg-accent ring-2 ring-surface"
                  />
                )}
              </Button>
            </TooltipTrigger>
            <TooltipContent side="right">Что нового в Meet 1.0</TooltipContent>
          </Tooltip>
        )}

        <Tooltip>
          <TooltipTrigger asChild>
            <Button
              size="icon"
              variant={settingsActive ? "secondary" : "ghost"}
              aria-label="Настройки"
              aria-current={settingsActive ? "page" : undefined}
              className={`h-9 w-9 rounded-xl transition-all ${
                settingsActive
                  ? "meet-glass-pill border text-foreground"
                  : "text-muted hover:text-foreground"
              }`}
              onClick={() => setSection("settings")}
            >
              <SettingsIcon className="h-[18px] w-[18px]" />
            </Button>
          </TooltipTrigger>
          <TooltipContent side="right">
            Настройки ({isMac ? "⌘," : "Ctrl+,"})
          </TooltipContent>
        </Tooltip>
      </div>
    </aside>
  );
}
