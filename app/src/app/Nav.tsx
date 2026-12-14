import { Kbd } from "@heroui/react";
import { AudioLines, Settings, Users, type LucideIcon } from "lucide-react";
import type { ReactNode } from "react";
import { IS_MAC } from "../lib/platform";
import { Button } from "../ui/Button";
import { Icon } from "../ui/Icon";
import { MeetMark } from "../ui/MeetMark";
import { Tip } from "../ui/Tip";
import "./rail.css";

export type Section = "recordings" | "voices" | "settings";

const LABEL: Record<Section, string> = { recordings: "Записи", voices: "Голоса", settings: "Настройки" };
const SHORTCUT: Record<Section, string> = { recordings: "1", voices: "2", settings: "," };
const ICON: Record<Section, LucideIcon> = { recordings: AudioLines, voices: Users, settings: Settings };

/**
 * Рейка разделов (60 px): знак Meet, под ним — кнопка записи (`record`,
 * app/RecordingBadge), разделы «Записи» и «Голоса» кнопками-значками,
 * внизу — предупреждения записи (`alerts`) и «Настройки». В подсказках справа —
 * название и горячая клавиша на HeroUI `<Kbd>` (`⌘1`/`⌘2`/`⌘,` на macOS).
 */
export function Nav({ section, onSelect, record, alerts }: {
  section: Section;
  onSelect: (s: Section) => void;
  record?: ReactNode;
  alerts?: ReactNode;
}) {
  const item = (id: Section) => {
    const current = id === section;
    const tip = (
      <span className="rail__tip">
        <span>{LABEL[id]}</span>
        <Kbd>
          <Kbd.Abbr keyValue={IS_MAC ? "command" : "ctrl"} />
          <Kbd.Content>{SHORTCUT[id]}</Kbd.Content>
        </Kbd>
      </span>
    );
    return (
      // Подсказка справа повторяет имя кнопки — диктору описанием не нужна.
      <Tip content={tip} side="right" describe={false}>
        <Button variant={current ? "deep" : "ghost"} size="lg" className="btn--icon rail__item"
          aria-label={LABEL[id]} aria-current={current ? "page" : undefined} onClick={() => onSelect(id)}>
          <Icon as={ICON[id]} />
        </Button>
      </Tip>
    );
  };
  return (
    <nav className="rail" aria-label="Разделы" data-tauri-drag-region>
      <div className="rail__mark" aria-hidden="true"><MeetMark size={24} /></div>
      {record}
      <div className="rail__sep" aria-hidden="true" />
      {item("recordings")}
      {item("voices")}
      <div className="rail__foot">
        {alerts}
        {item("settings")}
      </div>
    </nav>
  );
}
