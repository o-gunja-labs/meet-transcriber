/// <reference types="vite/client" />
import { invoke as tauriInvoke } from "@tauri-apps/api/core";
import type {
  AgendaItem,
  Analysis,
  AudioDevices,
  AudioPermissions,
  BackupResult,
  BootstrapPayload,
  CapturedSlideResponse,
  CategoryDef,
  ChatEntry,
  CliInstallStatus,
  DiagnosticsPayload,
  ExportResult,
  FinishedRecording,
  GroupDef,
  HarnessCommandsPayload,
  HookRunReport,
  ImproveEdit,
  JobInfo,
  KbRelocatePreview,
  KbRelocateResult,
  LegacyCleanupReport,
  LegacyCleanupResult,
  LibraryQuery,
  LibraryStats,
  LiveSegment,
  LiveSummaryState,
  ModelOption,
  ModelStatus,
  OwnerVoiceStatus,
  ProcessTapCheck,
  ProviderCheckResult,
  ProviderInfo,
  RecordingDetail,
  RecordingSnapshot,
  RecordingSummary,
  ReplacementRule,
  Settings,
  SlideCapture,
  SpeakerBriefing,
  SpeakerPanelData,
  SplitPreview,
  SplitSpeakerResult,
  UpdateInfo,
  UpdateInstallResult,
  VoiceProfile,
  WatcherSnapshot,
} from "./types";

