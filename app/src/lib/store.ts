import { useSyncExternalStore } from "react";
import { create } from "zustand";

export type AppSection = "recordings" | "voices" | "settings";
export type CardTab = "transcript" | "summary" | "assistant";
export type TrackMode = "both" | "sys" | "mic";
export type PeriodFilter = "all" | "today" | "7d" | "30d";
export type SettingsSection =
  | "general"
  | "audio"
  | "recognition"
  | "ai"
  | "export"
  | "system";

interface UiStore {
  section: AppSection;
  selectedId: string | null;
  searchQuery: string;
  categoryFilter: string | null;
  groupFilter: string | null;
  periodFilter: PeriodFilter;
  speakerFilter: string | null;
  commandPaletteOpen: boolean;
  cardTab: CardTab;
  onlyImportant: boolean;
  phraseTypeFilter: string | null;
  transcriptSpeakerFilter: string | null;
  trackMode: TrackMode;
  settingsSection: SettingsSection;
  setSection: (s: AppSection) => void;
  selectRecording: (id: string | null) => void;
  setSearchQuery: (q: string) => void;
  setCategoryFilter: (cat: string | null) => void;
  setGroupFilter: (grp: string | null) => void;
  setPeriodFilter: (p: PeriodFilter) => void;
  setSpeakerFilter: (spk: string | null) => void;
  setCommandPaletteOpen: (open: boolean) => void;
  setCardTab: (tab: CardTab) => void;
  setOnlyImportant: (v: boolean) => void;
  setPhraseTypeFilter: (t: string | null) => void;
  setTranscriptSpeakerFilter: (s: string | null) => void;
  setTrackMode: (m: TrackMode) => void;
  setSettingsSection: (s: SettingsSection) => void;
}

export const useUiStore = create<UiStore>((set) => ({
  section: "recordings",
  selectedId: null,
  searchQuery: "",
  categoryFilter: null,
  groupFilter: null,
  periodFilter: "all",
  speakerFilter: null,
  commandPaletteOpen: false,
  cardTab: "transcript",
  onlyImportant: false,
  phraseTypeFilter: null,
  transcriptSpeakerFilter: null,
  trackMode: "both",
  settingsSection: "general",
  setSection: (section) => set({ section }),
  selectRecording: (selectedId) =>
    set({
      selectedId,
      phraseTypeFilter: null,
      transcriptSpeakerFilter: null,
    }),
  setSearchQuery: (searchQuery) => set({ searchQuery }),
  setCategoryFilter: (categoryFilter) => set({ categoryFilter }),
  setGroupFilter: (groupFilter) => set({ groupFilter }),
  setPeriodFilter: (periodFilter) => set({ periodFilter }),
  setSpeakerFilter: (speakerFilter) => set({ speakerFilter }),
  setCommandPaletteOpen: (commandPaletteOpen) => set({ commandPaletteOpen }),
  setCardTab: (cardTab) => set({ cardTab }),
  setOnlyImportant: (onlyImportant) => set({ onlyImportant }),
  setPhraseTypeFilter: (phraseTypeFilter) => set({ phraseTypeFilter }),
  setTranscriptSpeakerFilter: (transcriptSpeakerFilter) =>
    set({ transcriptSpeakerFilter }),
  setTrackMode: (trackMode) => set({ trackMode }),
  setSettingsSection: (settingsSection) => set({ settingsSection }),
}));

/** Внешний стор позиции плеера: обновляется ~10 раз/с без ререндера дерева App. */
type Listener = () => void;
let currentTime = 0;
let seekTarget: number | null = null;
const listeners = new Set<Listener>();
const seekListeners = new Set<(sec: number) => void>();

export const playClock = {
  getTime: () => currentTime,
  setTime(sec: number) {
    if (Math.abs(sec - currentTime) < 0.05) return;
    currentTime = sec;
    listeners.forEach((fn) => fn());
  },
  reset() {
    currentTime = 0;
    seekTarget = null;
    listeners.forEach((fn) => fn());
  },
  seek(sec: number) {
    currentTime = sec;
    seekTarget = sec;
    listeners.forEach((fn) => fn());
    seekListeners.forEach((fn) => fn(sec));
  },
  consumeSeek(): number | null {
    const t = seekTarget;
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
