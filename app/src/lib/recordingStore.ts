import { useSyncExternalStore } from "react";
import { create } from "zustand";
import type { RecordingSnapshot, WatcherSnapshot } from "./types";

const EMPTY_RECORDING: RecordingSnapshot = {
  active: false,
  id: null,
  folder: null,
  title: null,
  elapsed_s: 0,
  mic_level: 0,
  sys_level: 0,
  mic_ok: false,
  sys_ok: false,
  mic_device: null,
  sys_source: "",
  temporary: false,
  auto_started: false,
  call_app: null,
  warnings: [],
  silent_for_s: 0,
};

const EMPTY_WATCHER: WatcherSnapshot = {
  enabled: false,
  in_call: false,
  active_app: null,
  grace_remaining_s: null,
  supported: false,
};

/**
 * Высокочастотная телеметрия записи (10 Гц): уровни микрофона/системы, прошедшие секунды
 * и счётчик тишины хранятся вне основного Zustand-стора, чтобы тики `recording:levels`
 * не перерисовывали `App`, `RecordingsSidebar`, `RecordingCard` и списки.
 */
interface TelemetrySnapshot {
  elapsed_s: number;
  elapsed_sec: number;
  mic_level: number;
  sys_level: number;
  silent_for_s: number;
  silent_sec: number;
}

let telemetry: TelemetrySnapshot = {
  elapsed_s: 0,
  elapsed_sec: 0,
  mic_level: 0,
  sys_level: 0,
  silent_for_s: 0,
  silent_sec: 0,
};

const levelListeners = new Set<() => void>();
const secListeners = new Set<() => void>();

function updateTelemetry(snap: RecordingSnapshot) {
  const nextElapsedSec = Math.max(0, Math.floor(snap.elapsed_s || 0));
  const nextSilentSec = Math.max(0, Math.floor(snap.silent_for_s || 0));
  const secChanged =
    nextElapsedSec !== telemetry.elapsed_sec || nextSilentSec !== telemetry.silent_sec;
  const levelChanged =
    Math.abs((snap.mic_level || 0) - telemetry.mic_level) > 0.004 ||
    Math.abs((snap.sys_level || 0) - telemetry.sys_level) > 0.004 ||
    secChanged;

  if (!levelChanged && !secChanged) return;

  telemetry = {
    elapsed_s: snap.elapsed_s || 0,
    elapsed_sec: nextElapsedSec,
    mic_level: snap.mic_level || 0,
    sys_level: snap.sys_level || 0,
    silent_for_s: snap.silent_for_s || 0,
    silent_sec: nextSilentSec,
  };

  if (levelChanged) {
    levelListeners.forEach((fn) => fn());
  }
  if (secChanged) {
    secListeners.forEach((fn) => fn());
  }
}

function sameRecordingMeta(a: RecordingSnapshot, b: RecordingSnapshot): boolean {
  if (
    a.active !== b.active ||
    a.id !== b.id ||
    a.folder !== b.folder ||
    a.title !== b.title ||
    a.mic_ok !== b.mic_ok ||
    a.sys_ok !== b.sys_ok ||
    a.mic_device !== b.mic_device ||
    a.sys_source !== b.sys_source ||
    a.temporary !== b.temporary ||
    a.auto_started !== b.auto_started ||
    a.call_app !== b.call_app ||
    a.warnings.length !== b.warnings.length
  ) {
    return false;
  }
  for (let i = 0; i < a.warnings.length; i++) {
    if (a.warnings[i] !== b.warnings[i]) return false;
  }
  return true;
}

function sameWatcher(a: WatcherSnapshot, b: WatcherSnapshot): boolean {
  return (
    a.enabled === b.enabled &&
    a.in_call === b.in_call &&
    a.active_app === b.active_app &&
    a.grace_remaining_s === b.grace_remaining_s &&
    a.supported === b.supported
  );
}

interface RecordingStoreState {
  recording: RecordingSnapshot;
  watcher: WatcherSnapshot;
  setRecording: (snap: RecordingSnapshot) => void;
  setRecordingLevels: (snap: RecordingSnapshot) => void;
  setWatcher: (snap: WatcherSnapshot) => void;
}

export const useRecordingStore = create<RecordingStoreState>((set, get) => ({
  recording: EMPTY_RECORDING,
  watcher: EMPTY_WATCHER,
  setRecording: (recording) => {
    updateTelemetry(recording);
    if (!sameRecordingMeta(get().recording, recording)) {
      set({ recording });
    }
  },
  setRecordingLevels: (snap) => {
    updateTelemetry(snap);
    if (!sameRecordingMeta(get().recording, snap)) {
      set({ recording: snap });
    }
  },
  setWatcher: (watcher) => {
    if (!sameWatcher(get().watcher, watcher)) {
      set({ watcher });
    }
  },
}));

// Поддержка прямых `useRecordingStore.setState({ recording })` в тестах
useRecordingStore.subscribe((state, prev) => {
  if (state.recording !== prev.recording) {
    updateTelemetry(state.recording);
  }
});

const subscribeSec = (fn: () => void) => {
  secListeners.add(fn);
  return () => {
    secListeners.delete(fn);
  };
};

const subscribeLevels = (fn: () => void) => {
  levelListeners.add(fn);
  return () => {
    levelListeners.delete(fn);
  };
};

/** Прошедшие секунды записи (обновляется ровно 1 Гц). */
export function useRecordingElapsedSec(): number {
  return useSyncExternalStore(subscribeSec, () => telemetry.elapsed_sec);
}

/** Секунды тишины на обеих дорожках (обновляется 1 Гц). */
export function useRecordingSilenceSec(): number {
  return useSyncExternalStore(subscribeSec, () => telemetry.silent_sec);
}

/** Уровни микрофона и системного звука (обновляется ~10 Гц только в листовых полосках). */
export function useRecordingLevels(): { mic_level: number; sys_level: number } {
  return useSyncExternalStore(subscribeLevels, () => telemetry);
}
