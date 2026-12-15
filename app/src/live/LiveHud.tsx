import { useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import {
  Bot,
  Maximize2,
  Mic,
  Minimize2,
  PanelRight,
  Send,
  SlidersHorizontal,
  Sparkles,
  Square,
  Trash2,
  X,
} from "lucide-react";
import { MarkdownView } from "../components/MarkdownView";
import { Button } from "../components/ui/button";
import { Spinner } from "../components/ui/spinner";
import { formatDuration, speakerBadgeClass } from "../lib/format";
import { api } from "../lib/ipc";
import type { ChatEntry, LiveSegment, RecordingSnapshot, Settings } from "../lib/types";

const SLASH_PRESETS: Record<string, string> = {
  "/summary": "Кратко подведи промежуточные итоги того, что уже обсудили.",
  "/tasks": "Выпиши все задачи и договорённости, которые прозвучали на этом созвоне.",
  "/decisions": "Какие решения уже приняты на этом звонке?",
  "/risks": "Какие риски или открытые вопросы сейчас звучат?",
};

const QUICK_CHIPS = [
  { label: "Суть сейчас", prompt: SLASH_PRESETS["/summary"] },
  { label: "Задачи", prompt: SLASH_PRESETS["/tasks"] },
  { label: "Решения", prompt: SLASH_PRESETS["/decisions"] },
  { label: "Что уточнить?", prompt: "Какой важный вопрос стоит задать прямо сейчас?" },
];

export function LiveHud() {
  const [settings, setSettings] = useState<Settings | null>(null);
  const [rec, setRec] = useState<RecordingSnapshot | null>(null);
  const [segments, setSegments] = useState<LiveSegment[]>([]);
  const [chat, setChat] = useState<ChatEntry[]>([]);
  const [mode, setMode] = useState<"pill" | "chat" | "wide">("chat");
  const [prefsOpen, setPrefsOpen] = useState(false);
  const [input, setInput] = useState("");
  const [thinking, setThinking] = useState(false);
  const [err, setErr] = useState<string | null>(null);

  const chatEndRef = useRef<HTMLDivElement>(null);
  const feedEndRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const applyTheme = (s: Settings) => {
      const sysDark = window.matchMedia("(prefers-color-scheme: dark)").matches;
      const isDark = s.ui.theme === "dark" || (s.ui.theme === "system" && sysDark);
      document.documentElement.dataset.theme = isDark ? "dark" : "light";
      document.documentElement.classList.toggle("dark", isDark);
      document.documentElement.dataset.aurora = s.ui.aurora;
    };

    api.getSettings().then((s) => {
      setSettings(s);
      applyTheme(s);
    }).catch(() => {});
    api.getRecordingStatus().then(setRec).catch(() => {});
    api.getLiveSegments().then(setSegments).catch(() => {});
    api.getLiveChat().then(setChat).catch(() => {});

    const unsubs: (() => void)[] = [];
    let cancelled = false;
    (async () => {
      try {
        const u1 = await listen<RecordingSnapshot>("recording:state", (e) => setRec(e.payload));
        const u2 = await listen<RecordingSnapshot>("recording:levels", (e) => setRec(e.payload));
        const u3 = await listen<LiveSegment>("live:segment", (e) => {
          setSegments((prev) => [...prev, e.payload]);
        });
        const u4 = await listen("live:reset", () => {
          setSegments([]);
          setChat([]);
        });
        const u5 = await listen("live:chat_updated", () => {
          api.getLiveChat().then(setChat).catch(() => {});
        });
        const u6 = await listen<Settings>("settings:updated", (e) => {
          setSettings(e.payload);
          applyTheme(e.payload);
        });
        if (cancelled) {
          u1(); u2(); u3(); u4(); u5(); u6();
        } else {
          unsubs.push(u1, u2, u3, u4, u5, u6);
        }
      } catch {
        // вне Tauri
      }
    })();

    return () => {
      cancelled = true;
      unsubs.forEach((f) => f());
    };
  }, []);

  useEffect(() => {
    chatEndRef.current?.scrollIntoView({ behavior: "smooth" });
  }, [chat.length, thinking]);

  useEffect(() => {
    feedEndRef.current?.scrollIntoView({ behavior: "smooth" });
  }, [segments.length]);

  const switchMode = async (next: "pill" | "chat" | "wide") => {
    setMode(next);
    await api.setHudMode(next).catch(() => {});
  };

  const patchSettings = async (patch: Record<string, unknown>) => {
    const updated = await api.patchSettings(patch).catch(() => null);
    if (updated) setSettings(updated);
  };

  const send = async (override?: string) => {
    const raw = (override ?? input).trim();
    if (!raw || thinking) return;
    if (raw === "/clear") {
      setInput("");
      await api.clearLiveChat().catch(() => {});
      setChat([]);
      return;
    }
    const prompt = SLASH_PRESETS[raw.toLowerCase()] ?? raw;
    setInput("");
    setErr(null);
    setThinking(true);
    try {
      await api.askLiveAssistant(prompt);
      const latest = await api.getLiveChat();
      setChat(latest);
    } catch (e) {
      setErr(String(e));
    } finally {
      setThinking(false);
    }
  };

  const isRecording = Boolean(rec?.active);
  const lastSeg = segments[segments.length - 1];

  // Компактный режим пилюли (1 строка поверх звонка)
  if (mode === "pill") {
    return (
      <div
        data-tauri-drag-region
        className="flex h-full w-full items-center justify-between gap-2 rounded-2xl border border-border/80 bg-surface/95 px-3 select-none"
      >
        <div className="flex min-w-0 flex-1 items-center gap-2">
          <span
            className={`h-2.5 w-2.5 shrink-0 rounded-full ${
              isRecording ? "animate-pulse bg-rose-500" : "bg-muted/40"
            }`}
          />
          <span className="shrink-0 font-mono text-xs font-semibold tabular-nums">
            {isRecording ? formatDuration(rec?.elapsed_s ?? 0) : "Meet HUD"}
          </span>
          <span className="truncate text-xs text-muted">
            {thinking
              ? "Думает…"
              : lastSeg
                ? lastSeg.text
                : isRecording
                  ? "Слушает звонок…"
                  : "Готов к встрече"}
          </span>
        </div>
        <div className="flex shrink-0 items-center gap-1">
          <Button
            size="icon-sm"
            variant="ghost"
            aria-label="Развернуть ассистента"
            onClick={() => switchMode("chat")}
          >
            <Maximize2 className="h-3.5 w-3.5" />
          </Button>
          {isRecording && (
            <Button
              size="icon-sm"
              variant="destructive"
              aria-label="Остановить запись"
              onClick={() => api.stopRecording(false).catch(() => {})}
            >
              <Square className="h-3 w-3 fill-current" />
            </Button>
          )}
        </div>
      </div>
    );
  }

  return (
    <div className="flex h-full w-full flex-col overflow-hidden rounded-2xl border border-border/80 bg-background text-foreground">
      {/* Шапка HUD */}
      <header
        data-tauri-drag-region
        className="flex shrink-0 items-center justify-between gap-2 border-b border-separator/70 bg-surface-secondary/60 px-3.5 py-2.5 select-none"
      >
        <div className="flex min-w-0 items-center gap-2">
          <span
            className={`h-2.5 w-2.5 shrink-0 rounded-full ${
              isRecording ? "animate-pulse bg-rose-500" : "bg-emerald-500"
            }`}
          />
          <span className="text-xs font-semibold">
            {isRecording ? formatDuration(rec?.elapsed_s ?? 0) : "Живой ассистент"}
          </span>
          <span className="rounded-md bg-surface px-1.5 py-0.5 text-[10px] text-muted">
            {thinking
              ? "Думает…"
              : isRecording
                ? rec?.temporary
                  ? "Без сохранения"
                  : "Слушает"
                : "Ожидание"}
          </span>
        </div>

        <div className="flex items-center gap-1">
          {!isRecording ? (
            <Button
              size="sm"
              variant="default"
              className="h-7 px-2.5 text-[11px]"
              onClick={() => api.startRecording(null, false).catch((e) => setErr(String(e)))}
            >
              <Mic className="h-3 w-3" />
              Записать
            </Button>
          ) : (
            <Button
              size="sm"
              variant="destructive"
              className="h-7 px-2.5 text-[11px]"
              onClick={() => api.stopRecording(false).catch((e) => setErr(String(e)))}
            >
              <Square className="h-2.5 w-2.5 fill-current" />
              Стоп
            </Button>
          )}

          <Button
            size="icon-sm"
            variant={mode === "wide" ? "secondary" : "ghost"}
            aria-label="Показать или скрыть живую расшифровку"
            title="Колонка живой расшифровки"
            onClick={() => switchMode(mode === "wide" ? "chat" : "wide")}
          >
            <PanelRight className="h-3.5 w-3.5" />
          </Button>
          <Button
            size="icon-sm"
            variant={prefsOpen ? "secondary" : "ghost"}
            aria-label="Параметры сессии"
            title="Профиль и автономия"
            onClick={() => setPrefsOpen((v) => !v)}
          >
            <SlidersHorizontal className="h-3.5 w-3.5" />
          </Button>
          <Button
            size="icon-sm"
            variant="ghost"
            aria-label="Свернуть в пилюлю"
            title="Свернуть в пилюлю"
            onClick={() => switchMode("pill")}
          >
            <Minimize2 className="h-3.5 w-3.5" />
          </Button>
          <Button
            size="icon-sm"
            variant="ghost"
            aria-label="Закрыть HUD"
            onClick={() => api.closeLiveHud()}
          >
            <X className="h-3.5 w-3.5" />
          </Button>
        </div>
      </header>

      {/* Компактный поповер настроек сессии (вместо тяжёлого SessionBar) */}
      {prefsOpen && settings && (
        <div className="flex flex-wrap items-center justify-between gap-2 border-b border-separator/70 bg-surface px-3.5 py-2 text-xs">
          <div className="flex items-center gap-1.5">
            <span className="text-[11px] text-muted">Профиль:</span>
            {(
              [
                ["work", "Рабочая"],
                ["personal", "Личная"],
              ] as const
            ).map(([id, label]) => (
              <button
                key={id}
                type="button"
                onClick={() => patchSettings({ assist: { profile: id } })}
                className={`rounded-md px-2 py-0.5 text-[11px] ${
                  settings.assist.profile === id
                    ? "bg-accent text-accent-foreground font-medium"
                    : "bg-surface-secondary text-muted hover:text-foreground"
                }`}
              >
                {label}
              </button>
            ))}
          </div>
          <div className="flex items-center gap-1.5">
            <span className="text-[11px] text-muted">Права:</span>
            {(
              [
                ["readonly", "Чтение"],
                ["confirm", "Запрос"],
                ["auto", "Авто"],
              ] as const
            ).map(([id, label]) => (
              <button
                key={id}
                type="button"
                onClick={() => patchSettings({ assist: { autonomy: id } })}
                className={`rounded-md px-2 py-0.5 text-[11px] ${
                  settings.assist.autonomy === id
                    ? "bg-accent text-accent-foreground font-medium"
                    : "bg-surface-secondary text-muted hover:text-foreground"
                }`}
              >
                {label}
              </button>
            ))}
          </div>
        </div>
      )}

      {/* Основная область: чат + опциональная колонка живой расшифровки */}
      <div className="flex min-h-0 flex-1 overflow-hidden">
        {/* Живой чат */}
        <div className="flex min-w-0 flex-1 flex-col">
          <div className="flex-1 space-y-2.5 overflow-y-auto px-3.5 py-3">
            {chat.length === 0 && !thinking && (
              <div className="py-8 text-center">
                <div className="mx-auto mb-2.5 flex h-9 w-9 items-center justify-center rounded-xl bg-accent/15 text-accent">
                  <Sparkles className="h-4 w-4" />
                </div>
                <p className="text-xs font-medium">
                  Спросите ассистента прямо по ходу звонка
                </p>
                <p className="mt-1 text-[11px] text-muted">
                  Команды: /summary, /tasks, /decisions, /risks, /clear
                </p>
                <div className="mt-4 flex flex-wrap justify-center gap-1.5">
                  {QUICK_CHIPS.map((c) => (
                    <button
                      key={c.label}
                      type="button"
                      onClick={() => send(c.prompt)}
                      className="rounded-lg border border-border/70 bg-surface-secondary/60 px-2.5 py-1 text-[11px] text-foreground/90 hover:bg-surface-secondary"
                    >
                      {c.label}
                    </button>
                  ))}
                </div>
              </div>
            )}

            {chat
              .filter((m) => m.text && m.text.trim())
              .map((m) => {
                const isUser = m.kind === "user";
                return (
                  <div
                    key={m.id}
                    className={`flex gap-2 ${isUser ? "justify-end" : "justify-start"}`}
                  >
                    {!isUser && (
                      <div className="mt-0.5 flex h-6 w-6 shrink-0 items-center justify-center rounded-lg bg-accent/15 text-accent">
                        <Bot className="h-3.5 w-3.5" />
                      </div>
                    )}
                    <div
                      className={`max-w-[85%] rounded-2xl px-3 py-2 text-xs leading-relaxed ${
                        isUser
                          ? "bg-accent text-accent-foreground"
                          : "bg-surface-secondary text-foreground"
                      }`}
                    >
                      {isUser ? (
                        <p className="whitespace-pre-wrap">{m.text}</p>
                      ) : (
                        <MarkdownView content={m.text ?? ""} />
                      )}
                    </div>
                  </div>
                );
              })}

            {thinking && (
              <div className="flex items-center gap-2 text-xs text-muted">
                <Spinner size="sm" />
                Готовлю ответ по ходу встречи…
              </div>
            )}

            {err && (
              <div className="rounded-xl border border-danger/30 bg-danger/10 px-3 py-2 text-[11px] text-danger">
                {err}
              </div>
            )}
            <div ref={chatEndRef} />
          </div>

          <div className="flex items-end gap-1.5 border-t border-separator/70 bg-surface/60 px-3 py-2.5">
            <textarea
              rows={1}
              value={input}
              onChange={(e) => setInput(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && !e.shiftKey) {
                  e.preventDefault();
                  send();
                }
              }}
              placeholder="Спросить или /summary…"
              className="max-h-24 min-h-[34px] flex-1 resize-none rounded-xl bg-surface-secondary px-3 py-2 text-xs outline-none ring-1 ring-border/50 placeholder:text-muted focus:ring-2 focus:ring-accent/60"
            />
            {chat.length > 0 && (
              <Button
                size="icon"
                variant="ghost"
                aria-label="Очистить чат"
                onClick={() => api.clearLiveChat().then(() => setChat([]))}
                className="text-muted hover:text-danger"
              >
                <Trash2 className="h-3.5 w-3.5" />
              </Button>
            )}
            <Button
              size="icon"
              variant="default"
              aria-label="Отправить"
              disabled={!input.trim() || thinking}
              onClick={() => send()}
            >
              <Send className="h-3.5 w-3.5" />
            </Button>
          </div>
        </div>

        {/* Опциональная правая колонка живой расшифровки */}
        {mode === "wide" && (
          <aside className="flex w-80 shrink-0 flex-col border-l border-separator/70 bg-surface-secondary/35">
            <div className="flex items-center justify-between border-b border-separator/60 px-3 py-2 text-[11px] font-semibold text-muted">
              <span>Живая расшифровка</span>
              <span>{segments.length}</span>
            </div>
            <div className="flex-1 space-y-2 overflow-y-auto px-3 py-2.5">
              {segments.length === 0 ? (
                <p className="py-10 text-center text-[11px] text-muted">
                  {isRecording
                    ? "Реплики появятся через несколько секунд после начала речи…"
                    : "Начните запись, чтобы видеть речь в реальном времени"}
                </p>
              ) : (
                segments.map((s) => (
                  <div key={s.id} className="rounded-xl bg-surface px-2.5 py-2 text-xs">
                    <div className="mb-0.5 flex items-center gap-1.5">
                      <span
                        className={`rounded-md px-1.5 py-0.5 text-[10px] font-medium ${speakerBadgeClass(
                          s.speaker,
                        )}`}
                      >
                        {s.speaker}
                      </span>
                      <span className="font-mono text-[10px] text-muted">
                        {formatDuration(s.start)}
                      </span>
                    </div>
                    <p className="leading-relaxed text-foreground/95">{s.text}</p>
                  </div>
                ))
              )}
              <div ref={feedEndRef} />
            </div>
          </aside>
        )}
      </div>
    </div>
  );
}
