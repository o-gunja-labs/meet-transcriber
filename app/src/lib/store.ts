import { useSyncExternalStore } from "react";
import { create } from "zustand";

export type AppSection = "recordings" | "voices" | "settings";
export type CardTab = "transcript" | "summary" | "assistant" | "agent";
export type TrackMode = "both" | "sys" | "mic";
export type PeriodFilter = "all" | "today" | "7d" | "30d";
export type HasFilter = "summary" | "analysis" | "transcript" | "no_transcript" | "kb";
export type DurationFilter = "all" | "short" | "medium" | "long";
export const NO_GROUP_FILTER = "__none__";
export const ACTIVE_RECORDING_ID = "__active_recording__";
export type SettingsSection =
  | "general"
  | "audio"
  | "recognition"
  | "ai"
  | "export"
  | "system";

export interface ToastNotice {
  id: number;
  kind: "info" | "success" | "error";
  message: string;
}

interface UiStore {
  section: AppSection;
  selectedId: string | null;
  searchQuery: string;
  categoryFilter: string | null;
  groupFilter: string | null;
  periodFilter: PeriodFilter;
  hasFilter: HasFilter | null;
  durationFilter: DurationFilter;
  speakerFilter: string | null;
  commandPaletteOpen: boolean;
  cardTab: CardTab;
  onlyImportant: boolean;
  phraseTypeFilter: string | null;
  transcriptSpeakerFilter: string | null;
  trackMode: TrackMode;
  playbackDenoise: boolean;
  settingsSection: SettingsSection;
  pendingAssistantPrompt: string | null;
  toast: ToastNotice | null;
  setSection: (s: AppSection) => void;
  selectRecording: (id: string | null) => void;
  setSearchQuery: (q: string) => void;
  setCategoryFilter: (cat: string | null) => void;
  setGroupFilter: (grp: string | null) => void;
  setPeriodFilter: (p: PeriodFilter) => void;
  setHasFilter: (h: HasFilter | null) => void;
  setDurationFilter: (d: DurationFilter) => void;
  setSpeakerFilter: (spk: string | null) => void;
  resetFilters: () => void;
  setCommandPaletteOpen: (open: boolean) => void;
  setCardTab: (tab: CardTab) => void;
  setOnlyImportant: (v: boolean) => void;
  setPhraseTypeFilter: (t: string | null) => void;
  setTranscriptSpeakerFilter: (s: string | null) => void;
  setTrackMode: (m: TrackMode) => void;
  setPlaybackDenoise: (on: boolean) => void;
  setSettingsSection: (s: SettingsSection) => void;
  setPendingAssistantPrompt: (prompt: string | null) => void;
  showToast: (message: string, kind?: ToastNotice["kind"]) => void;
  clearToast: () => void;
}

let toastSeq = 0;

export const useUiStore = create<UiStore>((set) => ({
  section: "recordings",
  selectedId: null,
  searchQuery: "",
  categoryFilter: null,
  groupFilter: null,
  periodFilter: "all",
  hasFilter: null,
  durationFilter: "all",
  speakerFilter: null,
  commandPaletteOpen: false,
  cardTab: "transcript",
  onlyImportant: false,
  phraseTypeFilter: null,
  transcriptSpeakerFilter: null,
  trackMode: "both",
  playbackDenoise: (() => {
    try {
      return typeof window === "undefined"
        ? true
        : localStorage.getItem("meet.player.denoise") !== "0";
    } catch {
      return true;
    }
  })(),
  settingsSection: "general",
  pendingAssistantPrompt: null,
  toast: null,
  setSection: (section) => set({ section }),
  selectRecording: (selectedId) =>
    set({
      selectedId,
      phraseTypeFilter: null,
      transcriptSpeakerFilter: null,
      onlyImportant: false,
      trackMode: "both",
    }),
  setSearchQuery: (searchQuery) => set({ searchQuery }),
  setCategoryFilter: (categoryFilter) => set({ categoryFilter }),
  setGroupFilter: (groupFilter) => set({ groupFilter }),
  setPeriodFilter: (periodFilter) => set({ periodFilter }),
  setHasFilter: (hasFilter) => set({ hasFilter }),
  setDurationFilter: (durationFilter) => set({ durationFilter }),
  setSpeakerFilter: (speakerFilter) => set({ speakerFilter }),
  resetFilters: () =>
    set({
      categoryFilter: null,
      groupFilter: null,
      periodFilter: "all",
      hasFilter: null,
      durationFilter: "all",
      speakerFilter: null,
    }),
  setCommandPaletteOpen: (commandPaletteOpen) => set({ commandPaletteOpen }),
  setCardTab: (cardTab) => set({ cardTab }),
  setOnlyImportant: (onlyImportant) => set({ onlyImportant }),
  setPhraseTypeFilter: (phraseTypeFilter) => set({ phraseTypeFilter }),
  setTranscriptSpeakerFilter: (transcriptSpeakerFilter) =>
    set({ transcriptSpeakerFilter }),
  setTrackMode: (trackMode) => set({ trackMode }),
  setPlaybackDenoise: (playbackDenoise) => {
    try {
      localStorage.setItem("meet.player.denoise", playbackDenoise ? "1" : "0");
    } catch {
      // ignore storage errors
    }
    set({ playbackDenoise });
  },
  setSettingsSection: (settingsSection) => set({ settingsSection }),
  setPendingAssistantPrompt: (pendingAssistantPrompt) =>
    set({ pendingAssistantPrompt }),
  showToast: (message, kind = "info") =>
    set({ toast: { id: ++toastSeq, kind, message } }),
  clearToast: () => set({ toast: null }),
}));

/** Внешний стор позиции плеера: обновляется ~10 раз/с без ререндера дерева App. */
type Listener = () => void;
let currentTime = 0;
let seekTarget: { recordingId: string | null; sec: number } | null = null;
const listeners = new Set<Listener>();
const seekListeners = new Set<(sec: number) => void>();

export const playClock = {
  getTime: () => currentTime,
  setTime(sec: number) {
    if (Math.abs(sec - currentTime) < 0.05) return;
    currentTime = sec;
    listeners.forEach((fn) => fn());
  },
  reset(preservePendingForId?: string) {
    currentTime = 0;
    if (!preservePendingForId || seekTarget?.recordingId !== preservePendingForId) {
      seekTarget = null;
    }
    listeners.forEach((fn) => fn());
  },
  seek(sec: number) {
    currentTime = sec;
    seekTarget = { recordingId: null, sec };
    listeners.forEach((fn) => fn());
    seekListeners.forEach((fn) => fn(sec));
  },
  /** Отложенный переход к таймкоду конкретной записи (подхватывается плеером после загрузки метаданных). */
  seekFor(recordingId: string, sec: number) {
    currentTime = sec;
    seekTarget = { recordingId, sec };
    listeners.forEach((fn) => fn());
    seekListeners.forEach((fn) => fn(sec));
  },
  consumeSeek(recordingId?: string): number | null {
    if (!seekTarget) return null;
    if (
      recordingId &&
      seekTarget.recordingId !== null &&
      seekTarget.recordingId !== recordingId
    ) {
      return null;
    }
    const t = seekTarget.sec;
    seekTarget = null;
    return t;
  },
  subscribe(fn: Listener) {
    listeners.add(fn);
    return () => {
      listeners.delete(fn);
    };
  },
  onSeek(fn: (sec: number) => void) {
    seekListeners.add(fn);
    return () => {
      seekListeners.delete(fn);
    };
  },
};

export function usePlayTime(): number {
  return useSyncExternalStore(playClock.subscribe, playClock.getTime);
}
