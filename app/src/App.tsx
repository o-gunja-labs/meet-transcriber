import { lazy, Suspense, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { AlertCircle, ArrowDownToLine, CheckCircle2, HardDrive, Info, Trash2, X } from "lucide-react";
import { Button } from "./components/ui/button";
import { Spinner } from "./components/ui/spinner";
import { keepPreviousData, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { listen } from "@tauri-apps/api/event";
import { ActivityDock } from "./components/ActivityDock";
import { AppRail } from "./components/AppRail";
import { CommandPalette } from "./components/CommandPalette";
import { ErrorBoundary } from "./components/ErrorBoundary";
import { RecordingBar } from "./components/RecordingBar";
import { TermsDialog } from "./components/TermsDialog";
import { RecordingCard } from "./features/card/RecordingCard";
import { LibraryHome } from "./features/recordings/LibraryHome";
import { RecordingsSidebar } from "./features/recordings/RecordingsSidebar";
import { trackActivity } from "./lib/activityStore";
import { formatStorageBytes } from "./lib/format";
import { api } from "./lib/ipc";
import { useJobsStore } from "./lib/jobsStore";
import { useRecordingStore } from "./lib/recordingStore";
import { ACTIVE_RECORDING_ID, NO_GROUP_FILTER, useUiStore } from "./lib/store";
import type {
  DownloadProgress,
  JobInfo,
  RecordingSnapshot,
  Settings,
  WatcherSnapshot,
} from "./lib/types";

const FirstRunWizard = lazy(() =>
  import("./components/FirstRunWizard").then((m) => ({ default: m.FirstRunWizard })),
);
const LegacyCleanupDialog = lazy(() =>
  import("./components/LegacyCleanupDialog").then((m) => ({ default: m.LegacyCleanupDialog })),
);
const UpgradeWizardDialog = lazy(() =>
  import("./components/UpgradeWizardDialog").then((m) => ({ default: m.UpgradeWizardDialog })),
);
const WhatsNewDialog = lazy(() =>
  import("./components/WhatsNewDialog").then((m) => ({ default: m.WhatsNewDialog })),
);
const ActiveRecordingView = lazy(() =>
  import("./features/card/ActiveRecordingView").then((m) => ({ default: m.ActiveRecordingView })),
);
const SettingsView = lazy(() =>
  import("./features/settings/SettingsView").then((m) => ({ default: m.SettingsView })),
);
const TasksView = lazy(() =>
  import("./features/tasks/TasksView").then((m) => ({ default: m.TasksView })),
);
const VoicesView = lazy(() =>
  import("./features/voices/VoicesView").then((m) => ({ default: m.VoicesView })),
);

function isInsideTerminal(target: EventTarget | null): boolean {
  return target instanceof HTMLElement && Boolean(target.closest(".xterm, [data-agent-terminal]"));
}

const LazySectionFallback = (
  <div className="flex flex-1 items-center justify-center">
    <Spinner className="h-5 w-5 text-muted" />
  </div>
);

export function App() {
  const qc = useQueryClient();
  const section = useUiStore((s) => s.section);
  const setSection = useUiStore((s) => s.setSection);
  const settingsSection = useUiStore((s) => s.settingsSection);
  const setSettingsSection = useUiStore((s) => s.setSettingsSection);
  const selectedId = useUiStore((s) => s.selectedId);
  const selectRecording = useUiStore((s) => s.selectRecording);
  const searchQuery = useUiStore((s) => s.searchQuery);
  const categoryFilter = useUiStore((s) => s.categoryFilter);
  const groupFilter = useUiStore((s) => s.groupFilter);
  const periodFilter = useUiStore((s) => s.periodFilter);
  const hasFilter = useUiStore((s) => s.hasFilter);
  const durationFilter = useUiStore((s) => s.durationFilter);
  const speakerFilter = useUiStore((s) => s.speakerFilter);
  const setCommandPaletteOpen = useUiStore((s) => s.setCommandPaletteOpen);
  const toast = useUiStore((s) => s.toast);
  const showToast = useUiStore((s) => s.showToast);
  const clearToast = useUiStore((s) => s.clearToast);
  const activeRecording = useRecordingStore((s) => s.recording);
  const prevRecordingActiveRef = useRef(activeRecording.active);
  const lastActiveRecIdRef = useRef<{ id: string | null; temporary: boolean }>({
    id: null,
    temporary: false,
  });

  const [systemDark, setSystemDark] = useState(
    () => window.matchMedia("(prefers-color-scheme: dark)").matches,
  );
  const [updateCheckReady, setUpdateCheckReady] = useState(false);
  const [dismissedUpdateVer, setDismissedUpdateVer] = useState<string | null>(() => {
    try {
      return window.localStorage.getItem("meet.update_banner_dismissed");
    } catch {
      return null;
    }
  });
  const [wizardManualOpen, setWizardManualOpen] = useState(false);
  const [upgradeWizardOpen, setUpgradeWizardOpen] = useState(false);
  const [termsOpen, setTermsOpen] = useState(false);
  const [whatsNewOpen, setWhatsNewOpen] = useState(false);
  const [legacyDialogOpen, setLegacyDialogOpen] = useState(false);
  const [upgradeWizardDone, setUpgradeWizardDone] = useState<boolean>(() => {
    try {
      return window.localStorage.getItem("meet.upgrade_wizard_done") === "1.0";
    } catch {
      return false;
    }
  });
  const [legacyBannerDismissed, setLegacyBannerDismissed] = useState<boolean>(() => {
    try {
      return window.localStorage.getItem("meet.legacy_banner_dismissed") === "1";
    } catch {
      return false;
    }
  });
  const [whatsNewSeen, setWhatsNewSeen] = useState<string | null>(() => {
    try {
      return window.localStorage.getItem("meet.whats_new_seen");
    } catch {
      return null;
    }
  });

  useEffect(() => {
    if (!toast) return;
    const ms = toast.kind === "error" ? 7000 : 4000;
    const timer = window.setTimeout(() => clearToast(), ms);
    return () => window.clearTimeout(timer);
  }, [clearToast, toast]);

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

  const legacyQ = useQuery({
    queryKey: ["legacyCleanup"],
    queryFn: api.scanLegacyCleanup,
    enabled: Boolean(bootstrap),
    staleTime: 5 * 60_000,
  });

  const modelsQ = useQuery({
    queryKey: ["models"],
    queryFn: api.listModels,
    enabled: Boolean(bootstrap),
    staleTime: 60_000,
  });

  const openTasksQ = useQuery({
    queryKey: ["action-items", "open-count"],
    queryFn: () => api.listActionItems({ status: "open" }),
    enabled: Boolean(bootstrap),
    staleTime: 20_000,
  });

  const cleanLegacyMut = useMutation({
    mutationFn: (selectedIds?: string[]) =>
      trackActivity(
        { id: "legacy-cleanup", label: "Очистка файлов 0.6.x" },
        () => api.runLegacyCleanup(selectedIds ?? null),
      ),
    onSuccess: (res) => {
      setLegacyDialogOpen(false);
      qc.invalidateQueries({ queryKey: ["legacyCleanup"] });
      qc.invalidateQueries({ queryKey: ["diagnostics"] });
      if (res.errors.length > 0) {
        showToast(
          `Освобождено ${formatStorageBytes(res.freed_bytes)}, часть файлов не удалилась: ${res.errors[0]}`,
          "error",
        );
      } else {
        showToast(
          `Очищено ${formatStorageBytes(res.freed_bytes)} файлов прошлой версии 0.6.x`,
          "success",
        );
      }
    },
    onError: (err) => {
      showToast(`Не удалось очистить файлы 0.6.x: ${String(err)}`, "error");
    },
  });

  const handleDismissLegacyBanner = () => {
    setLegacyBannerDismissed(true);
    try {
      window.localStorage.setItem("meet.legacy_banner_dismissed", "1");
    } catch {
      // ignore storage errors
    }
  };

  useEffect(() => {
    const timer = window.setTimeout(() => setUpdateCheckReady(true), 4000);
    return () => window.clearTimeout(timer);
  }, []);

  const updateQ = useQuery({
    queryKey: ["app-update"],
    queryFn: api.checkForUpdates,
    enabled: Boolean(bootstrap) && updateCheckReady,
    staleTime: 6 * 60 * 60 * 1000,
    refetchInterval: 6 * 60 * 60 * 1000,
    refetchIntervalInBackground: true,
    retry: false,
  });
  const availableUpdate =
    updateQ.data?.has_update && updateQ.data.latest ? updateQ.data : null;
  const availableUpdateVersion = availableUpdate?.latest ?? null;

  // Присылаем системное уведомление ОС ровно один раз для каждой найденной новой версии
  useEffect(() => {
    if (!availableUpdateVersion) return;
    try {
      const notified = window.localStorage.getItem("meet.update_notified_version");
      if (notified === availableUpdateVersion) return;
      window.localStorage.setItem("meet.update_notified_version", availableUpdateVersion);
    } catch {
      // ignore storage errors
    }
    api
      .notifyUpdateAvailable(availableUpdateVersion, Boolean(availableUpdate?.is_prerelease))
      .catch(() => {});
  }, [availableUpdate?.is_prerelease, availableUpdateVersion]);

  const handleDismissUpdateBanner = () => {
    if (!availableUpdateVersion) return;
    setDismissedUpdateVer(availableUpdateVersion);
    try {
      window.localStorage.setItem("meet.update_banner_dismissed", availableUpdateVersion);
    } catch {
      // ignore storage errors
    }
  };

  const { data: rawRecordings = [], isLoading: listLoading } = useQuery({
    queryKey: ["recordings", searchQuery, categoryFilter, groupFilter, speakerFilter],
    queryFn: () =>
      api.listRecordings({
        q: searchQuery.trim() || null,
        category_id: categoryFilter,
        group_id: groupFilter === NO_GROUP_FILTER ? null : groupFilter,
        speaker: speakerFilter,
        limit: 500,
      }),
    enabled: Boolean(bootstrap),
    placeholderData: keepPreviousData,
    staleTime: 15_000,
  });

  // Общий список без фильтра по группе для точных счётчиков в ленте групп
  const { data: allRecordings = [] } = useQuery({
    queryKey: ["recordings", "", null, null, null],
    queryFn: () => api.listRecordings({ limit: 500 }),
    enabled: Boolean(bootstrap),
    staleTime: 30_000,
  });

  const recordings = useMemo(() => {
    let list = rawRecordings;

    if (groupFilter === NO_GROUP_FILTER) {
      list = list.filter((r) => !r.group_id);
    }

    if (periodFilter !== "all") {
      const now = Date.now();
      const startOfToday = new Date();
      startOfToday.setHours(0, 0, 0, 0);
      const cutoff =
        periodFilter === "today"
          ? startOfToday.getTime()
          : periodFilter === "7d"
            ? now - 7 * 86400 * 1000
            : now - 30 * 86400 * 1000;
      list = list.filter((r) => {
        const ts = Date.parse(r.started_at);
        return Number.isNaN(ts) || ts >= cutoff;
      });
    }

    if (hasFilter) {
      list = list.filter((r) => {
        switch (hasFilter) {
          case "summary":
            return r.has_summary;
          case "analysis":
            return r.has_analysis;
          case "transcript":
            return r.has_transcript;
          case "no_transcript":
            return !r.has_transcript;
          case "kb":
            return Boolean(r.kb_export_path);
        }
      });
    }

    if (durationFilter !== "all") {
      list = list.filter((r) => {
        switch (durationFilter) {
          case "short":
            return r.duration_s < 300;
          case "medium":
            return r.duration_s >= 300 && r.duration_s <= 1800;
          case "long":
            return r.duration_s > 1800;
        }
      });
    }

    return list;
  }, [durationFilter, groupFilter, hasFilter, periodFilter, rawRecordings]);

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
        const u3err = await listen<{ model_id: string; error: string }>(
          "model:error",
          (e) => {
            if (e.payload?.model_id) {
              useJobsStore.getState().clearDownload(e.payload.model_id);
            }
            useUiStore
              .getState()
              .showToast(
                `Ошибка загрузки модели: ${e.payload?.error ?? "проверьте сеть"}`,
                "error",
              );
          },
        );
        const uNav = await listen("nav:settings", () => {
          useUiStore.getState().setSection("settings");
        });
        const uNavRec = await listen<string>("nav:recording", (e) => {
          if (e.payload) {
            useUiStore.getState().selectRecording(e.payload);
            useUiStore.getState().setSection("recordings");
          }
        });
        const u4 = await listen<string>("library:updated", (e) => {
          qc.invalidateQueries({ queryKey: ["recordings"] });
          qc.invalidateQueries({ queryKey: ["recordings-for-voices"] });
          qc.invalidateQueries({ queryKey: ["action-items"] });
          if (e.payload) {
            qc.invalidateQueries({ queryKey: ["recording-detail", e.payload] });
            qc.invalidateQueries({ queryKey: ["recording-slides", e.payload] });
            qc.invalidateQueries({ queryKey: ["recording-agenda", e.payload] });
          }
        });
        const uTasks = await listen<string>("tasks:updated", () => {
          qc.invalidateQueries({ queryKey: ["action-items"] });
        });
        const u5 = await listen<RecordingSnapshot>("recording:state", (e) => {
          useRecordingStore.getState().setRecording(e.payload);
        });
        const u6 = await listen<RecordingSnapshot>("recording:levels", (e) => {
          useRecordingStore.getState().setRecordingLevels(e.payload);
        });
        const u7 = await listen<WatcherSnapshot>("watcher:state", (e) => {
          useRecordingStore.getState().setWatcher(e.payload);
        });
        const u8 = await listen<Settings>("settings:updated", (e) => {
          qc.setQueryData(["bootstrap"], (cur: typeof bootstrap) =>
            cur ? { ...cur, settings: e.payload } : cur,
          );
        });
        // Первоначальная синхронизация статуса записи, вотчера и очереди задач
        api
          .getRecordingStatus()
          .then((s) => useRecordingStore.getState().setRecording(s))
          .catch(() => {});
        api
          .getWatcherStatus()
          .then((w) => useRecordingStore.getState().setWatcher(w))
          .catch(() => {});
        api
          .listJobs()
          .then((jobs) => useJobsStore.getState().setJobs(jobs))
          .catch(() => {});
        if (cancelled) {
          u1();
          u2();
          u3();
          u3err();
          uNav();
          uNavRec();
          u4();
          uTasks();
          u5();
          u6();
          u7();
          u8();
        } else {
          cleanups.push(u1, u2, u3, u3err, uNav, uNavRec, u4, uTasks, u5, u6, u7, u8);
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
    if (
      selectedId &&
      selectedId !== ACTIVE_RECORDING_ID &&
      !listLoading &&
      recordings.length > 0 &&
      !recordings.some((r) => r.id === selectedId)
    ) {
      // Не сбрасываем при активном поиске или фильтрах, чтобы не терять открытую карточку
      if (
        !searchQuery &&
        !categoryFilter &&
        !groupFilter &&
        !speakerFilter &&
        !hasFilter &&
        durationFilter === "all" &&
        periodFilter === "all"
      ) {
        selectRecording(null);
      }
    }
  }, [categoryFilter, durationFilter, groupFilter, hasFilter, listLoading, periodFilter, recordings, searchQuery, selectRecording, selectedId, speakerFilter]);

  // Автопереход на экран текущей записываемой встречи при старте записи и возврат к сохранённой после остановки
  useEffect(() => {
    if (activeRecording.active) {
      lastActiveRecIdRef.current = {
        id: activeRecording.id,
        temporary: activeRecording.temporary,
      };
    }
    const wasActive = prevRecordingActiveRef.current;
    prevRecordingActiveRef.current = activeRecording.active;

    if (!wasActive && activeRecording.active) {
      if (section === "recordings") {
        selectRecording(ACTIVE_RECORDING_ID);
      }
    } else if (wasActive && !activeRecording.active) {
      if (selectedId === ACTIVE_RECORDING_ID) {
        const prev = lastActiveRecIdRef.current;
        selectRecording(!prev.temporary && prev.id ? prev.id : null);
      }
    }
  }, [activeRecording.active, activeRecording.id, activeRecording.temporary, section, selectRecording, selectedId]);

  const patchSettingsMut = useMutation({
    mutationFn: (patch: Record<string, unknown>) => api.patchSettings(patch),
    onSuccess: (updated) => {
      qc.setQueryData(["bootstrap"], (cur: typeof bootstrap) =>
        cur ? { ...cur, settings: updated } : cur,
      );
    },
  });

  const syncMut = useMutation({
    mutationFn: () =>
      trackActivity({ id: "sync-library", label: "Обновляю список встреч" }, () =>
        api.syncLibrary(),
      ),
    onSuccess: (stats) => {
      qc.setQueryData(["bootstrap"], (cur: typeof bootstrap) =>
        cur ? { ...cur, stats } : cur,
      );
      qc.invalidateQueries({ queryKey: ["recordings"] });
      qc.invalidateQueries({ queryKey: ["voices"] });
      showToast("Список встреч обновлён", "success");
    },
    onError: (err) => {
      showToast(`Не удалось обновить список встреч: ${String(err)}`, "error");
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

  // Глобальные горячие клавиши ⌘K, ⌘1, ⌘2, ⌘3, ⌘, (не перехватываем в PTY-терминале агента)
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      const mod = e.metaKey || e.ctrlKey;
      if (!mod) return;
      if (isInsideTerminal(e.target) && !e.metaKey) return;
      if (e.code === "KeyK") {
        e.preventDefault();
        setCommandPaletteOpen(true);
      } else if (e.code === "Digit1") {
        e.preventDefault();
        setSection("recordings");
      } else if (e.code === "Digit2") {
        e.preventDefault();
        setSection("tasks");
      } else if (e.code === "Digit3") {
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
        const snap = await api.getRecordingStatus().catch(() => null);
        if (snap) useRecordingStore.getState().setRecording(snap);
        if (!fin.discarded) {
          qc.invalidateQueries({ queryKey: ["recordings"] });
          selectRecording(fin.id);
          setSection("recordings");
        }
      } else {
        const snap = await api.startRecording(null, false);
        if (snap) useRecordingStore.getState().setRecording(snap);
        setSection("recordings");
        selectRecording(ACTIVE_RECORDING_ID);
      }
      clearToast();
    } catch (err) {
      showToast(String(err), "error");
    }
  }, [clearToast, qc, selectRecording, setSection, showToast]);

  // Горячая клавиша ⌘R / Ctrl+R для старта/остановки записи (не мешает Ctrl+R в PTY-терминале)
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.code === "KeyR" && !e.shiftKey && !e.altKey) {
        if (isInsideTerminal(e.target) && !e.metaKey) return;
        e.preventDefault();
        handleToggleRecord().catch(() => {});
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [handleToggleRecord]);

  const showWizard = Boolean(
    bootstrap &&
      (wizardManualOpen ||
        (!bootstrap.settings.ui.wizard_completed &&
          !bootstrap.settings.ui.terms_accepted &&
          bootstrap.stats.total_recordings === 0)),
  );

  const hasMissingRequiredModels = useMemo(
    () => (modelsQ.data ?? []).some((m) => m.required && !m.installed),
    [modelsQ.data],
  );
  const hasLegacyToClean = (legacyQ.data?.total_bytes ?? 0) >= 10 * 1024 * 1024;
  const shouldOfferUpgradeWizard =
    !upgradeWizardDone && (hasMissingRequiredModels || hasLegacyToClean);

  // Показываем hero-модалку «Что нового» один раз после обновления до текущей версии
  useEffect(() => {
    if (!bootstrap || showWizard) return;
    if (whatsNewSeen !== bootstrap.version) {
      setWhatsNewOpen(true);
    }
  }, [bootstrap, showWizard, whatsNewSeen]);

  const markWhatsNewSeen = () => {
    if (!bootstrap) return;
    setWhatsNewSeen(bootstrap.version);
    try {
      window.localStorage.setItem("meet.whats_new_seen", bootstrap.version);
    } catch {
      // ignore storage errors
    }
  };

  const handleWhatsNewChange = (open: boolean) => {
    setWhatsNewOpen(open);
    if (!open && bootstrap) {
      const wasFirstView = whatsNewSeen !== bootstrap.version;
      markWhatsNewSeen();
      if (wasFirstView && shouldOfferUpgradeWizard) {
        setUpgradeWizardOpen(true);
      }
    }
  };

  const handleCompleteUpgradeWizard = () => {
    setUpgradeWizardOpen(false);
    setUpgradeWizardDone(true);
    try {
      window.localStorage.setItem("meet.upgrade_wizard_done", "1.0");
    } catch {
      // ignore storage errors
    }
  };

  if (bootLoading || !bootstrap) {
    return (
      <div className="flex h-full w-full items-center justify-center bg-background">
        <Spinner size="md" />
      </div>
    );
  }

  return (
    <ErrorBoundary scope="root">
      <div className="flex h-full w-full overflow-hidden bg-background text-foreground">
        <AppRail
          isMac={isMac}
          syncing={syncMut.isPending}
          openTasksCount={openTasksQ.data?.length ?? 0}
          hasUnreadWhatsNew={whatsNewSeen !== bootstrap.version}
          availableUpdateVersion={availableUpdateVersion}
          onSync={() => syncMut.mutate()}
          onOpenWhatsNew={() => setWhatsNewOpen(true)}
          onOpenUpdate={() => {
            setSettingsSection("system");
            setSection("settings");
          }}
          onToggleRecord={() => {
            handleToggleRecord().catch(() => {});
          }}
        />

        <div className="flex h-full min-w-0 flex-1 flex-col overflow-hidden">
          {!(
            section === "recordings" &&
            selectedId === ACTIVE_RECORDING_ID &&
            activeRecording.active
          ) && (
            <RecordingBar
              onOpenActiveView={() => {
                setSection("recordings");
                selectRecording(ACTIVE_RECORDING_ID);
              }}
              onStopped={(id) => {
                qc.invalidateQueries({ queryKey: ["recordings"] });
                if (id) {
                  selectRecording(id);
                  setSection("recordings");
                }
              }}
            />
          )}

          {availableUpdateVersion &&
            dismissedUpdateVer !== availableUpdateVersion &&
            !(section === "settings" && settingsSection === "system") && (
              <div className="flex items-center justify-between gap-3 border-b border-emerald-500/25 bg-emerald-500/10 px-4 py-2 text-xs">
                <div className="flex min-w-0 items-center gap-2 text-foreground">
                  <ArrowDownToLine className="h-3.5 w-3.5 shrink-0 text-emerald-600 dark:text-emerald-400" />
                  <span className="truncate">
                    {availableUpdate?.is_prerelease
                      ? `Доступна новая тестовая версия Meet ${availableUpdateVersion}`
                      : `Доступна новая версия Meet ${availableUpdateVersion}`}
                  </span>
                </div>
                <div className="flex shrink-0 items-center gap-1.5">
                  <Button
                    size="sm"
                    variant="secondary"
                    className="h-7 gap-1.5 rounded-lg px-2.5 text-xs"
                    onClick={() => {
                      setSettingsSection("system");
                      setSection("settings");
                    }}
                  >
                    <ArrowDownToLine className="h-3 w-3 text-emerald-600 dark:text-emerald-400" />
                    Обновить…
                  </Button>
                  <button
                    type="button"
                    onClick={handleDismissUpdateBanner}
                    aria-label="Скрыть уведомление об обновлении"
                    title="Позже (установить можно в Настройках → Система)"
                    className="rounded-md p-1 text-muted transition-colors hover:bg-surface hover:text-foreground"
                  >
                    <X className="h-3.5 w-3.5" />
                  </button>
                </div>
              </div>
            )}

          {!legacyBannerDismissed &&
            legacyQ.data &&
            legacyQ.data.total_bytes >= 100 * 1024 * 1024 && (
              <div className="flex items-center justify-between gap-3 border-b border-border/70 bg-surface-secondary/70 px-4 py-2 text-xs">
                <div className="flex min-w-0 items-center gap-2 text-foreground">
                  <HardDrive className="h-3.5 w-3.5 shrink-0 text-accent" />
                  <span className="truncate">
                    Найдены файлы прошлой версии 0.6.x (
                    <span className="font-mono font-medium">
                      {formatStorageBytes(legacyQ.data.total_bytes)}
                    </span>
                    ) — Meet 1.0 их больше не использует
                  </span>
                </div>
                <div className="flex shrink-0 items-center gap-1.5">
                  <Button
                    size="sm"
                    variant="secondary"
                    className="h-7 gap-1.5 rounded-lg px-2.5 text-xs"
                    onClick={() => setLegacyDialogOpen(true)}
                  >
                    <Trash2 className="h-3 w-3" />
                    Очистить…
                  </Button>
                  <button
                    type="button"
                    onClick={handleDismissLegacyBanner}
                    aria-label="Скрыть напоминание об очистке"
                    title="Позже (очистить можно в Настройках → Система)"
                    className="rounded-md p-1 text-muted transition-colors hover:bg-surface hover:text-foreground"
                  >
                    <X className="h-3.5 w-3.5" />
                  </button>
                </div>
              </div>
            )}

          <div className="flex min-h-0 flex-1 overflow-hidden">
            {section === "recordings" && (
              <div className="flex h-full min-w-0 flex-1 overflow-hidden">
                <RecordingsSidebar
                  recordings={recordings}
                  allRecordings={allRecordings}
                  loading={listLoading}
                  stats={bootstrap.stats}
                  isMac={isMac}
                />
                <ErrorBoundary scope="card">
                  {selectedId === ACTIVE_RECORDING_ID && activeRecording.active ? (
                    <Suspense fallback={LazySectionFallback}>
                      <ActiveRecordingView
                        mediaPort={bootstrap.media_port}
                        mediaToken={bootstrap.media_token}
                        autoStopMinutes={
                          bootstrap.settings.recording.auto_stop_silence_minutes ?? 15
                        }
                        onStopped={(id) => {
                          qc.invalidateQueries({ queryKey: ["recordings"] });
                          qc.invalidateQueries({ queryKey: ["bootstrap"] });
                          selectRecording(id);
                        }}
                      />
                    </Suspense>
                  ) : selectedId && selectedId !== ACTIVE_RECORDING_ID ? (
                    <RecordingCard
                      key={selectedId}
                      recordingId={selectedId}
                      mediaPort={bootstrap.media_port}
                      mediaToken={bootstrap.media_token}
                      voiceThreshold={bootstrap.settings.asr.voice_threshold}
                      isMac={isMac}
                    />
                  ) : (
                    <LibraryHome
                      recordings={recordings}
                      totalCount={bootstrap.stats.total_recordings}
                      autoRecord={bootstrap.settings.auto_record}
                      onStartRecord={() => {
                        handleToggleRecord().catch(() => {});
                      }}
                      onSelectRecording={(id) => selectRecording(id)}
                    />
                  )}
                </ErrorBoundary>
              </div>
            )}

            {section === "tasks" && (
              <ErrorBoundary scope="tasks">
                <Suspense fallback={LazySectionFallback}>
                  <TasksView ownerName={bootstrap.settings.asr.owner_name} />
                </Suspense>
              </ErrorBoundary>
            )}

            {section === "voices" && (
              <ErrorBoundary scope="voices">
                <Suspense fallback={LazySectionFallback}>
                  <VoicesView isMac={isMac} />
                </Suspense>
              </ErrorBoundary>
            )}

            {section === "settings" && (
              <ErrorBoundary scope="settings">
                <Suspense fallback={LazySectionFallback}>
                  <SettingsView
                    bootstrap={bootstrap}
                    settings={bootstrap.settings}
                    onPatch={(patch) => patchSettingsMut.mutate(patch)}
                    saving={patchSettingsMut.isPending}
                    isMac={isMac}
                    onOpenWizard={() => {
                      if (bootstrap.stats.total_recordings > 0 || hasLegacyToClean) {
                        setUpgradeWizardOpen(true);
                      } else {
                        setWizardManualOpen(true);
                      }
                    }}
                    onOpenWhatsNew={() => setWhatsNewOpen(true)}
                    legacyReport={legacyQ.data ?? null}
                    onOpenLegacyCleanup={() => setLegacyDialogOpen(true)}
                  />
                </Suspense>
              </ErrorBoundary>
            )}
          </div>
        </div>

        <CommandPalette
          isDark={isDark}
          isMac={isMac}
          onToggleTheme={handleToggleTheme}
          onSync={() => syncMut.mutate()}
          onOpenTerms={() => setTermsOpen(true)}
          onOpenWhatsNew={() => setWhatsNewOpen(true)}
          onToggleRecord={() => {
            handleToggleRecord().catch(() => {});
          }}
        />

        <TermsDialog
          open={termsOpen}
          acceptedDate={bootstrap.settings.ui.terms_accepted}
          onOpenChange={setTermsOpen}
        />

        <Suspense fallback={null}>
          {whatsNewOpen && !showWizard && (
            <WhatsNewDialog
              open={whatsNewOpen && !showWizard}
              version={bootstrap.version}
              onOpenChange={handleWhatsNewChange}
              onOpenSettings={() => setSection("settings")}
              primaryLabel={
                shouldOfferUpgradeWizard ? "Настроить Meet 1.0" : "Продолжить"
              }
              onPrimaryAction={
                shouldOfferUpgradeWizard
                  ? () => {
                      markWhatsNewSeen();
                      setWhatsNewOpen(false);
                      setUpgradeWizardOpen(true);
                    }
                  : undefined
              }
            />
          )}

          {upgradeWizardOpen && !showWizard && (
            <UpgradeWizardDialog
              open={upgradeWizardOpen && !showWizard && !whatsNewOpen}
              isMac={isMac}
              version={bootstrap.version}
              settings={bootstrap.settings}
              recordingsCount={bootstrap.stats.total_recordings}
              voicesCount={bootstrap.stats.voices_count}
              legacyReport={legacyQ.data ?? null}
              cleaningLegacy={cleanLegacyMut.isPending}
              onCleanLegacy={(ids) => cleanLegacyMut.mutate(ids)}
              onPatchSettings={(patch) => patchSettingsMut.mutate(patch)}
              onOpenChange={setUpgradeWizardOpen}
              onComplete={handleCompleteUpgradeWizard}
            />
          )}

          {legacyDialogOpen && (
            <LegacyCleanupDialog
              open={legacyDialogOpen}
              report={legacyQ.data ?? null}
              busy={cleanLegacyMut.isPending}
              onOpenChange={setLegacyDialogOpen}
              onConfirm={(ids) => cleanLegacyMut.mutate(ids)}
            />
          )}

          {showWizard && (
            <FirstRunWizard
              open={showWizard}
              isMac={isMac}
              onOpenTerms={() => setTermsOpen(true)}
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
          )}
        </Suspense>

        <ActivityDock />

        {toast && (
          <div
            role="status"
            aria-live="polite"
            className={`meet-dock-in fixed left-1/2 z-50 flex max-w-md -translate-x-1/2 items-center gap-2.5 rounded-2xl border bg-surface px-3.5 py-2.5 text-xs shadow-xl ${
              section === "recordings" && selectedId ? "bottom-24" : "bottom-5"
            } ${
              toast.kind === "error"
                ? "border-danger/40 text-danger"
                : toast.kind === "success"
                  ? "border-emerald-500/35 text-foreground"
                  : "border-border/80 text-foreground"
            }`}
          >
            {toast.kind === "error" ? (
              <AlertCircle className="h-4 w-4 shrink-0 text-danger" />
            ) : toast.kind === "success" ? (
              <CheckCircle2 className="h-4 w-4 shrink-0 text-emerald-500" />
            ) : (
              <Info className="h-4 w-4 shrink-0 text-accent" />
            )}
            <span className="flex-1 leading-snug">{toast.message}</span>
            <button
              type="button"
              onClick={clearToast}
              aria-label="Закрыть уведомление"
              className="shrink-0 rounded-md p-0.5 text-muted transition-colors hover:bg-surface-secondary hover:text-foreground"
            >
              <X className="h-3.5 w-3.5" />
            </button>
          </div>
        )}
      </div>
    </ErrorBoundary>
  );
}
