import { useCallback, useEffect, useMemo, useState } from "react";
import { Spinner } from "./components/ui/spinner";
import { TooltipProvider } from "./components/ui/tooltip";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { listen } from "@tauri-apps/api/event";
import { AppRail } from "./components/AppRail";
import { CommandPalette } from "./components/CommandPalette";
import { ErrorBoundary } from "./components/ErrorBoundary";
import { FirstRunWizard } from "./components/FirstRunWizard";
import { RecordingBar } from "./components/RecordingBar";
import { RecordingCard } from "./features/card/RecordingCard";
import { LibraryHome } from "./features/recordings/LibraryHome";
import { RecordingsSidebar } from "./features/recordings/RecordingsSidebar";
import { SettingsView } from "./features/settings/SettingsView";
import { VoicesView } from "./features/voices/VoicesView";
import { api } from "./lib/ipc";
import { useJobsStore } from "./lib/jobsStore";
import { useRecordingStore } from "./lib/recordingStore";
import { useUiStore } from "./lib/store";
import type {
  DownloadProgress,
  JobInfo,
  RecordingSnapshot,
  Settings,
  WatcherSnapshot,
} from "./lib/types";

export function App() {
  const qc = useQueryClient();
  const section = useUiStore((s) => s.section);
  const setSection = useUiStore((s) => s.setSection);
  const selectedId = useUiStore((s) => s.selectedId);
  const selectRecording = useUiStore((s) => s.selectRecording);
  const searchQuery = useUiStore((s) => s.searchQuery);
  const categoryFilter = useUiStore((s) => s.categoryFilter);
  const groupFilter = useUiStore((s) => s.groupFilter);
  const periodFilter = useUiStore((s) => s.periodFilter);
  const speakerFilter = useUiStore((s) => s.speakerFilter);
  const setCommandPaletteOpen = useUiStore((s) => s.setCommandPaletteOpen);

  const [systemDark, setSystemDark] = useState(
    () => window.matchMedia("(prefers-color-scheme: dark)").matches,
  );
  const [wizardManualOpen, setWizardManualOpen] = useState(false);
  const [toastError, setToastError] = useState<string | null>(null);

  useEffect(() => {
    const mq = window.matchMedia("(prefers-color-scheme: dark)");
    const onChange = (e: MediaQueryListEvent) => setSystemDark(e.matches);
    mq.addEventListener("change", onChange);
    return () => mq.removeEventListener("change", onChange);
  }, []);

  const { data: bootstrap, isLoading: bootLoading } = useQuery({
    queryKey: ["bootstrap"],
    queryFn: api.getBootstrap,
    staleTime: 60_000,
  });

  const { data: rawRecordings = [], isLoading: listLoading } = useQuery({
    queryKey: ["recordings", searchQuery, categoryFilter, groupFilter, speakerFilter],
    queryFn: () =>
      api.listRecordings({
        q: searchQuery.trim() || null,
        category_id: categoryFilter,
        group_id: groupFilter,
        speaker: speakerFilter,
        limit: 500,
      }),
    enabled: Boolean(bootstrap),
    staleTime: 15_000,
  });

  const recordings = useMemo(() => {
    if (periodFilter === "all") return rawRecordings;
    const now = Date.now();
    const startOfToday = new Date();
    startOfToday.setHours(0, 0, 0, 0);
    const cutoff =
      periodFilter === "today"
        ? startOfToday.getTime()
        : periodFilter === "7d"
          ? now - 7 * 86400 * 1000
          : now - 30 * 86400 * 1000;
    return rawRecordings.filter((r) => {
      const ts = Date.parse(r.started_at);
      return Number.isNaN(ts) || ts >= cutoff;
    });
  }, [periodFilter, rawRecordings]);

  // Подписка на живые события бэкенда (прогресс ML-задач, загрузки моделей, обновления архива)
  useEffect(() => {
    const cleanups: (() => void)[] = [];
    let cancelled = false;

    const sub = async () => {
      try {
        const u1 = await listen<JobInfo>("job:updated", (e) => {
          useJobsStore.getState().upsertJob(e.payload);
        });
        const u2 = await listen<DownloadProgress>("model:progress", (e) => {
          if (e.payload.stage === "done") {
            useJobsStore.getState().clearDownload(e.payload.model_id);
          } else {
            useJobsStore.getState().setDownload(e.payload);
          }
        });
        const u3 = await listen<string>("models:updated", (e) => {
          useJobsStore.getState().clearDownload(e.payload);
          qc.invalidateQueries({ queryKey: ["models"] });
        });
        const u4 = await listen<string>("library:updated", (e) => {
          qc.invalidateQueries({ queryKey: ["recordings"] });
          if (e.payload) {
            qc.invalidateQueries({ queryKey: ["recording-detail", e.payload] });
          }
        });
        const u5 = await listen<RecordingSnapshot>("recording:state", (e) => {
          useRecordingStore.getState().setRecording(e.payload);
        });
        const u6 = await listen<RecordingSnapshot>("recording:levels", (e) => {
          useRecordingStore.getState().setRecording(e.payload);
        });
        const u7 = await listen<WatcherSnapshot>("watcher:state", (e) => {
          useRecordingStore.getState().setWatcher(e.payload);
        });
        const u8 = await listen<Settings>("settings:updated", (e) => {
          qc.setQueryData(["bootstrap"], (cur: typeof bootstrap) =>
            cur ? { ...cur, settings: e.payload } : cur,
          );
        });
        // Первоначальная синхронизация статуса записи и вотчера
        api
          .getRecordingStatus()
          .then((s) => useRecordingStore.getState().setRecording(s))
          .catch(() => {});
        api
          .getWatcherStatus()
          .then((w) => useRecordingStore.getState().setWatcher(w))
          .catch(() => {});
        if (cancelled) {
          u1();
          u2();
          u3();
          u4();
          u5();
          u6();
          u7();
          u8();
        } else {
          cleanups.push(u1, u2, u3, u4, u5, u6, u7, u8);
        }
      } catch {
        // В браузерном preview вне Tauri событий нет
      }
    };
    sub();

    return () => {
      cancelled = true;
      cleanups.forEach((fn) => fn());
    };
  }, [qc]);

  // При открытии показываем LibraryHome (как в 0.6.8), если встреча не выбрана.
  // Если выбранная встреча была удалена, сбрасываем выбор.
  useEffect(() => {
    if (selectedId && !listLoading && recordings.length > 0 && !recordings.some((r) => r.id === selectedId)) {
      // Не сбрасываем при активном поиске или фильтрах, чтобы не терять открытую карточку
      if (!searchQuery && !categoryFilter && !groupFilter && !speakerFilter && periodFilter === "all") {
        selectRecording(null);
      }
    }
  }, [categoryFilter, groupFilter, listLoading, periodFilter, recordings, searchQuery, selectRecording, selectedId, speakerFilter]);

  const patchSettingsMut = useMutation({
    mutationFn: (patch: Record<string, unknown>) => api.patchSettings(patch),
    onSuccess: (updated) => {
      qc.setQueryData(["bootstrap"], (cur: typeof bootstrap) =>
        cur ? { ...cur, settings: updated } : cur,
      );
    },
  });

  const syncMut = useMutation({
    mutationFn: api.syncLibrary,
    onSuccess: (stats) => {
      qc.setQueryData(["bootstrap"], (cur: typeof bootstrap) =>
        cur ? { ...cur, stats } : cur,
      );
      qc.invalidateQueries({ queryKey: ["recordings"] });
      qc.invalidateQueries({ queryKey: ["voices"] });
    },
  });

  const settings = bootstrap?.settings;
  const theme = settings?.ui.theme ?? "system";
  const isDark = theme === "dark" || (theme === "system" && systemDark);
  const aurora = settings?.ui.aurora ?? "blue";
  const motionEnabled = settings?.ui.motion ?? true;
  const isMac = bootstrap?.platform === "macos";

  // Применяем тему, акцент и режим анимаций на <html>
  useEffect(() => {
    const root = document.documentElement;
    root.dataset.theme = isDark ? "dark" : "light";
    root.classList.toggle("dark", isDark);
    root.dataset.aurora = aurora;
    root.dataset.motion = motionEnabled ? "on" : "off";
  }, [aurora, isDark, motionEnabled]);

  // Глобальные горячие клавиши ⌘K, ⌘1, ⌘2, ⌘,
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      const mod = e.metaKey || e.ctrlKey;
      if (!mod) return;
      if (e.code === "KeyK") {
        e.preventDefault();
        setCommandPaletteOpen(true);
      } else if (e.code === "Digit1") {
        e.preventDefault();
        setSection("recordings");
      } else if (e.code === "Digit2") {
        e.preventDefault();
        setSection("voices");
      } else if (e.code === "Comma") {
        e.preventDefault();
        setSection("settings");
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [setCommandPaletteOpen, setSection]);

  const handleToggleTheme = useCallback(() => {
    patchSettingsMut.mutate({ ui: { theme: isDark ? "light" : "dark" } });
  }, [isDark, patchSettingsMut]);

  const handleToggleRecord = useCallback(async () => {
    try {
      const active = useRecordingStore.getState().recording.active;
      if (active) {
        const fin = await api.stopRecording(false);
        if (!fin.discarded) {
          qc.invalidateQueries({ queryKey: ["recordings"] });
          selectRecording(fin.id);
          setSection("recordings");
        }
      } else {
        await api.startRecording(null, false);
      }
      setToastError(null);
    } catch (err) {
      setToastError(String(err));
    }
  }, [qc, selectRecording, setSection]);

  // Горячая клавиша ⌘R / Ctrl+R для старта/остановки записи
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.code === "KeyR" && !e.shiftKey && !e.altKey) {
        e.preventDefault();
        handleToggleRecord().catch(() => {});
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [handleToggleRecord]);

  if (bootLoading || !bootstrap) {
    return (
      <div className="flex h-full w-full items-center justify-center bg-background">
        <Spinner size="md" />
      </div>
    );
  }

  return (
    <ErrorBoundary scope="root">
      <TooltipProvider delayDuration={300}>
      <div className="flex h-full w-full overflow-hidden bg-background text-foreground">
        <AppRail
          isMac={isMac}
          syncing={syncMut.isPending}
          onSync={() => syncMut.mutate()}
          onToggleRecord={() => {
            handleToggleRecord().catch(() => {});
          }}
        />

        <div className="flex h-full min-w-0 flex-1 flex-col overflow-hidden">
          <RecordingBar
            onStopped={(id) => {
              qc.invalidateQueries({ queryKey: ["recordings"] });
              if (id) {
                selectRecording(id);
                setSection("recordings");
              }
            }}
          />

          <div className="flex min-h-0 flex-1 overflow-hidden">
            {section === "recordings" && (
              <div className="flex h-full min-w-0 flex-1 overflow-hidden">
                <RecordingsSidebar
                  recordings={recordings}
                  loading={listLoading}
                  stats={bootstrap.stats}
                  isMac={isMac}
                />
                <ErrorBoundary scope="card">
                  {selectedId ? (
                    <RecordingCard
                      recordingId={selectedId}
                      mediaPort={bootstrap.media_port}
                      mediaToken={bootstrap.media_token}
                    />
                  ) : (
                    <LibraryHome
                      recordings={recordings}
                      totalCount={bootstrap.stats.total_recordings}
                      autoRecordEnabled={bootstrap.settings.auto_record.enabled}
                      onStartRecord={() => {
                        handleToggleRecord().catch(() => {});
                      }}
                      onSelectRecording={(id) => selectRecording(id)}
                    />
                  )}
                </ErrorBoundary>
              </div>
            )}

            {section === "voices" && (
              <ErrorBoundary scope="voices">
                <VoicesView isMac={isMac} />
              </ErrorBoundary>
            )}

            {section === "settings" && (
              <ErrorBoundary scope="settings">
                <SettingsView
                  bootstrap={bootstrap}
                  settings={bootstrap.settings}
                  onPatch={(patch) => patchSettingsMut.mutate(patch)}
                  saving={patchSettingsMut.isPending}
                  isMac={isMac}
                  onOpenWizard={() => setWizardManualOpen(true)}
                />
              </ErrorBoundary>
            )}
          </div>
        </div>

        <CommandPalette
          isDark={isDark}
          onToggleTheme={handleToggleTheme}
          onSync={() => syncMut.mutate()}
          onToggleRecord={() => {
            handleToggleRecord().catch(() => {});
          }}
        />

        <FirstRunWizard
          open={
            wizardManualOpen ||
            (!bootstrap.settings.ui.wizard_completed &&
              !bootstrap.settings.ui.terms_accepted &&
              bootstrap.stats.total_recordings === 0)
          }
          isMac={isMac}
          onFinish={() => {
            setWizardManualOpen(false);
            patchSettingsMut.mutate({
              ui: {
                wizard_completed: true,
                terms_accepted: new Date().toISOString().slice(0, 10),
              },
            });
          }}
        />

        {toastError && (
          <div className="fixed bottom-4 right-4 z-50 flex max-w-md items-center gap-3 rounded-2xl border border-rose-500/35 bg-surface px-4 py-2.5 text-xs text-rose-600 shadow-xl dark:text-rose-300">
            <span className="flex-1">{toastError}</span>
            <button
              type="button"
              onClick={() => setToastError(null)}
              className="shrink-0 font-medium text-muted hover:text-foreground"
            >
              Закрыть
            </button>
          </div>
        )}
      </div>
      </TooltipProvider>
    </ErrorBoundary>
  );
}
