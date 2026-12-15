import { useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import {
  AudioLines,
  ChevronRight,
  Clock,
  ExternalLink,
  Mic,
  Sparkles,
  Square,
  Trash2,
} from "lucide-react";
import { Button } from "../components/ui/button";
import { ConfirmDialog } from "../components/ui/confirm-dialog";
import { Switch } from "../components/ui/switch";
import { formatDateTime, formatDuration, formatShortDuration } from "../lib/format";
import { api } from "../lib/ipc";
import type {
  RecordingSnapshot,
  RecordingSummary,
  Settings,
  WatcherSnapshot,
} from "../lib/types";

export function TrayPanel() {
  const [settings, setSettings] = useState<Settings | null>(null);
  const [rec, setRec] = useState<RecordingSnapshot | null>(null);
  const [watcher, setWatcher] = useState<WatcherSnapshot | null>(null);
  const [latestRec, setLatestRec] = useState<RecordingSummary | null>(null);
  const [busy, setBusy] = useState(false);
  const [discardOpen, setDiscardOpen] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const wasActiveRef = useRef(false);

  useEffect(() => {
    const applyTheme = (s: Settings) => {
      const sysDark = window.matchMedia("(prefers-color-scheme: dark)").matches;
      const isDark = s.ui.theme === "dark" || (s.ui.theme === "system" && sysDark);
      document.documentElement.dataset.theme = isDark ? "dark" : "light";
      document.documentElement.classList.toggle("dark", isDark);
      document.documentElement.dataset.aurora = s.ui.aurora;
      document.documentElement.dataset.motion = s.ui.motion ? "on" : "off";
    };

    const loadLatest = () => {
      api
        .listRecordings({ limit: 1 })
        .then((rows) => setLatestRec(rows[0] ?? null))
        .catch(() => {});
    };

    api.getSettings().then((s) => {
      setSettings(s);
      applyTheme(s);
    }).catch(() => {});
    api.getRecordingStatus().then((snap) => {
      wasActiveRef.current = snap.active;
      setRec(snap);
    }).catch(() => {});
    api.getWatcherStatus().then(setWatcher).catch(() => {});
    loadLatest();

    const cleanups: (() => void)[] = [];
    let cancelled = false;
    (async () => {
      try {
        const u1 = await listen<RecordingSnapshot>("recording:state", (e) => {
          const prevActive = wasActiveRef.current;
          wasActiveRef.current = e.payload.active;
          setRec(e.payload);
          if (prevActive && !e.payload.active) {
            loadLatest();
          }
        });
        const u2 = await listen<RecordingSnapshot>("recording:levels", (e) => setRec(e.payload));
        const u3 = await listen<WatcherSnapshot>("watcher:state", (e) => setWatcher(e.payload));
        const u4 = await listen<Settings>("settings:updated", (e) => {
          setSettings(e.payload);
          applyTheme(e.payload);
        });
        const u5 = await listen("library:updated", () => {
          loadLatest();
        });
        if (cancelled) {
          u1(); u2(); u3(); u4(); u5();
        } else {
          cleanups.push(u1, u2, u3, u4, u5);
        }
      } catch {
        // вне Tauri
      }
    })();

    return () => {
      cancelled = true;
      cleanups.forEach((f) => f());
    };
  }, []);

  const isRec = Boolean(rec?.active);

  const run = async (fn: () => Promise<unknown>, hideAfter = true) => {
    if (busy) return;
    setBusy(true);
    setErr(null);
    try {
      await fn();
      if (hideAfter) await api.hideTrayPanel();
    } catch (e) {
      setErr(String(e));
    } finally {
      setBusy(false);
    }
  };

  const idleStatusText =
    watcher?.in_call && watcher.active_app
      ? `Звонок: ${watcher.active_app}`
      : settings?.auto_record.enabled
        ? "Автозапись включена"
        : "Запись не идёт";

  return (
    <div className="h-full w-full p-2 select-none">
      <div className="flex h-full w-full flex-col justify-between overflow-hidden rounded-2xl border border-border/85 bg-surface/98 p-3 text-foreground shadow-md">
        {/* Статус и действия */}
        <div className="space-y-2.5">
          <div className="flex items-center justify-between gap-2">
            <div className="flex min-w-0 items-center gap-2">
              <span
                className={`h-2.5 w-2.5 shrink-0 rounded-full ${
                  isRec
                    ? "animate-pulse bg-rose-500"
                    : watcher?.in_call
                      ? "bg-amber-500"
                      : settings?.auto_record.enabled
                        ? "bg-emerald-500"
                        : "bg-muted/40"
                }`}
              />
              <span className="truncate text-xs font-semibold">
                {isRec
                  ? rec?.temporary
                    ? "Временная встреча"
                    : "Идёт запись"
                  : idleStatusText}
              </span>
            </div>
            {isRec && (
              <span className="shrink-0 font-mono text-xs font-semibold tabular-nums text-rose-500">
                {formatDuration(rec?.elapsed_s ?? 0)}
              </span>
            )}
          </div>

          {/* Уровни звука при активной записи */}
          {isRec && (
            <div className="space-y-1.5 rounded-xl bg-surface-secondary/70 p-2.5 text-[11px]">
              <div className="flex items-center gap-2">
                <span className="w-20 text-muted">Вы</span>
                <div className="h-1.5 flex-1 overflow-hidden rounded-full bg-surface-tertiary">
                  <div
                    className="h-full rounded-full bg-emerald-500 transition-[width] duration-75"
                    style={{ width: `${Math.min(100, Math.round((rec?.mic_level ?? 0) * 100))}%` }}
                  />
                </div>
              </div>
              <div className="flex items-center gap-2">
                <span className="w-20 text-muted">Собеседники</span>
                <div className="h-1.5 flex-1 overflow-hidden rounded-full bg-surface-tertiary">
                  <div
                    className="h-full rounded-full bg-accent transition-[width] duration-75"
                    style={{ width: `${Math.min(100, Math.round((rec?.sys_level ?? 0) * 100))}%` }}
                  />
                </div>
              </div>
            </div>
          )}

          {/* Главные действия */}
          <div className="space-y-1">
            {!isRec ? (
              <>
                <Button
                  size="sm"
                  variant="default"
                  className="w-full justify-start"
                  disabled={busy}
                  onClick={() => run(() => api.startRecording(null, false))}
                >
                  <Mic className="h-3.5 w-3.5" />
                  Начать запись
                </Button>
                <Button
                  size="sm"
                  variant="secondary"
                  className="w-full justify-start"
                  disabled={busy}
                  onClick={() =>
                    run(async () => {
                      await api.startRecording(null, false);
                      await api.openLiveHud();
                    })
                  }
                >
                  <Sparkles className="h-3.5 w-3.5 text-accent" />
                  С ассистентом
                </Button>
                <Button
                  size="sm"
                  variant="ghost"
                  className="w-full justify-start text-muted hover:text-foreground"
                  disabled={busy}
                  onClick={() =>
                    run(async () => {
                      await api.startRecording("Временная встреча", true);
                      await api.openLiveHud();
                    })
                  }
                >
                  <Clock className="h-3.5 w-3.5" />
                  Временная встреча
                </Button>
              </>
            ) : (
              <>
                <div className="flex gap-1.5">
                  <Button
                    size="sm"
                    variant="destructive"
                    className="flex-1"
                    disabled={busy}
                    onClick={() => run(() => api.stopRecording(false))}
                  >
                    <Square className="h-3 w-3 fill-current" />
                    Остановить
                  </Button>
                  <Button
                    size="icon-sm"
                    variant="secondary"
                    aria-label="Удалить без сохранения"
                    title="Удалить без сохранения"
                    disabled={busy}
                    onClick={() => setDiscardOpen(true)}
                  >
                    <Trash2 className="h-3.5 w-3.5" />
                  </Button>
                </div>
                <Button
                  size="sm"
                  variant="outline"
                  className="w-full justify-start"
                  disabled={busy}
                  onClick={() => run(() => api.openLiveHud())}
                >
                  <Sparkles className="h-3.5 w-3.5 text-accent" />
                  Открыть ассистента
                </Button>
              </>
            )}

            {err && (
              <p className="rounded-lg border border-danger/30 bg-danger/10 px-2.5 py-1.5 text-[11px] text-danger">
                {err}
              </p>
            )}
          </div>

          {/* Последняя запись */}
          {!isRec && latestRec && (
            <div className="space-y-1 pt-0.5">
              <div className="px-0.5 text-[10.5px] font-medium text-muted">
                Последняя запись
              </div>
              <button
                type="button"
                onClick={() => run(() => api.showMainWindow(), true)}
                className="group flex w-full items-center gap-2.5 rounded-xl border border-border/60 bg-surface-secondary/50 px-2.5 py-2 text-left transition-colors hover:bg-surface-secondary"
              >
                <span className="flex h-7 w-7 shrink-0 items-center justify-center rounded-lg bg-accent/12 text-accent">
                  <AudioLines className="h-3.5 w-3.5" />
                </span>
                <div className="min-w-0 flex-1">
                  <div className="truncate text-xs font-medium text-foreground">
                    {latestRec.title}
                  </div>
                  <div className="flex items-center justify-between gap-2 text-[10.5px] text-muted">
                    <span className="truncate">
                      {formatDateTime(latestRec.started_at)}
                    </span>
                    <span className="shrink-0 font-mono tabular-nums">
                      {formatShortDuration(latestRec.duration_s)}
                    </span>
                  </div>
                </div>
                <ChevronRight className="h-3.5 w-3.5 shrink-0 text-muted transition-transform group-hover:translate-x-0.5 group-hover:text-foreground" />
              </button>
            </div>
          )}
        </div>

        {/* Низ: автозапись и открыть главное окно */}
        <div className="space-y-2 border-t border-separator/70 pt-2.5">
          {settings && (
            <div className="flex items-center justify-between text-xs">
              <span className="text-muted">Автозапись звонков</span>
              <Switch
                checked={settings.auto_record.enabled}
                onCheckedChange={(v) =>
                  api.patchSettings({ auto_record: { enabled: v } }).then(setSettings)
                }
              />
            </div>
          )}
          <Button
            variant="ghost"
            size="sm"
            className="w-full justify-between text-muted hover:text-foreground"
            onClick={() => run(() => api.showMainWindow(), true)}
          >
            <span>Открыть Meet</span>
            <ExternalLink className="h-3.5 w-3.5" />
          </Button>
        </div>
      </div>

      <ConfirmDialog
        open={discardOpen}
        onOpenChange={setDiscardOpen}
        title="Удалить запись без сохранения?"
        description="Текущая запись будет остановлена и удалена без сохранения на диск."
        confirmLabel="Удалить"
        destructive
        pending={busy}
        onConfirm={() => run(() => api.stopRecording(true))}
      />
    </div>
  );
}
