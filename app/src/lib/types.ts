export interface AvailableTracks {
  sys: boolean;
  mic: boolean;
  source: boolean;
  playback: boolean;
}

export interface RecordingSummary {
  id: string;
  path: string;
  title: string;
  title_source: string;
  started_at: string;
  duration_s: number;
  source: string;
  category_id: string | null;
  group_id: string | null;
  speakers: string[];
  has_transcript: boolean;
  has_summary: boolean;
  has_analysis: boolean;
  has_assistant_chat: boolean;
  has_audio: boolean;
  tracks: AvailableTracks;
  kb_export_path: string | null;
  transcript_phase: string | null;
  snippet: string | null;
}

export interface Segment {
  start: number;
  end: number;
  speaker: string;
  text: string;
  uncertain: boolean;
  overlap: boolean;
  track: string | null;
}

export interface WordTiming {
  start: number;
  end: number;
  text: string;
}

export interface Transcript {
  version: number;
  title: string | null;
  source: string | null;
  created_at: string | null;
  phase: string | null;
  diarization: string | null;
  asr_note: string | null;
  speakers: Record<string, string>;
  segments: Segment[];
  asr: { backend: string | null; device: string | null; model: string | null } | null;
}

export interface Chapter {
  start_i: number;
  end_i: number;
  title: string;
  short: string | null;
}

export interface Insight {
  id: string | null;
  kind: string;
  text: string;
  refs: number[];
  why: string | null;
}

export interface Analysis {
  version: number;
  model: string | null;
  created_at: number | null;
  phrase_types: Record<string, string>;
  importance: Record<string, number>;
  chapters: Chapter[];
  insights: Insight[];
  title: string | null;
  category?: string | null;
}

export interface ChatEntry {
  id: string;
  kind: string;
  text: string | null;
  at: number | null;
  seq: number | null;
  after_meeting: boolean;
  buttons?: string[];
  pin?: boolean;
  proactive?: boolean;
  reaction?: "up" | "down" | "explain" | string;
  explains?: string;
  via?: "voice" | "voice_button" | "button" | string;
}

export interface LiveSummaryItem {
  id: string;
  text: string;
}

export interface LiveSummaryTask {
  id: string;
  who?: string | null;
  what: string;
  due?: string | null;
}

export interface LiveSummaryState {
  topic: string;
  points: LiveSummaryItem[];
  decisions: LiveSummaryItem[];
  tasks: LiveSummaryTask[];
  open_questions: LiveSummaryItem[];
}

export interface HarnessCommand {
  name: string;
  hint: string;
  description: string;
  source: "meet" | "cli" | "skill" | string;
  plugin?: string | null;
  path?: string | null;
}

export interface HarnessMcpServer {
  name: string;
  status: string;
}

export interface HarnessCommandsPayload {
  provider: string;
  commands: HarnessCommand[];
  mcp_servers: HarnessMcpServer[];
}

export interface ToolEventPayload {
  recording_id?: string;
  phase: "use" | "result";
  id: string;
  name?: string;
  summary?: string;
  ok?: boolean;
  preview?: string;
}

export interface LiveToolCall {
  id: string;
  name: string;
  summary?: string;
  status: "running" | "ok" | "error";
  preview?: string;
}

export interface ConsentRequestPayload {
  request_id: string;
  recording_id?: string | null;
  tool: string;
  target: string;
  detail: string;
}

export interface RecordingDetail {
  summary: RecordingSummary;
  meta: Record<string, unknown>;
  transcript: Transcript | null;
  words: WordTiming[][] | null;
  summary_md: string | null;
  analysis: Analysis | null;
  chat: ChatEntry[];
}

export interface VoiceProfile {
  name: string;
  role: string | null;
  sample_count: number;
  embedding_dim: number;
  last_date: string | null;
  has_avatar?: boolean;
}

export interface LibraryStats {
  total_recordings: number;
  transcribed_count: number;
  total_duration_s: number;
  voices_count: number;
  categories: string[];
  speakers: string[];
  indexed_in_ms: number;
}

export type AsrPreset =
  | "gigaam-v4"
  | "gigaam-v4-ctc"
  | "gigaam-v3"
  | "gigaam-v3-ctc"
  | "parakeet-tdt-v3"
  | "whisper-turbo-ru"
  | "whisper-turbo"
  | "whisper-large-v3"
  | "whisper-medium";