async function invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  if (import.meta.env.DEV && typeof window !== "undefined" && !("__TAURI_INTERNALS__" in window)) {
    const { devInvoke } = await import("./devMock");
    return devInvoke<T>(cmd, args);
  }
  return tauriInvoke<T>(cmd, args);
}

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
  mergeVoices: (fromName: string, toName: string) =>
    invoke<void>("merge_voices", { fromName, toName }),
  openInFolder: (id: string) => invoke<void>("open_in_folder", { id }),
  openInTerminal: (id: string) => invoke<void>("open_in_terminal", { id }),
  openConfigFile: () => invoke<void>("open_config_file"),
  listModels: () => invoke<ModelStatus[]>("list_models"),
  downloadModel: (id: string) => invoke<void>("download_model", { id }),
  downloadDefaultModels: () => invoke<void>("download_default_models"),
  deleteModel: (id: string) => invoke<number>("delete_model", { id }),
  transcribeRecording: (id: string) =>
    invoke<JobInfo>("transcribe_recording", { id }),
  importAudioFile: (path: string, transcribe = true) =>
    invoke<RecordingSummary>("import_audio_file", { path, transcribe }),
  pickAndImportAudio: () =>
    invoke<RecordingSummary | null>("pick_and_import_audio"),
  listJobs: () => invoke<JobInfo[]>("list_jobs"),
  startRecording: (
    title?: string | null,
    temporary = false,
    withAssistant = true,
  ) =>
    invoke<RecordingSnapshot>("start_recording", {
      title: title ?? null,
      temporary,
      withAssistant,
    }),
  stopRecording: (discard = false) =>
    invoke<FinishedRecording>("stop_recording", { discard }),
  setRecordingTitle: (title: string | null) =>
    invoke<RecordingSnapshot>("set_recording_title", { title }),
  keepTemporaryRecording: () =>
    invoke<RecordingSnapshot>("keep_temporary_recording"),
  extendRecordingSilence: () => invoke<void>("extend_recording_silence"),
  getRecordingStatus: () => invoke<RecordingSnapshot>("get_recording_status"),
  listAudioDevices: () => invoke<AudioDevices>("list_audio_devices"),
  checkAudioPermissions: () => invoke<AudioPermissions>("check_audio_permissions"),
  requestAudioPermission: (kind: "microphone" | "screen") =>
    invoke<AudioPermissions>("request_audio_permission", { kind }),
  getWatcherStatus: () => invoke<WatcherSnapshot>("get_watcher_status"),
  listLlmProviders: () => invoke<ProviderInfo[]>("list_llm_providers"),
  generateSummary: (id: string, provider?: string | null, model?: string | null) =>
    invoke<string>("generate_summary", {
      id,
      provider: provider ?? null,
      model: model ?? null,
    }),
  generateAnalysis: (id: string, provider?: string | null, model?: string | null) =>
    invoke<Analysis>("generate_analysis", {
      id,
      provider: provider ?? null,
      model: model ?? null,
    }),
  generateTitle: (id: string, provider?: string | null, model?: string | null) =>
    invoke<string>("generate_title", {
      id,
      provider: provider ?? null,
      model: model ?? null,
    }),
  improveTranscript: (id: string, provider?: string | null, model?: string | null) =>
    invoke<number>("improve_transcript", {
      id,
      provider: provider ?? null,
      model: model ?? null,
    }),
  previewImproveTranscript: (
    id: string,
    scope: "terms" | "all" = "terms",
    provider?: string | null,
    model?: string | null,
  ) =>
    invoke<ImproveEdit[]>("preview_improve_transcript", {
      id,
      scope,
      provider: provider ?? null,
      model: model ?? null,
    }),
  applyImproveEdits: (
    id: string,
    edits: { index: number; new_text: string }[],
  ) => invoke<number>("apply_improve_edits", { id, edits }),
  cancelJob: (recordingId: string) =>
    invoke<boolean>("cancel_job", { recordingId }),
  askAssistant: (
    id: string,
    message: string,
    quote?: string | null,
    attachments?: string[],
  ) =>
    invoke<ChatEntry>("ask_assistant", {
      id,
      message,
      quote: quote ?? null,
      attachments: attachments && attachments.length > 0 ? attachments : null,
    }),
  respondAssistantConsent: (requestId: string, allow: boolean) =>
    invoke<boolean>("respond_assistant_consent", { requestId, allow }),
  clearAssistantChat: (id: string) =>
    invoke<void>("clear_assistant_chat", { id }),
  listRecordingSpeakers: (id: string) =>
    invoke<SpeakerPanelData>("list_recording_speakers", { id }),
  renameRecordingSpeaker: (
    id: string,
    oldName: string,
    newName: string,
    saveToVoiceDb = false,
  ) =>
    invoke<number>("rename_recording_speaker", {
      id,
      oldName,
      newName,
      saveToVoiceDb,
    }),
  undoSpeakerEdit: (id: string) => invoke<boolean>("undo_speaker_edit", { id }),
  editSegmentText: (id: string, index: number, text: string) =>
    invoke<boolean>("edit_segment_text", { id, index, text }),
  exportToKb: (id: string, force = false) =>
    invoke<ExportResult>("export_to_kb", { id, force }),
  previewKbRelocate: () => invoke<KbRelocatePreview>("preview_kb_relocate"),
  runKbRelocate: () => invoke<KbRelocateResult>("run_kb_relocate"),
  deleteRecording: (id: string) => invoke<void>("delete_recording", { id }),
  openLiveHud: () => invoke<void>("open_live_hud"),
  closeLiveHud: () => invoke<void>("close_live_hud"),
  setHudMode: (mode: "pill" | "compact" | "chat" | "wide") =>
    invoke<void>("set_hud_mode", { mode }),
  getHudMode: () => invoke<"compact" | "chat" | "wide">("get_hud_mode"),
  getHudProtected: () => invoke<boolean>("get_hud_protected"),
  setHudProtected: (protectedMode: boolean) =>
    invoke<boolean>("set_hud_protected", { protected: protectedMode }),
  getHudScreenInfo: () =>
    invoke<{
      monitor_count: number;
      single_monitor: boolean;
      work_width: number;
      work_height: number;
    }>("get_hud_screen_info"),
  getToastPayload: () =>
    invoke<{ title: string; body: string; recording: boolean } | null>(
      "get_toast_payload",
    ),
  hideProtectedToast: () => invoke<void>("hide_protected_toast"),
  setHudPinned: (pinned: boolean) =>
    invoke<boolean>("set_hud_pinned", { pinned }),
  getHudPinned: () => invoke<boolean>("get_hud_pinned"),
  toggleHudMaximize: () => invoke<boolean>("toggle_hud_maximize"),
  pickChatAttachment: () => invoke<string | null>("pick_chat_attachment"),
  savePastedImage: (
    recordingId: string | null,
    dataBase64: string,
    ext?: string,
  ) =>
    invoke<string>("save_pasted_image", {
      recordingId,
      dataBase64,
      ext: ext ?? "png",
    }),
  showMainWindow: () => invoke<void>("show_main_window"),
  openRecordingInMainWindow: (recordingId: string) =>
    invoke<void>("open_recording_in_main_window", { recordingId }),
  hideTrayPanel: () => invoke<void>("hide_tray_panel"),
  getLiveSegments: () => invoke<LiveSegment[]>("get_live_segments"),
  getLiveChat: () => invoke<ChatEntry[]>("get_live_chat"),
  getLiveSummary: () => invoke<LiveSummaryState>("get_live_summary"),
  listHarnessCommands: (recordingId?: string | null) =>
    invoke<HarnessCommandsPayload>("list_harness_commands", {
      recordingId: recordingId ?? null,
    }),
  getLiveDnd: () => invoke<boolean>("get_live_dnd"),
  setLiveDnd: (dnd: boolean) => invoke<void>("set_live_dnd", { dnd }),
  getLiveYolo: () => invoke<boolean>("get_live_yolo"),
  setLiveYolo: (on: boolean) => invoke<boolean>("set_live_yolo", { on }),
  clearLiveChat: () => invoke<void>("clear_live_chat"),
  askLiveAssistant: (message: string, attachments?: string[]) =>
    invoke<ChatEntry>("ask_live_assistant", {
      message,
      attachments: attachments && attachments.length > 0 ? attachments : null,
    }),
  clickLiveButton: (label: string) =>
    invoke<ChatEntry>("click_live_button", { label }),
  reactLiveMessage: (messageId: string, kind: "up" | "down" | "explain") =>
    invoke<ChatEntry | null>("react_live_message", { messageId, kind }),
  refreshLiveSummary: () => invoke<LiveSummaryState>("refresh_live_summary"),
  pickFolder: (title?: string) =>
    invoke<string | null>("pick_folder", { title: title ?? null }),
  openPath: (path: string) => invoke<void>("open_path", { path }),
  setAutostart: (enabled: boolean) =>
    invoke<Settings>("set_autostart", { enabled }),
  checkProcessTap: (seconds = 3) =>
    invoke<ProcessTapCheck>("check_audio_process_tap", { seconds }),
  getHotwords: () => invoke<string>("get_hotwords"),
  saveHotwords: (text: string) => invoke<void>("save_hotwords", { text }),
  getGlossary: () => invoke<string>("get_glossary"),
  saveGlossary: (text: string) => invoke<void>("save_glossary", { text }),
  testHook: (event?: string | null, recordingId?: string | null) =>
    invoke<HookRunReport>("test_hook", {
      event: event ?? null,
      recordingId: recordingId ?? null,
    }),
  getHookHistory: () => invoke<HookRunReport[]>("get_hook_history"),
  getCliStatus: () => invoke<CliInstallStatus>("get_cli_status"),
  installCliInPath: () => invoke<CliInstallStatus>("install_cli_in_path"),
  getReplacements: () => invoke<ReplacementRule[]>("get_replacements"),
  saveReplacements: (rules: ReplacementRule[]) =>
    invoke<void>("save_replacements", { rules }),
  applyTextFix: (id: string, find: string, replace: string, saveRule = false) =>
    invoke<number>("apply_text_fix", { id, find, replace, saveRule }),
  getOwnerVoice: () => invoke<OwnerVoiceStatus>("get_owner_voice"),
  enrollOwnerVoice: (seconds = 5) =>
    invoke<OwnerVoiceStatus>("enroll_owner_voice", { seconds }),
  deleteOwnerVoice: () => invoke<OwnerVoiceStatus>("delete_owner_voice"),
  deriveOwnerVoice: (recordingId?: string | null) =>
    invoke<OwnerVoiceStatus>("derive_owner_voice", {
      recordingId: recordingId ?? null,
    }),
  pickAndSetVoiceAvatar: (name: string) =>
    invoke<boolean>("pick_and_set_voice_avatar", { name }),
  deleteVoiceAvatar: (name: string) =>
    invoke<void>("delete_voice_avatar", { name }),
  listLlmModels: (provider?: string | null) =>
    invoke<ModelOption[]>("list_llm_models", { provider: provider ?? null }),
  testLlmProvider: (provider?: string | null) =>
    invoke<ProviderCheckResult>("test_llm_provider", { provider: provider ?? null }),
  getDiagnostics: () => invoke<DiagnosticsPayload>("get_diagnostics"),
  checkForUpdates: () => invoke<UpdateInfo>("check_for_updates"),
  notifyUpdateAvailable: (version: string, isPrerelease = false) =>
    invoke<void>("notify_update_available", { version, isPrerelease }),
  downloadAndInstallUpdate: (
    assetUrl: string,
    assetName: string,
    checksumsUrl?: string | null,
  ) =>
    invoke<UpdateInstallResult>("download_and_install_update", {
      assetUrl,
      assetName,
      checksumsUrl: checksumsUrl ?? null,
    }),
  scanLegacyCleanup: () => invoke<LegacyCleanupReport>("scan_legacy_cleanup"),
  runLegacyCleanup: (selectedIds?: string[] | null) =>
    invoke<LegacyCleanupResult>("run_legacy_cleanup", {
      selectedIds: selectedIds ?? null,
    }),
  createBackup: (targetDir?: string | null) =>
    invoke<BackupResult>("create_backup", { targetDir: targetDir ?? null }),
  rediarizeRecording: (
    id: string,
    voiceThreshold?: number | null,
    forceAudio = false,
  ) =>
    invoke<JobInfo>("rediarize_recording", {
      id,
      voiceThreshold: voiceThreshold ?? null,
      forceAudio,
    }),
  splitRecordingSpeaker: (id: string, speakerName: string) =>
    invoke<SplitSpeakerResult>("split_recording_speaker", { id, speakerName }),
  previewSplitSpeaker: (id: string, speakerName: string) =>
    invoke<SplitPreview>("preview_split_speaker", { id, speakerName }),
  applySplitSpeaker: (
    id: string,
    assignments: { index: number; speaker: string }[],
  ) => invoke<number>("apply_split_speaker", { id, assignments }),
  setRecordingGroup: (id: string, groupId: string | null) =>
    invoke<RecordingSummary>("set_recording_group", { id, groupId }),
  mergeRecordings: (
    ids: string[],
    title?: string | null,
    keepOriginals = true,
  ) =>
    invoke<RecordingSummary>("merge_recordings", {
      ids,
      title: title ?? null,
      keepOriginals,
    }),
  listCategories: () => invoke<CategoryDef[]>("list_categories"),
  saveCategories: (categories: CategoryDef[]) =>
    invoke<void>("save_categories", { categories }),
  listGroups: () => invoke<GroupDef[]>("list_groups"),
  saveGroups: (groups: GroupDef[]) => invoke<void>("save_groups", { groups }),
  ptySpawn: (
    recordingId: string,
    provider: string,
    cols: number,
    rows: number,
    resume = false,
  ) =>
    invoke<string>("pty_spawn", {
      recordingId,
      provider,
      cols,
      rows,
      resume,
    }),
  ptyWrite: (sessionId: string, data: string) =>
    invoke<void>("pty_write", { sessionId, data }),
  ptyResize: (sessionId: string, cols: number, rows: number) =>
    invoke<void>("pty_resize", { sessionId, cols, rows }),
  ptyKill: (sessionId: string) => invoke<void>("pty_kill", { sessionId }),
  getLiveBriefings: () => invoke<SpeakerBriefing[]>("get_live_briefings"),
  getSpeakerBriefing: (name: string) =>
    invoke<SpeakerBriefing | null>("get_speaker_briefing", { name }),
  captureLiveSlide: (caption?: string | null) =>
    invoke<CapturedSlideResponse>("capture_live_slide", { caption: caption ?? null }),
  getLiveSlides: () => invoke<SlideCapture[]>("get_live_slides"),
  getLiveAutoSlides: () => invoke<boolean>("get_live_auto_slides"),
  setLiveAutoSlides: (on: boolean) => invoke<boolean>("set_live_auto_slides", { on }),
  getRecordingSlides: (recordingId: string) =>
    invoke<SlideCapture[]>("get_recording_slides", { recordingId }),
  getLiveAgenda: () => invoke<AgendaItem[]>("get_live_agenda"),
  setLiveAgenda: (items: AgendaItem[]) =>
    invoke<AgendaItem[]>("set_live_agenda", { items }),
  toggleLiveAgendaItem: (id: string, done: boolean) =>
    invoke<AgendaItem[]>("toggle_live_agenda_item", { id, done }),
  getRecordingAgenda: (recordingId: string) =>
    invoke<AgendaItem[]>("get_recording_agenda", { recordingId }),
  saveRecordingAgenda: (recordingId: string, items: AgendaItem[]) =>
    invoke<void>("save_recording_agenda", { recordingId, items }),
  saveTextFile: (defaultName: string, content: string) =>
    invoke<boolean>("save_text_file", { defaultName, content }),
  relabelRecordingSegments: (
    id: string,
    indices: number[],
    newSpeaker: string,
  ) => invoke<number>("relabel_recording_segments", { id, indices, newSpeaker }),
};

