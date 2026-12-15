import { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import {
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
import { formatDuration } from "../lib/format";
import { api } from "../lib/ipc";
import type { RecordingSnapshot, Settings, WatcherSnapshot } from "../lib/types";

export function TrayPanel() {
  const [settings, setSettings] = useState<Settings | null>(null);
  const [rec, setRec] = useState<RecordingSnapshot | null>(null);
  const [watcher, setWatcher] = useState<WatcherSnapshot | null>(null);
  const [busy, setBusy] = useState(false);
  const [discardOpen, setDiscardOpen] = useState(false);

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
    api.getWatcherStatus().then(setWatcher).catch(() => {});

    const cleanups: (() => void)[] = [];
    let cancelled = false;
    (async () => {
      try {
        const u1 = await listen<RecordingSnapshot>("recording:state", (e) => setRec(e.payload));
        const u2 = await listen<RecordingSnapshot>("recording:levels", (e) => setRec(e.payload));
        const u3 = await listen<WatcherSnapshot>("watcher:state", (e) => setWatcher(e.payload));
        const u4 = await listen<Settings>("settings:updated", (e) => {
          setSettings(e.payload);
          applyTheme(e.payload);
        });
        if (cancelled) {
          u1(); u2(); u3(); u4();
        } else {
          cleanups.push(u1, u2, u3, u4);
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
    try {
      await fn();
      if (hideAfter) await api.hideTrayPanel();
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="h-full w-full p-1.5 select-none">
      <div className="flex h-full w-full flex-col justify-between overflow-hidden rounded-2xl border border-border/80 bg-surface/98 p-3.5 text-foreground shadow-[0_12px_32px_rgba(0,0,0,0.25)]">
      {/* Статус */}
      <div className="space-y-3">
        <div className="flex items-center justify-between">
          <div className="flex items-center gap-2">
            <span
              className={`h-2.5 w-2.5 rounded-full ${
                isRec
                  ? "animate-pulse bg-rose-500"
                  : settings?.auto_record.enabled
                    ? "bg-emerald-500"
                    : "bg-muted/40"
              }`}
            />
            <span className="text-xs font-semibold">
              {isRec
                ? rec?.temporary
                  ? "Временная встреча"
                  : "Идёт запись"
                : watcher?.in_call && watcher.active_app
                  ? `Звонок: ${watcher.active_app}`
                  : "Meet готов"}
            </span>
          </div>
          {isRec && (
            <span className="font-mono text-xs font-semibold tabular-nums text-rose-500">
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
        <div className="space-y-1.5">
          {!isRec ? (
            <>
              <Button
                variant="default"
                className="w-full justify-start"
                disabled={busy}
                onClick={() => run(() => api.startRecording(null, false))}
              >
                <Mic className="h-3.5 w-3.5" />
                Записать встречу
              </Button>
              <Button
                variant="secondary"
                className="w-full justify-start"
                disabled={busy}
                onClick={() =>
                  run(async () => {
                    await api.startRecording("Временная встреча", true);
                    await api.openLiveHud();
                  })
                }
              >
                <Clock className="h-3.5 w-3.5" />
                Временная встреча (без сохранения)
              </Button>
            </>
          ) : (
            <div className="flex gap-1.5">
              <Button
                variant="destructive"
                className="flex-1"
                disabled={busy}
                onClick={() => run(() => api.stopRecording(false))}
              >
                <Square className="h-3 w-3 fill-current" />
                Остановить
              </Button>
              <Button
                size="icon"
                variant="secondary"
                aria-label="Удалить без сохранения"
                disabled={busy}
                onClick={() => setDiscardOpen(true)}
              >
                <Trash2 className="h-3.5 w-3.5" />
              </Button>
            </div>
          )}

          <Button
            variant="outline"
            className="w-full justify-start"
            onClick={() => run(() => api.openLiveHud())}
          >
            <Sparkles className="h-3.5 w-3.5 text-accent" />
            Плавающий ассистент (HUD)
          </Button>
        </div>
      </div>

      {/* Низ: автозапись и открыть главное окно */}
      <div className="space-y-2.5 border-t border-separator/70 pt-3">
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
          onClick={() => api.showMainWindow()}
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