export interface Settings {
  version: number;
  ui: {
    theme: "system" | "dark" | "light";
    aurora: "blue" | "violet" | "green" | "red" | "amber";
    motion: boolean;
    autostart: boolean;
    terms_accepted: string | null;
    wizard_completed: boolean;
  };
  recording: {
    out_dir: string | null;
    voices: string | null;
    models_dir: string | null;
    mic_device: string | null;
    sys_device: string | null;
    mac_capture: "process_tap" | "screencapturekit";
    skip_bluetooth_mic: boolean;
    opus_bitrate_kbps: number;
    auto_stop_silence_minutes: number;
    auto_slides: boolean;
  };
  auto_record: {
    enabled: boolean;
    grace_minutes: number;
    min_call_seconds: number;
    processes: string[];
    browser_require_site: boolean;
    call_sites: string[];
  };
  asr: {
    auto_transcribe: boolean;
    preset: AsrPreset;
    language: string;
    accelerator: "auto" | "gpu" | "cpu";
    voice_threshold: number;
    mic_dedupe: boolean;
    mic_speakers: boolean;
    owner_name: string;
  };
  llm: {
    provider: "auto" | "claude" | "codex" | "agy" | "openai";
    model: string | null;
    effort: string | null;
    openai_base_url: string | null;
    openai_api_key?: string | null;
    proxy?: string | null;
    auto_summary: boolean;
    auto_analysis: boolean;
    auto_title: boolean;
    auto_improve: boolean;
  };
  assist: {
    profile: "work" | "personal";
    autonomy: "readonly" | "confirm" | "auto";
    frequency: "less" | "normal" | "more";
    kb_map: boolean;
    kb_exclude: string[];
    voice_buttons?: boolean;
    wake_words?: string[];
  };
  export: {
    meetings_dir: string | null;
    folder_template: string;
    transcript_name: string;
    summary_name: string;
    include_transcript?: boolean;
    include_summary?: boolean;
    auto_export: boolean;
    include_srt: boolean;
    include_audio: boolean;
    jira_base_url: string | null;
    jira_projects: string[];
    jira_project_aliases?: Record<string, string[]>;
  };
  hooks: {
    post_record: boolean;
    post_transcribe: boolean;
    post_summary: boolean;
    command: string[];
    post_transcribe_command: string[];
    post_summary_command: string[];
    prompt: string;
    recurring_window: [string, string] | null;
    recurring_prompt: string;
  };
  developer: {
    enabled: boolean;
    http_api_enabled: boolean;
    http_api_port: number;
    worker_idle_seconds: number;
  };
}

export interface BootstrapPayload {
  version: string;
  platform: "macos" | "windows" | "linux";
  settings: Settings;
  stats: LibraryStats;
  media_port: number;
  media_token: string;
  recordings_dir: string;
  voices_dir: string;
  models_dir: string;
  config_path: string;
}

export interface LibraryQuery {
  q?: string | null;
  category_id?: string | null;
  group_id?: string | null;
  speaker?: string | null;
  limit?: number;
  offset?: number;
}

export interface ModelStatus {
  id: string;
  title: string;
  group: "asr" | "diarization" | "vad" | string;
  family: "gigaam" | "parakeet" | "whisper" | "system" | string;
  language: "ru-en" | "ru" | "multi" | "any" | string;
  speed: "ultra" | "fast" | "balanced" | "accurate" | string;
  tags: string[];
  description: string;
  size_mb: number;
  required: boolean;
  installed: boolean;
  disk_bytes: number;
}

export interface DownloadProgress {
  model_id: string;
  downloaded_bytes: number;
  total_bytes: number;
  stage: "downloading" | "extracting" | "done" | string;
}

export interface JobInfo {
  id: string;
  recording_id: string;
  kind: string;
  status: "queued" | "running" | "done" | "failed" | string;
  stage: string;
  percent: number;
  message: string;
  error: string | null;
}

export interface AudioDeviceInfo {
  name: string;
  is_default: boolean;
  is_bluetooth: boolean;
  sample_rate: number | null;
  channels: number | null;
}

export interface AudioDevices {
  inputs: AudioDeviceInfo[];
  outputs: AudioDeviceInfo[];
  platform: string;
  audiotap_available: boolean;
}

export interface AudioPermissions {
  microphone: "granted" | "denied" | "notDetermined" | "restricted" | "unknown" | string;
  screen_recording: boolean;
  process_tap_supported: boolean;
  audiotap_available: boolean;
}

export interface RecordingSnapshot {
  active: boolean;
  id: string | null;
  folder: string | null;
  title: string | null;
  elapsed_s: number;
  mic_level: number;
  sys_level: number;
  mic_ok: boolean;
  sys_ok: boolean;
  mic_device: string | null;
  sys_source: string;
  temporary: boolean;
  auto_started: boolean;
  call_app: string | null;
  warnings: string[];
  silent_for_s?: number;
}

export interface FinishedRecording {
  id: string;
  folder: string;
  duration_s: number;
  has_mic: boolean;
  has_sys: boolean;
  discarded: boolean;
}

export interface WatcherSnapshot {
  enabled: boolean;
  in_call: boolean;
  active_app: string | null;
  grace_remaining_s: number | null;
  supported: boolean;
}

export interface ProviderInfo {
  id: string;
  name: string;
  available: boolean;
  binary_path: string | null;
  hint: string;
}

export interface VoiceSuggestion {
  name: string;
  score_pct: number;
}

export interface SpeakerStats {
  name: string;
  segment_count: number;
  duration_s: number;
  share_pct: number;
  sample_quote: string;
  sample_start?: number | null;
  sample_end?: number | null;
  has_embedding: boolean;
  in_voice_db: boolean;
  suggestions?: VoiceSuggestion[];
}