export function audioUrl(
  mediaPort: number,
  mediaToken: string,
  recordingId: string,
  track: "both" | "sys" | "mic",
  denoise = false,
): string {
  const params = new URLSearchParams({ token: mediaToken, track });
  if (denoise) params.set("denoise", "1");
  return `http://127.0.0.1:${mediaPort}/audio/${encodeURIComponent(recordingId)}?${params.toString()}`;
}

export function voiceAvatarUrl(
  mediaPort: number,
  mediaToken: string,
  name: string,
  rev = 0,
): string {
  const params = new URLSearchParams({ token: mediaToken, v: String(rev) });
  return `http://127.0.0.1:${mediaPort}/voice-avatar/${encodeURIComponent(name)}?${params.toString()}`;
}

export function voiceSampleUrl(
  mediaPort: number,
  mediaToken: string,
  name: string,
): string {
  const params = new URLSearchParams({ token: mediaToken });
  return `http://127.0.0.1:${mediaPort}/voice-sample/${encodeURIComponent(name)}?${params.toString()}`;
}

export function slideUrl(
  mediaPort: number,
  mediaToken: string,
  recordingId: string,
  filename: string,
): string {
  if (!mediaPort || mediaToken === "dev") {
    const label = filename.replace(/\.png$/i, "").replace(/_/g, " ");
    const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="960" height="540" viewBox="0 0 960 540"><defs><linearGradient id="g" x1="0" y1="0" x2="1" y2="1"><stop offset="0%" stop-color="#141824"/><stop offset="100%" stop-color="#1e2438"/></linearGradient></defs><rect width="960" height="540" fill="url(#g)"/><rect x="44" y="42" width="872" height="456" rx="20" fill="#ffffff" fill-opacity="0.04" stroke="#ffffff" stroke-opacity="0.12"/><rect x="84" y="88" width="220" height="18" rx="9" fill="#6366f1" fill-opacity="0.7"/><rect x="84" y="132" width="520" height="12" rx="6" fill="#ffffff" fill-opacity="0.22"/><rect x="84" y="160" width="440" height="12" rx="6" fill="#ffffff" fill-opacity="0.14"/><rect x="84" y="214" width="380" height="220" rx="14" fill="#6366f1" fill-opacity="0.12" stroke="#818cf8" stroke-opacity="0.35"/><rect x="492" y="214" width="380" height="100" rx="14" fill="#10b981" fill-opacity="0.12" stroke="#34d399" stroke-opacity="0.32"/><rect x="492" y="334" width="380" height="100" rx="14" fill="#f59e0b" fill-opacity="0.12" stroke="#fbbf24" stroke-opacity="0.32"/><text x="84" y="476" fill="#cbd5e1" font-family="system-ui,sans-serif" font-size="16">${label}</text></svg>`;
    return `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`;
  }
  const params = new URLSearchParams({ token: mediaToken });
  return `http://127.0.0.1:${mediaPort}/slide/${encodeURIComponent(recordingId)}/${encodeURIComponent(filename)}?${params.toString()}`;
}
