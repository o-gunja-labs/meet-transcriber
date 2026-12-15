import { invoke } from "@tauri-apps/api/core";
import type {
  BootstrapPayload,
  JobInfo,
  LibraryQuery,
  LibraryStats,
  ModelStatus,
  RecordingDetail,
  RecordingSummary,
  Settings,
  VoiceProfile,
} from "./types";

export const api = {
  getBootstrap: () => invoke<BootstrapPayload>("get_bootstrap"),
  getSettings: () => invoke<Settings>("get_settings"),
  patchSettings: (patch: Record<string, unknown>) =>
    invoke<Settings>("patch_settings", { patch }),
  syncLibrary: () => invoke<LibraryStats>("sync_library"),
  listRecordings: (query?: LibraryQuery) =>
    invoke<RecordingSummary[]>("list_recordings", { query: query ?? null }),
  getRecordingDetail: (id: string) =>
    invoke<RecordingDetail>("get_recording_detail", { id }),
  renameRecording: (id: string, title: string) =>
    invoke<RecordingSummary>("rename_recording", { id, title }),
  setRecordingCategory: (id: string, categoryId: string | null) =>
    invoke<RecordingSummary>("set_recording_category", {
      id,
      categoryId,
    }),
  listVoices: () => invoke<VoiceProfile[]>("list_voices"),
  setVoiceRole: (name: string, role: string | null) =>
    invoke<void>("set_voice_role", { name, role }),
  renameVoice: (oldName: string, newName: string) =>
    invoke<void>("rename_voice", { oldName, newName }),
  deleteVoice: (name: string) => invoke<void>("delete_voice", { name }),
  openInFolder: (id: string) => invoke<void>("open_in_folder", { id }),
  openInTerminal: (id: string) => invoke<void>("open_in_terminal", { id }),
  openConfigFile: () => invoke<void>("open_config_file"),
  listModels: () => invoke<ModelStatus[]>("list_models"),
  downloadModel: (id: string) => invoke<void>("download_model", { id }),
  downloadDefaultModels: () => invoke<void>("download_default_models"),
  transcribeRecording: (id: string) =>
    invoke<JobInfo>("transcribe_recording", { id }),
  importAudioFile: (path: string, transcribe = true) =>
    invoke<RecordingSummary>("import_audio_file", { path, transcribe }),
  pickAndImportAudio: () =>
    invoke<RecordingSummary | null>("pick_and_import_audio"),
  listJobs: () => invoke<JobInfo[]>("list_jobs"),
};

export function audioUrl(
  mediaPort: number,
  mediaToken: string,
  recordingId: string,
  track: "both" | "sys" | "mic",
): string {
  const params = new URLSearchParams({ token: mediaToken, track });
  return `http://127.0.0.1:${mediaPort}/audio/${encodeURIComponent(recordingId)}?${params.toString()}`;
}
