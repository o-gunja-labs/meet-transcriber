import { useEffect, useMemo, useRef, useState } from "react";
import { Kbd } from "./ui/kbd";
import { useQuery } from "@tanstack/react-query";
import {
  FileText,
  Home,
  Mic,
  Moon,
  RefreshCw,
  Search,
  Settings as SettingsIcon,
  ShieldCheck,
  Sparkles,
  Square,
  Sun,
  Users,
} from "lucide-react";
import { api } from "../lib/ipc";
import { formatDateTime, formatShortDuration } from "../lib/format";
import { useRecordingStore } from "../lib/recordingStore";
import { useUiStore } from "../lib/store";
import { SafeSnippet } from "./SafeSnippet";

interface Props {
  onToggleTheme: () => void;
  onSync: () => void;
  onOpenTerms?: () => void;
  onOpenWhatsNew?: () => void;
  onToggleRecord: () => void;
  onStartRecord?: (withAssistant: boolean) => void;
  isDark: boolean;
  isMac?: boolean;
}

export function CommandPalette({
  onToggleTheme,
  onSync,
  onOpenTerms,
  onOpenWhatsNew,
  onToggleRecord,
  onStartRecord,
  isDark,
  isMac = true,
}: Props) {
  const open = useUiStore((s) => s.commandPaletteOpen);
  const setOpen = useUiStore((s) => s.setCommandPaletteOpen);
  const setSection = useUiStore((s) => s.setSection);
  const selectedId = useUiStore((s) => s.selectedId);
  const selectRecording = useUiStore((s) => s.selectRecording);
  const isRecording = useRecordingStore((s) => s.recording.active);

  const [query, setQuery] = useState("");
  const [debouncedQuery, setDebouncedQuery] = useState("");
  const [cursor, setCursor] = useState(0);
  const inputRef = useRef<HTMLInputElement>(null);
  const itemRefs = useRef<(HTMLButtonElement | null)[]>([]);

  useEffect(() => {
    const t = window.setTimeout(() => setDebouncedQuery(query), 140);
    return () => window.clearTimeout(t);
  }, [query]);

  const { data: hits = [] } = useQuery({
    queryKey: ["cmd-search", debouncedQuery],
    queryFn: () =>
      api.listRecordings({
        q: debouncedQuery.trim() || null,
        limit: 8,
      }),
    enabled: open,
    staleTime: 10_000,
  });

  const mod = isMac ? "⌘" : "Ctrl+";

  const actions = useMemo(
    () => [
      ...(isRecording
        ? [
            {
              id: "act-record",
              label: "Остановить текущую запись",
              shortcut: `${mod}R`,
              icon: Square,
              run: onToggleRecord,
            },
          ]
        : [
            {
              id: "act-record-assist",
              label: "Начать запись с ассистентом",
              shortcut: `${mod}R`,
              icon: Sparkles,
              run: () => (onStartRecord ? onStartRecord(true) : onToggleRecord()),
            },
            {
              id: "act-record-plain",
              label: "Начать запись без ассистента",
              shortcut: null,
              icon: Mic,
              run: () => (onStartRecord ? onStartRecord(false) : onToggleRecord()),
            },
          ]),
      ...(selectedId
        ? [
            {
              id: "act-home",
              label: "Перейти на главную встреч",
              shortcut: `${mod}1`,
              icon: Home,
              run: () => {
                setSection("recordings");
                selectRecording(null);
              },
            },
          ]
        : []),
      {
        id: "act-hud",
        label: "Открыть плавающий ассистент (HUD)",
        shortcut: null,
        icon: Sparkles,
        run: () => {
          api.openLiveHud().catch(() => {});
        },
      },
      {
        id: "act-voices",
        label: "Открыть базу голосов",
        shortcut: `${mod}2`,
        icon: Users,
        run: () => setSection("voices"),
      },
      {
        id: "act-settings",
        label: "Открыть настройки",
        shortcut: `${mod},`,
        icon: SettingsIcon,
        run: () => setSection("settings"),
      },
      {
        id: "act-theme",
        label: isDark ? "Переключить на светлую тему" : "Переключить на тёмную тему",
        shortcut: null,
        icon: isDark ? Sun : Moon,
        run: onToggleTheme,
      },
      {
        id: "act-sync",
        label: "Обновить список встреч",
        shortcut: null,
        icon: RefreshCw,
        run: onSync,
      },
      ...(onOpenWhatsNew
        ? [
            {
              id: "act-whats-new",
              label: "Что нового в Meet 1.0",
              shortcut: null,
              icon: Sparkles,
              run: onOpenWhatsNew,
            },
          ]
        : []),
      ...(onOpenTerms
        ? [
            {
              id: "act-terms",
              label: "Условия использования и приватность",
              shortcut: null,
              icon: ShieldCheck,
              run: onOpenTerms,
            },
          ]
        : []),
    ],
    [
      isDark,
      isRecording,
      mod,
      onOpenTerms,
      onOpenWhatsNew,
      onStartRecord,
      onSync,
      onToggleRecord,
      onToggleTheme,
      selectRecording,
      selectedId,
      setSection,
    ],
  );

  const filteredActions = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return actions;
    return actions.filter((a) => a.label.toLowerCase().includes(q));
  }, [actions, query]);

  const totalItems = hits.length + filteredActions.length;

  useEffect(() => {
    if (open) {
      setQuery("");
      setCursor(0);
      requestAnimationFrame(() => inputRef.current?.focus());
    }
  }, [open]);

  useEffect(() => {
    setCursor(0);
  }, [query]);

  useEffect(() => {
    if (!open) return;
    itemRefs.current[cursor]?.scrollIntoView({ block: "nearest" });
  }, [cursor, open]);

  if (!open) return null;

  const executeAt = (idx: number) => {
    if (idx < hits.length) {
      const rec = hits[idx];
      setSection("recordings");
      selectRecording(rec.id);
      setOpen(false);
    } else {
      const act = filteredActions[idx - hits.length];
      if (act) {
        act.run();
        setOpen(false);
      }
    }
  };

  return (
    <div
      className="meet-fade-in fixed inset-0 z-50 flex items-start justify-center bg-black/45 pt-[14vh] backdrop-blur-xs"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) setOpen(false);
      }}
    >
      <div
        role="dialog"
        aria-modal="true"
        aria-label="Палитра команд"
        className="meet-popover meet-glass-panel w-full max-w-xl overflow-hidden rounded-2xl border"
      >
        <div className="flex items-center gap-3 border-b border-separator/80 px-4 py-3">
          <Search className="h-4 w-4 shrink-0 text-muted" />
          <input
            ref={inputRef}
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Escape") {
                e.preventDefault();
                setOpen(false);
              } else if (e.key === "ArrowDown") {
                e.preventDefault();
                setCursor((c) => (totalItems > 0 ? (c + 1) % totalItems : 0));
              } else if (e.key === "ArrowUp") {
                e.preventDefault();
                setCursor((c) =>
                  totalItems > 0 ? (c - 1 + totalItems) % totalItems : 0,
                );
              } else if (e.key === "Enter" && totalItems > 0) {
                e.preventDefault();
                executeAt(cursor);
              }
            }}
            placeholder="Найти встречу, слово из расшифровки или команду…"
            className="w-full bg-transparent text-sm text-foreground outline-none placeholder:text-muted"
          />
          <Kbd className="shrink-0 text-[11px]">Esc</Kbd>
        </div>

        <div className="max-h-[55vh] overflow-y-auto p-2">
          {hits.length > 0 && (
            <div className="mb-2">
              <div className="px-2.5 py-1 text-[11px] font-medium text-muted">
                Встречи
              </div>
              {hits.map((rec, idx) => {
                const active = cursor === idx;
                return (
                  <button
                    key={rec.id}
                    ref={(el) => {
                      itemRefs.current[idx] = el;
                    }}
                    type="button"
                    onMouseEnter={() => setCursor(idx)}
                    onClick={() => executeAt(idx)}
                    className={`flex w-full items-start gap-2.5 rounded-xl px-2.5 py-2 text-left transition-colors ${
                      active ? "bg-surface-secondary text-foreground" : "text-foreground/90"
                    }`}
                  >
                    <FileText className="mt-0.5 h-4 w-4 shrink-0 text-muted" />
                    <div className="min-w-0 flex-1">
                      <div className="flex items-center justify-between gap-2">
                        <span className="truncate text-sm font-medium">
                          {rec.title}
                        </span>
                        <span className="shrink-0 text-xs text-muted">
                          {formatDateTime(rec.started_at)}
                        </span>
                      </div>
                      {rec.snippet ? (
                        <p className="mt-0.5 line-clamp-1 text-xs text-muted">
                          <SafeSnippet snippet={rec.snippet} />
                        </p>
                      ) : (
                        <p className="mt-0.5 text-xs text-muted">
                          {formatShortDuration(rec.duration_s)}
                          {rec.speakers.length > 0
                            ? `, ${rec.speakers.slice(0, 3).join(", ")}`
                            : ""}
                        </p>
                      )}
                    </div>
                  </button>
                );
              })}
            </div>
          )}

          {filteredActions.length > 0 && (
            <div>
              <div className="px-2.5 py-1 text-[11px] font-medium text-muted">
                Действия
              </div>
              {filteredActions.map((act, i) => {
                const idx = hits.length + i;
                const Icon = act.icon;
                const active = cursor === idx;
                return (
                  <button
                    key={act.id}
                    ref={(el) => {
                      itemRefs.current[idx] = el;
                    }}
                    type="button"
                    onMouseEnter={() => setCursor(idx)}
                    onClick={() => executeAt(idx)}
                    className={`flex w-full items-center justify-between gap-2.5 rounded-xl px-2.5 py-2 text-left text-sm transition-colors ${
                      active ? "bg-surface-secondary text-foreground" : "text-foreground/90"
                    }`}
                  >
                    <span className="flex min-w-0 items-center gap-2.5">
                      <Icon className="h-4 w-4 shrink-0 text-muted" />
                      <span className="truncate">{act.label}</span>
                    </span>
                    {act.shortcut && (
                      <Kbd className="shrink-0 text-[10px]">{act.shortcut}</Kbd>
                    )}
                  </button>
                );
              })}
            </div>
          )}

          {totalItems === 0 && (
            <div className="py-10 text-center text-sm text-muted">
              Ничего не нашлось по запросу «{query}»
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
