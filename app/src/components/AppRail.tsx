import {
  AudioLines,
  Mic,
  RefreshCw,
  Search,
  Settings as SettingsIcon,
  Sparkles,
  Square,
  Users,
} from "lucide-react";
import { formatDuration } from "../lib/format";
import { api } from "../lib/ipc";
import { useRecordingStore } from "../lib/recordingStore";
import { useUiStore, type AppSection } from "../lib/store";
import { Button } from "./ui/button";
import { Tooltip, TooltipContent, TooltipTrigger } from "./ui/tooltip";

interface Props {
  isMac: boolean;
  syncing: boolean;
  onSync: () => void;
  onToggleRecord: () => void;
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
    id: "voices",
    label: "Голоса",
    shortcutMac: "⌘2",
    shortcutWin: "Ctrl+2",
    icon: Users,
  },
];

/**
 * Левая рейка разделов (структура 0.6.8 на shadcn/ui):
 * сверху запись, «Записи» и «Голоса», внизу HUD, поиск, синхронизация и «Настройки».
 */
export function AppRail({ isMac, syncing, onSync, onToggleRecord }: Props) {
  const section = useUiStore((s) => s.section);
  const setSection = useUiStore((s) => s.setSection);
  const setCommandPaletteOpen = useUiStore((s) => s.setCommandPaletteOpen);
  const recording = useRecordingStore((s) => s.recording);

  const settingsActive = section === "settings";

  return (
    <aside
      data-tauri-drag-region
      className="flex h-full w-[58px] shrink-0 flex-col items-center justify-between border-r border-separator/70 bg-surface-secondary/55 py-3 select-none"
    >
      <div className={`flex flex-col items-center gap-2 ${isMac ? "pt-7" : "pt-1"}`}>
        <Tooltip>
          <TooltipTrigger asChild>
            <Button
              size="icon"
              variant={recording.active ? "destructive" : "default"}
              aria-label={recording.active ? "Остановить запись" : "Начать запись"}
              className={`relative h-9 w-9 rounded-xl shadow-xs ${
                recording.active ? "animate-pulse" : ""
              }`}
              onClick={onToggleRecord}
            >
              {recording.active ? (
                <Square className="h-3.5 w-3.5 fill-current" />
              ) : (
                <Mic className="h-4 w-4" />
              )}
            </Button>
          </TooltipTrigger>
          <TooltipContent side="right">
            {recording.active
              ? `Остановить запись (${formatDuration(recording.elapsed_s)})`
              : `Начать запись (${isMac ? "⌘R" : "Ctrl+R"})`}
          </TooltipContent>
        </Tooltip>

        {recording.active && (
          <span className="font-mono text-[10px] font-semibold tabular-nums text-rose-500">
            {formatDuration(recording.elapsed_s)}
          </span>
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
                    className={`h-9 w-9 rounded-xl transition-colors ${
                      active
                        ? "border border-border/70 bg-surface text-foreground shadow-2xs"
                        : "text-muted hover:text-foreground"
                    }`}
                    onClick={() => setSection(item.id)}
                  >
                    <Icon className="h-[18px] w-[18px]" />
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
          <TooltipContent side="right">Обновить индекс библиотеки</TooltipContent>
        </Tooltip>

        <div className="my-1 h-px w-6 bg-separator/70" />

        <Tooltip>
          <TooltipTrigger asChild>
            <Button
              size="icon"
              variant={settingsActive ? "secondary" : "ghost"}
              aria-label="Настройки"
              aria-current={settingsActive ? "page" : undefined}
              className={`h-9 w-9 rounded-xl transition-colors ${
                settingsActive
                  ? "border border-border/70 bg-surface text-foreground shadow-2xs"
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
