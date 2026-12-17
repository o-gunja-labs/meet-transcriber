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

interface RecordingStoreState {
  recording: RecordingSnapshot;
  watcher: WatcherSnapshot;
  setRecording: (snap: RecordingSnapshot) => void;
  setWatcher: (snap: WatcherSnapshot) => void;
}

export const useRecordingStore = create<RecordingStoreState>((set) => ({
  recording: EMPTY_RECORDING,
  watcher: EMPTY_WATCHER,
  setRecording: (recording) => set({ recording }),
  setWatcher: (watcher) => set({ watcher }),
}));
