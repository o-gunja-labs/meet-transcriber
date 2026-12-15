import { Button, Tooltip } from "@heroui/react";
import {
  FileText,
  Mic,
  RefreshCw,
  Search,
  Settings as SettingsIcon,
  Square,
  Users,
} from "lucide-react";
import { formatDuration } from "../lib/format";
import { useRecordingStore } from "../lib/recordingStore";
import { useUiStore, type AppSection } from "../lib/store";

interface Props {
  isMac: boolean;
  syncing: boolean;
  onSync: () => void;
  onToggleRecord: () => void;
}

const NAV_ITEMS: {
  id: AppSection;
  label: string;
  shortcutMac: string;
  shortcutWin: string;
  icon: typeof FileText;
}[] = [
  {
    id: "recordings",
    label: "Записи",
    shortcutMac: "⌘1",
    shortcutWin: "Ctrl+1",
    icon: FileText,
  },
  {
    id: "voices",
    label: "Голоса",
    shortcutMac: "⌘2",
    shortcutWin: "Ctrl+2",
    icon: Users,
  },
  {
    id: "settings",
    label: "Настройки",
    shortcutMac: "⌘,",
    shortcutWin: "Ctrl+,",
    icon: SettingsIcon,
  },
];

export function AppRail({ isMac, syncing, onSync, onToggleRecord }: Props) {
  const section = useUiStore((s) => s.section);
  const setSection = useUiStore((s) => s.setSection);
  const setCommandPaletteOpen = useUiStore((s) => s.setCommandPaletteOpen);
  const recording = useRecordingStore((s) => s.recording);

  return (
    <aside
      data-tauri-drag-region
      className="flex h-full w-14 shrink-0 flex-col items-center justify-between border-r border-separator/70 bg-surface-secondary/60 py-3 select-none"
    >
      <div className={`flex flex-col items-center gap-2 ${isMac ? "pt-7" : "pt-1"}`}>
        <Tooltip delay={300}>
          <Button
            isIconOnly
            size="sm"
            variant={recording.active ? "danger" : "primary"}
            aria-label={recording.active ? "Остановить запись" : "Начать запись"}
            className={`relative h-9 w-9 rounded-xl shadow-sm ${
              recording.active ? "animate-pulse" : ""
            }`}
            onPress={onToggleRecord}
          >
            {recording.active ? (
              <Square className="h-3.5 w-3.5 fill-current" />
            ) : (
              <Mic className="h-4 w-4" />
            )}
          </Button>
          <Tooltip.Content placement="right">
            {recording.active
              ? `Остановить запись (${formatDuration(recording.elapsed_s)})`
              : `Начать запись (${isMac ? "⌘R" : "Ctrl+R"})`}
          </Tooltip.Content>
        </Tooltip>

        {recording.active && (
          <span className="font-mono text-[10px] font-semibold tabular-nums text-rose-500">
            {formatDuration(recording.elapsed_s)}
          </span>
        )}

        <div className="my-1 h-px w-6 bg-separator/70" />

        <nav className="flex flex-col items-center gap-1" aria-label="Разделы">
          {NAV_ITEMS.map((item) => {
            const Icon = item.icon;
            const active = section === item.id;
            return (
              <Tooltip key={item.id} delay={300}>
                <Button
                  isIconOnly
                  size="sm"
                  variant={active ? "secondary" : "ghost"}
                  aria-label={item.label}
                  aria-current={active ? "page" : undefined}
                  className={`h-9 w-9 rounded-xl transition-colors ${
                    active ? "bg-surface text-foreground shadow-xs" : "text-muted hover:text-foreground"
                  }`}
                  onPress={() => setSection(item.id)}
                >
                  <Icon className="h-[18px] w-[18px]" />
                </Button>
                <Tooltip.Content placement="right">
                  {item.label} ({isMac ? item.shortcutMac : item.shortcutWin})
                </Tooltip.Content>
              </Tooltip>
            );
          })}
        </nav>
      </div>

      <div className="flex flex-col items-center gap-1">
        <Tooltip delay={300}>
          <Button
            isIconOnly
            size="sm"
            variant="ghost"
            aria-label="Палитра команд"
            className="h-9 w-9 rounded-xl text-muted hover:text-foreground"
            onPress={() => setCommandPaletteOpen(true)}
          >
            <Search className="h-[17px] w-[17px]" />
          </Button>
          <Tooltip.Content placement="right">
            Палитра команд ({isMac ? "⌘K" : "Ctrl+K"})
          </Tooltip.Content>
        </Tooltip>

        <Tooltip delay={300}>
          <Button
            isIconOnly
            size="sm"
            variant="ghost"
            aria-label="Синхронизировать библиотеку"
            className="h-9 w-9 rounded-xl text-muted hover:text-foreground"
            onPress={onSync}
          >
            <RefreshCw className={`h-[16px] w-[16px] ${syncing ? "animate-spin text-accent" : ""}`} />
          </Button>
          <Tooltip.Content placement="right">
            Обновить индекс библиотеки
          </Tooltip.Content>
        </Tooltip>
      </div>
    </aside>
  );
}