export interface SpeakerPanelData {
  speakers: SpeakerStats[];
  can_undo: boolean;
}

export interface ExportResult {
  export_dir: string;
  written_files: string[];
  skipped_modified: string[];
  renamed_from: string | null;
}

export interface LiveSegment {
  id: string;
  start: number;
  end: number;
  speaker: string;
  text: string;
  track: string;
}

export interface ProcessTapCheck {
  ok: boolean;
  frames: number;
  peak: number;
  message: string;
}

export interface ReplacementRule {
  find: string;
  replace: string;
  case_sensitive: boolean;
}

export interface OwnerVoiceStatus {
  enrolled: boolean;
  owner_name: string;
  sample_count: number;
  updated_at: string | null;
}

export interface ModelOption {
  id: string;
  label: string;
}

export interface DiagnosticsPayload {
  version: string;
  platform: string;
  data_dir: string;
  recordings_dir: string;
  voices_dir: string;
  models_dir: string;
  recordings_bytes: number;
  models_bytes: number;
  cache_bytes: number;
  permissions: AudioPermissions;
  providers: ProviderInfo[];
  http_api_enabled: boolean;
  http_api_port: number;
  autostart_enabled: boolean;
}

export interface UpdateInfo {
  current: string;
  latest: string | null;
  has_update: boolean;
  is_prerelease?: boolean;
  url: string | null;
  notes: string | null;
  error: string | null;
  asset_name?: string | null;
  asset_url?: string | null;
  checksums_url?: string | null;
  asset_size?: number | null;
}

export interface UpdateProgress {
  stage: "downloading" | "verifying" | "installing" | string;
  downloaded_bytes: number;
  total_bytes: number;
}

export interface UpdateInstallResult {
  installed_path: string;
  sha256_verified: boolean;
  restarting: boolean;
  message: string;
}

export interface LegacyArtifact {
  id: string;
  label: string;
  path: string;
  bytes: number;
  is_dir: boolean;
  default_selected?: boolean;
  warning?: string | null;
}

export interface HookRunReport {
  event: string;
  recording_id: string;
  launched: boolean;
  command: string[];
  message: string;
  at: number;
}

export interface CliInstallStatus {
  bundled_path: string | null;
  in_path: boolean;
  installed_path: string | null;
  hint: string;
}

export interface LegacyCleanupReport {
  total_bytes: number;
  items: LegacyArtifact[];
}

export interface LegacyCleanupResult {
  freed_bytes: number;
  removed_count: number;
  errors: string[];
}

export interface CategoryDef {
  id: string;
  label: string;
  color: string | null;
}

export interface GroupDef {
  id: string;
  name: string;
  color: string | null;
}

export interface SplitSpeakerResult {
  name_a: string;
  name_b: string;
  moved: number;
}

export interface SplitSample {
  index: number;
  start: number;
  end: number;
  text: string;
}

export interface SplitGroupPreview {
  key: string;
  default_name: string;
  segment_indices: number[];
  segment_count: number;
  duration_s: number;
  share_pct: number;
  samples: SplitSample[];
}

export interface SplitPreview {
  speaker_name: string;
  total_segments: number;
  groups: SplitGroupPreview[];
}

export interface ImproveEdit {
  index: number;
  start: number;
  speaker: string;
  old_text: string;
  new_text: string;
}

export interface BackupResult {
  path: string;
  size_bytes: number;
  files_count: number;
}

export interface KbRelocateItem {
  id: string;
  from: string;
  to: string;
}

export interface KbRelocatePreview {
  count: number;
  items: KbRelocateItem[];
}

export interface KbRelocateResult {
  moved: number;
  skipped: number;
  errors: string[];
}

export interface ActionItem {
  id: string;
  recording_id: string;
  recording_title: string;
  recording_started_at: string;
  group_id: string | null;
  who: string;
  what: string;
  due: string | null;
  at_s: number | null;
  status: "open" | "done" | "dismissed" | string;
  is_manual: boolean;
  created_at: string;
}

export interface ActionItemsFilter {
  status?: "open" | "done" | "dismissed" | "all" | null;
  scope?: "all" | "mine" | "others" | null;
  who?: string | null;
  group_id?: string | null;
  q?: string | null;
  owner_name?: string | null;
}

export interface BriefingMeeting {
  id: string;
  title: string;
  started_at: string;
  snippet: string | null;
}

export interface SpeakerBriefing {
  speaker: string;
  role: string | null;
  recent_meetings: BriefingMeeting[];
  open_tasks: ActionItem[];
  detected_at_s: number;
}

export interface SlideCapture {
  id: string;
  filename: string;
  at_s: number;
  manual: boolean;
  caption: string | null;
}

export interface CapturedSlideResponse {
  slide: SlideCapture;
  path: string;
}

export interface AgendaItem {
  id: string;
  text: string;
  done: boolean;
  at_s: number | null;
  note: string | null;
}
