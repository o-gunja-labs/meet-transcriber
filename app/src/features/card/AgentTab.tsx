import { useCallback, useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { Terminal as XTerm, type ITheme } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import "@xterm/xterm/css/xterm.css";
import {
  Eraser,
  History,
  Play,
  RotateCw,
  Square,
  Terminal as TerminalIcon,
} from "lucide-react";
import { Button } from "../../components/ui/button";
import { SelectField, type SelectOption } from "../../components/ui/select";
import { Spinner } from "../../components/ui/spinner";
import { Tooltip, TooltipContent, TooltipTrigger } from "../../components/ui/tooltip";
import { api } from "../../lib/ipc";

interface Props {
  recordingId: string;
}

const PROVIDER_STORAGE_KEY = "meet.agent.provider";

const PROVIDER_OPTIONS: SelectOption[] = [
  { value: "claude", label: "Claude Code" },
  { value: "agy", label: "Antigravity CLI" },
  { value: "codex", label: "OpenAI Codex" },
  { value: "shell", label: "Системный терминал" },
];

const DARK_THEME: ITheme = {
  background: "#121316",
  foreground: "#e7e9ee",
  cursor: "#f43f5e",
  cursorAccent: "#121316",
  selectionBackground: "rgba(244, 63, 94, 0.28)",
  black: "#181a1f",
  red: "#f87171",
  green: "#4ade80",
  yellow: "#facc15",
  blue: "#60a5fa",
  magenta: "#c084fc",
  cyan: "#22d3ee",
  white: "#e2e8f0",
  brightBlack: "#64748b",
  brightRed: "#fca5a5",
  brightGreen: "#86efac",
  brightYellow: "#fde047",
  brightBlue: "#93c5fd",
  brightMagenta: "#d8b4fe",
  brightCyan: "#67e8f9",
  brightWhite: "#f8fafc",
};

const LIGHT_THEME: ITheme = {
  background: "#fafafa",
  foreground: "#18181b",
  cursor: "#e11d48",
  cursorAccent: "#fafafa",
  selectionBackground: "rgba(225, 29, 72, 0.18)",
  black: "#18181b",
  red: "#dc2626",
  green: "#16a34a",
  yellow: "#ca8a04",
  blue: "#2563eb",
  magenta: "#9333ea",
  cyan: "#0891b2",
  white: "#e4e4e7",
  brightBlack: "#71717a",
  brightRed: "#ef4444",
  brightGreen: "#22c55e",
  brightYellow: "#eab308",
  brightBlue: "#3b82f6",
  brightMagenta: "#a855f7",
  brightCyan: "#06b6d4",
  brightWhite: "#ffffff",
};

function currentTerminalTheme(): ITheme {
  if (typeof document === "undefined") return DARK_THEME;
  const themeAttr = document.documentElement.dataset.theme;
  if (themeAttr === "light") return LIGHT_THEME;
  return DARK_THEME;
}

function loadSavedProvider(): string {
  try {
    const saved = localStorage.getItem(PROVIDER_STORAGE_KEY);
    if (saved && PROVIDER_OPTIONS.some((o) => o.value === saved)) {
      return saved;
    }
  } catch {
    // ignore
  }
  return "claude";
}

export function AgentTab({ recordingId }: Props) {
  const [provider, setProvider] = useState<string>(loadSavedProvider);
  const [sessionId, setSessionId] = useState<string | null>(null);
  const [starting, setStarting] = useState(false);
  const [exitCode, setExitCode] = useState<number | null>(null);
  const [errorText, setErrorText] = useState<string | null>(null);

  const containerRef = useRef<HTMLDivElement>(null);
  const termRef = useRef<XTerm | null>(null);
  const fitRef = useRef<FitAddon | null>(null);
  const sessionRef = useRef<string | null>(null);

  useEffect(() => {
    sessionRef.current = sessionId;
  }, [sessionId]);

  const stopSession = useCallback(async () => {
    const sid = sessionRef.current;
    if (!sid) return;
    sessionRef.current = null;
    setSessionId(null);
    await api.ptyKill(sid).catch(() => {});
  }, []);

  // Инициализация xterm.js, FitAddon, синхронизация темы и ResizeObserver
  useEffect(() => {
    const el = containerRef.current;
    if (!el) return;

    const term = new XTerm({
      cursorBlink: true,
      fontSize: 12.5,
      lineHeight: 1.35,
      fontFamily:
        'ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, "Liberation Mono", monospace',
      theme: currentTerminalTheme(),
      scrollback: 5000,
      allowProposedApi: false,
    });
    const fit = new FitAddon();
    term.loadAddon(fit);
    term.open(el);

    termRef.current = term;
    fitRef.current = fit;

    const fitNow = () => {
      try {
        fit.fit();
        const sid = sessionRef.current;
        if (sid && term.cols > 0 && term.rows > 0) {
          api.ptyResize(sid, term.cols, term.rows).catch(() => {});
        }
      } catch {
        // контейнер может быть временно скрыт
      }
    };

    const raf = requestAnimationFrame(fitNow);

    const onDataDisp = term.onData((data) => {
      const sid = sessionRef.current;
      if (!sid) return;
      api.ptyWrite(sid, data).catch(() => {});
    });

    const ro = new ResizeObserver(() => {
      fitNow();
    });
    ro.observe(el);

    const mo = new MutationObserver(() => {
      term.options.theme = currentTerminalTheme();
    });
    mo.observe(document.documentElement, {
      attributes: true,
      attributeFilter: ["data-theme"],
    });

    return () => {
      cancelAnimationFrame(raf);
      onDataDisp.dispose();
      ro.disconnect();
      mo.disconnect();
      term.dispose();
      termRef.current = null;
      fitRef.current = null;
    };
  }, []);

  // Подписка на события PTY (`pty:data`, `pty:exit`)
  useEffect(() => {
    if (typeof window === "undefined" || !("__TAURI_INTERNALS__" in window)) {
      return;
    }
    const unsubs: (() => void)[] = [];
    let cancelled = false;
    (async () => {
      try {
        const uData = await listen<{ session_id: string; data: string }>(
          "pty:data",
          (ev) => {
            if (!ev.payload || ev.payload.session_id !== sessionRef.current) return;
            termRef.current?.write(ev.payload.data);
          },
        );
        const uExit = await listen<{ session_id: string; code: number }>(
          "pty:exit",
          (ev) => {
            if (!ev.payload || ev.payload.session_id !== sessionRef.current) return;
            sessionRef.current = null;
            setSessionId(null);
            setExitCode(ev.payload.code);
            termRef.current?.writeln(
              `\r\n\x1b[90m[Процесс завершён, код выхода: ${ev.payload.code}]\x1b[0m`,
            );
          },
        );
        if (cancelled) {
          uData();
          uExit();
        } else {
          unsubs.push(uData, uExit);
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

  // При переключении на другую запись или размонтировании гасим PTY
  useEffect(() => {
    setErrorText(null);
    setExitCode(null);
    termRef.current?.clear();
    return () => {
      const sid = sessionRef.current;
      if (sid) {
        sessionRef.current = null;
        setSessionId(null);
        api.ptyKill(sid).catch(() => {});
      }
    };
  }, [recordingId]);

  const startSession = async (resume = false) => {
    if (starting) return;
    setErrorText(null);
    setExitCode(null);
    setStarting(true);
    try {
      if (sessionRef.current) {
        await stopSession();
      }
      fitRef.current?.fit();
      const cols = Math.max(40, termRef.current?.cols ?? 100);
      const rows = Math.max(12, termRef.current?.rows ?? 28);
      termRef.current?.clear();
      const sid = await api.ptySpawn(recordingId, provider, cols, rows, resume);
      sessionRef.current = sid;
      setSessionId(sid);
      termRef.current?.focus();

      // В браузерном dev-режиме (вне Tauri) выводим наглядную подсказку
      if (typeof window !== "undefined" && !("__TAURI_INTERNALS__" in window)) {
        termRef.current?.writeln(
          `\x1b[1;36mMeet Agent Terminal\x1b[0m (${provider}) — демо-режим браузера`,
        );
        termRef.current?.writeln(
          "\x1b[90mВ настольном приложении здесь запускается интерактивный CLI прямо в папке встречи с transcript.md.\x1b[0m",
        );
      }
    } catch (err) {
      setErrorText(String(err));
    } finally {
      setStarting(false);
    }
  };

  const handleProviderChange = (next: string) => {
    setProvider(next);
    try {
      localStorage.setItem(PROVIDER_STORAGE_KEY, next);
    } catch {
      // ignore
    }
  };

  const isRunning = sessionId !== null;

  return (
    <div className="flex min-h-0 flex-1 flex-col bg-background">
      {/* Компактный тулбар управления PTY-сессией */}
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-separator/70 bg-surface/60 px-5 py-2.5">
        <div className="flex flex-wrap items-center gap-2">
          <SelectField
            compact
            value={provider}
            onValueChange={handleProviderChange}
            options={PROVIDER_OPTIONS}
            aria-label="Выбор агента терминала"
            icon={<TerminalIcon className="h-3.5 w-3.5" />}
            className="w-[185px]"
          />

          <Button
            size="sm"
            variant={isRunning ? "secondary" : "default"}
            disabled={starting}
            onClick={() => startSession(false)}
            className="h-7 gap-1.5 rounded-lg px-2.5 text-xs"
          >
            {starting ? (
              <Spinner size="sm" />
            ) : isRunning ? (
              <RotateCw className="h-3 w-3" />
            ) : (
              <Play className="h-3 w-3" />
            )}
            {isRunning ? "Перезапустить" : "Запустить"}
          </Button>

          {provider === "claude" && !isRunning && (
            <Tooltip>
              <TooltipTrigger asChild>
                <Button
                  size="sm"
                  variant="outline"
                  disabled={starting}
                  onClick={() => startSession(true)}
                  className="h-7 gap-1.5 rounded-lg px-2.5 text-xs"
                >
                  <History className="h-3 w-3" />
                  Продолжить
                </Button>
              </TooltipTrigger>
              <TooltipContent side="bottom">
                Продолжить последний диалог Claude Code в папке встречи (--continue)
              </TooltipContent>
            </Tooltip>
          )}

          {isRunning && (
            <Button
              size="sm"
              variant="outline"
              onClick={stopSession}
              className="h-7 gap-1.5 rounded-lg px-2.5 text-xs text-danger hover:bg-danger/10 hover:text-danger"
            >
              <Square className="h-3 w-3 fill-current" />
              Остановить
            </Button>
          )}
        </div>

        <div className="flex items-center gap-2">
          <span className="inline-flex items-center gap-1.5 text-[11px] text-muted">
            <span
              className={`h-2 w-2 rounded-full ${
                isRunning
                  ? "bg-emerald-500"
                  : exitCode !== null
                    ? "bg-amber-500"
                    : "bg-muted/45"
              }`}
            />
            {isRunning
              ? "Сессия активна"
              : exitCode !== null
                ? `Завершено (код ${exitCode})`
                : "Не запущен"}
          </span>

          <Tooltip>
            <TooltipTrigger asChild>
              <Button
                size="icon-sm"
                variant="ghost"
                aria-label="Очистить экран терминала"
                onClick={() => termRef.current?.clear()}
                className="h-7 w-7 rounded-lg text-muted hover:text-foreground"
              >
                <Eraser className="h-3.5 w-3.5" />
              </Button>
            </TooltipTrigger>
            <TooltipContent side="bottom">Очистить экран</TooltipContent>
          </Tooltip>
        </div>
      </div>

      {errorText && (
        <div className="border-b border-danger/25 bg-danger/10 px-5 py-2 text-xs text-danger">
          {errorText}
        </div>
      )}

      {/* Поле терминала xterm.js + стартовая подсказка поверх, пока сессия не запущена */}
      <div className="relative min-h-0 flex-1 overflow-hidden p-3">
        <div
          ref={containerRef}
          className="h-full w-full overflow-hidden rounded-xl border border-border/70 bg-[#fafafa] p-2 dark:bg-[#121316]"
        />

        {!isRunning && exitCode === null && !starting && (
          <div className="pointer-events-none absolute inset-0 flex items-center justify-center p-6">
            <div className="pointer-events-auto max-w-md rounded-2xl border border-border/75 bg-surface/92 px-5 py-4 text-center shadow-lg backdrop-blur-md">
              <div className="mx-auto mb-2.5 flex h-9 w-9 items-center justify-center rounded-xl bg-accent/14 text-accent">
                <TerminalIcon className="h-4.5 w-4.5" />
              </div>
              <h3 className="text-sm font-semibold text-foreground">
                Интерактивный терминал агента
              </h3>
              <p className="mt-1 text-xs leading-relaxed text-muted">
                Запускает Claude Code, Antigravity CLI, Codex или системную оболочку прямо в папке
                встречи с готовым transcript.md, итогами и доступом к базе знаний.
              </p>
              <div className="mt-3.5 flex items-center justify-center gap-2">
                <Button
                  size="sm"
                  variant="default"
                  onClick={() => startSession(false)}
                  className="h-8 gap-1.5 rounded-lg px-3.5 text-xs"
                >
                  <Play className="h-3.5 w-3.5" />
                  Запустить {PROVIDER_OPTIONS.find((o) => o.value === provider)?.label}
                </Button>
              </div>
            </div>
          </div>
        )}
      </div>
    </div>
  );
}
