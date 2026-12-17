import type {
  ActionItem,
  ActionItemsFilter,
  AgendaItem,
  AudioDevices,
  AudioPermissions,
  BootstrapPayload,
  CategoryDef,
  ChatEntry,
  DiagnosticsPayload,
  GroupDef,
  LiveSegment,
  ModelOption,
  ModelStatus,
  OwnerVoiceStatus,
  ProviderInfo,
  RecordingDetail,
  RecordingSnapshot,
  RecordingSummary,
  ReplacementRule,
  Settings,
  SlideCapture,
  SpeakerBriefing,
  SpeakerPanelData,
  VoiceProfile,
  WatcherSnapshot,
} from "./types";

const now = new Date();
const isoDaysAgo = (days: number, hh = 14, mm = 30) => {
  const d = new Date(now.getTime() - days * 86_400_000);
  d.setHours(hh, mm, 0, 0);
  return d.toISOString();
};

const devParams =
  typeof window !== "undefined" ? new URLSearchParams(window.location.search) : null;
const devThemeParam = devParams?.get("theme");
const devAuroraParam = devParams?.get("aurora");
const devMotionParam = devParams?.get("motion");

const mockModels: ModelStatus[] = [
  {
    id: "gigaam-v4",
    title: "GigaAM-v4 RNN-T",
    group: "asr",
    family: "gigaam",
    language: "ru-en",
    speed: "fast",
    tags: ["RU + EN", "Пунктуация", "Словарь терминов", "По умолчанию"],
    description: "Лучшее качество на русском и ИТ-терминах с пунктуацией, пословными таймкодами и поддержкой словаря терминов",
    size_mb: 248,
    required: true,
    installed: true,
    disk_bytes: 259_000_000,
  },
  {
    id: "gigaam-v4-ctc",
    title: "GigaAM-v4 CTC",
    group: "asr",
    family: "gigaam",
    language: "ru-en",
    speed: "ultra",
    tags: ["RU + EN", "Ускоренная CTC", "Пунктуация"],
    description: "Ускоренная версия GigaAM-v4 без авторегрессивного декодера: пунктуация, цифры и русский с английским на максимальной скорости",
    size_mb: 230,
    required: false,
    installed: false,
    disk_bytes: 0,
  },
  {
    id: "gigaam-v3",
    title: "GigaAM-v3 RNN-T",
    group: "asr",
    family: "gigaam",
    language: "ru",
    speed: "fast",
    tags: ["Только RU", "Пунктуация", "Словарь терминов"],
    description: "Классическая модель из 0.6.8 для чисто русских встреч с пунктуацией и поддержкой словаря терминов",
    size_mb: 162,
    required: false,
    installed: false,
    disk_bytes: 0,
  },
  {
    id: "gigaam-v3-ctc",
    title: "GigaAM-v3 CTC",
    group: "asr",
    family: "gigaam",
    language: "ru",
    speed: "ultra",
    tags: ["Только RU", "Самая лёгкая", "Пунктуация"],
    description: "Самая лёгкая и быстрая русская модель из 0.6.8 с пунктуацией для слабых ноутбуков",
    size_mb: 156,
    required: false,
    installed: false,
    disk_bytes: 0,
  },
  {
    id: "parakeet-tdt-v3",
    title: "Parakeet TDT 0.6B v3",
    group: "asr",
    family: "parakeet",
    language: "multi",
    speed: "fast",
    tags: ["25 языков", "RU + EN", "В 5–8× быстрее Whisper"],
    description: "Новое поколение мультиязычных моделей NVIDIA (25 языков, включая русский и английский) с пунктуацией и высокой скоростью на CPU",
    size_mb: 466,
    required: false,
    installed: false,
    disk_bytes: 0,
  },
  {
    id: "whisper-turbo-ru",
    title: "Whisper large-v3 turbo (Русский fine-tune)",
    group: "asr",
    family: "whisper",
    language: "ru-en",
    speed: "balanced",
    tags: ["RU + EN", "Fine-tune", "INT8 ONNX"],
    description: "Русский fine-tune Whisper large-v3 turbo с поддержкой английских терминов (быстрая замена faster-whisper-russian из 0.6.8)",
    size_mb: 537,
    required: false,
    installed: true,
    disk_bytes: 563_000_000,
  },
  {
    id: "whisper-turbo",
    title: "Whisper large-v3 turbo",
    group: "asr",
    family: "whisper",
    language: "multi",
    speed: "balanced",
    tags: ["99 языков", "Быстрый Whisper", "INT8 ONNX"],
    description: "Универсальный быстрый Whisper для международных встреч и смешанной речи",
    size_mb: 538,
    required: false,
    installed: false,
    disk_bytes: 0,
  },
  {
    id: "whisper-large-v3",
    title: "Whisper large-v3",
    group: "asr",
    family: "whisper",
    language: "multi",
    speed: "accurate",
    tags: ["99 языков", "Полный декодер", "INT8 ONNX"],
    description: "Флагманский стоковый Whisper из 0.6.8 с полным декодером для сложных акцентов и редких языков",
    size_mb: 1693,
    required: false,
    installed: false,
    disk_bytes: 0,
  },
  {
    id: "whisper-medium",
    title: "Whisper medium",
    group: "asr",
    family: "whisper",
    language: "multi",
    speed: "balanced",
    tags: ["99 языков", "Компактный", "INT8 ONNX"],
    description: "Компактный мультиязычный Whisper из 0.6.8 (вдвое легче large-v3)",
    size_mb: 902,
    required: false,
    installed: false,
    disk_bytes: 0,
  },
  {
    id: "silero-vad-v5",
    title: "Silero VAD v5",
    group: "vad",
    family: "system",
    language: "any",
    speed: "ultra",
    tags: ["Базовая", "Отсечение тишины"],
    description: "Детектор речи для точной нарезки без тишины и шумовых галлюцинаций",
    size_mb: 2,
    required: true,
    installed: true,
    disk_bytes: 2_100_000,
  },
  {
    id: "pyannote-seg-3",
    title: "Сегментация спикеров (Pyannote 3.0)",
    group: "diarization",
    family: "system",
    language: "any",
    speed: "fast",
    tags: ["Базовая", "Без токена HF"],
    description: "Определение границ реплик и нахлёстов без токена Hugging Face",
    size_mb: 7,
    required: true,
    installed: true,
    disk_bytes: 7_200_000,
  },
  {
    id: "wespeaker-r34",
    title: "Голоса спикеров (WeSpeaker ResNet34)",
    group: "diarization",
    family: "system",
    language: "any",
    speed: "fast",
    tags: ["Базовая", "Совместимо с 0.6.x"],
    description: "Разделение и узнавание знакомых голосов (100% совместимо с базой 0.6.x)",
    size_mb: 26,
    required: true,
    installed: true,
    disk_bytes: 27_400_000,
  },
];

let settings: Settings = {
  version: 1,
  ui: {
    theme:
      devThemeParam === "light" || devThemeParam === "dark" || devThemeParam === "system"
        ? devThemeParam
        : "dark",
    aurora:
      devAuroraParam === "blue" ||
      devAuroraParam === "violet" ||
      devAuroraParam === "green" ||
      devAuroraParam === "red" ||
      devAuroraParam === "amber"
        ? devAuroraParam
        : "blue",
    motion: devMotionParam === "off" ? false : true,
    autostart: true,
    terms_accepted: "2026-12-01",
    wizard_completed: true,
  },
  recording: {
    out_dir: "/Users/ndrsvh/MeetSync/recordings",
    voices: "/Users/ndrsvh/MeetSync/voices",
    models_dir: "/Users/ndrsvh/Library/Application Support/meet/models",
    mic_device: null,
    sys_device: null,
    mac_capture: "process_tap",
    skip_bluetooth_mic: true,
    opus_bitrate_kbps: 64,
    auto_stop_silence_minutes: 15,
    auto_slides: false,
  },
  auto_record: {
    enabled: true,
    grace_minutes: 3,
    min_call_seconds: 25,
    processes: ["Zoom", "Teams", "Telegram", "Discord", "Dion"],
    browser_require_site: true,
    call_sites: ["meet.google.com", "telemost.yandex.ru", "dion.vc", "ktalk.ru"],
  },
  asr: {
    auto_transcribe: true,
    preset: "gigaam-v4",
    language: "ru",
    accelerator: "auto",
    voice_threshold: 0.72,
    mic_dedupe: true,
    mic_speakers: true,
    owner_name: "Андрей",
  },
  llm: {
    provider: "agy",
    model: "sonnet",
    effort: "medium",
    openai_base_url: null,
    proxy: null,
    auto_summary: true,
    auto_analysis: true,
    auto_title: true,
    auto_improve: false,
  },
  assist: {
    profile: "work",
    autonomy: "confirm",
    frequency: "normal",
    kb_map: true,
    kb_exclude: ["Personal", "Passwords"],
    voice_buttons: true,
    wake_words: [],
  },
  export: {
    meetings_dir: "/Users/ndrsvh/Vaults/Work/20 Meetings",
    folder_template: "{date} - {title}",
    transcript_name: "Транскрипт",
    summary_name: "Итоги",
    include_transcript: true,
    include_summary: true,
    auto_export: false,
    include_srt: false,
    include_audio: false,
    jira_base_url: "https://tasks.volgablob.ru",
    jira_projects: ["SMDEV", "FACTORY", "FEATURES"],
    jira_project_aliases: { SMDEV: ["смдев", "эсэмдев"], FACTORY: ["фабрика"] },
  },
  hooks: {
    post_record: false,
    post_transcribe: false,
    post_summary: false,
    command: [],
    post_transcribe_command: [],
    post_summary_command: [],
    prompt: "Завершилась запись встречи, папка: {folder}. Предложи её транскрибировать.",
    recurring_window: null,
    recurring_prompt: "",
  },
  developer: {
    enabled: true,
    http_api_enabled: true,
    http_api_port: 8766,
    worker_idle_seconds: 600,
  },
};

let categories: CategoryDef[] = [
  { id: "meeting", label: "Встреча", color: "#3b82f6" },
  { id: "standup", label: "Дейлик", color: "#10b981" },
  { id: "one_on_one", label: "1-on-1", color: "#8b5cf6" },
  { id: "demo", label: "Демо", color: "#06b6d4" },
  { id: "personal", label: "Личное", color: "#ec4899" },
];

let groups: GroupDef[] = [
  { id: "meet_v1", name: "Meet 1.0", color: "#3b82f6" },
  { id: "factory", name: "Фабрика контента", color: "#10b981" },
];

let recordings: RecordingSummary[] = [
  {
    id: "2026-12-15_14-30",
    path: "/Users/ndrsvh/MeetSync/recordings/2026-12-15_14-30",
    title: "Дизайн-ревью Meet 1.0 и запуск релизной ветки",
    title_source: "user",
    started_at: isoDaysAgo(0, 14, 30),
    duration_s: 1945,
    source: "call",
    category_id: "demo",
    group_id: "meet_v1",
    speakers: ["Андрей", "Илья", "Никита", "Валерий", "Елена", "Дмитрий"],
    has_transcript: true,
    has_summary: true,
    has_analysis: true,
    has_assistant_chat: true,
    has_audio: true,
    tracks: { sys: true, mic: true, source: false, playback: true },
    kb_export_path: "/Users/ndrsvh/Vaults/Work/20 Meetings/2026-12-15 - Дизайн-ревью Meet 1.0",
    transcript_phase: null,
    snippet: null,
  },
  {
    id: "2026-12-15_10-00",
    path: "/Users/ndrsvh/MeetSync/recordings/2026-12-15_10-00",
    title: "Утренний синк по регрессу 6.3",
    title_source: "auto",
    started_at: isoDaysAgo(0, 10, 0),
    duration_s: 820,
    source: "call",
    category_id: "standup",
    group_id: "factory",
    speakers: ["Андрей", "Никита", "Илья"],
    has_transcript: true,
    has_summary: true,
    has_analysis: false,
    has_assistant_chat: false,
    has_audio: true,
    tracks: { sys: true, mic: true, source: false, playback: true },
    kb_export_path: null,
    transcript_phase: null,
    snippet: null,
  },
  {
    id: "2026-12-14_16-15",
    path: "/Users/ndrsvh/MeetSync/recordings/2026-12-14_16-15",
    title: "1-on-1 по архитектуре ONNX-воркера",
    title_source: "user",
    started_at: isoDaysAgo(1, 16, 15),
    duration_s: 2410,
    source: "call",
    category_id: "one_on_one",
    group_id: "meet_v1",
    speakers: ["Андрей", "Валерий"],
    has_transcript: true,
    has_summary: false,
    has_analysis: false,
    has_assistant_chat: false,
    has_audio: true,
    tracks: { sys: true, mic: true, source: false, playback: true },
    kb_export_path: null,
    transcript_phase: null,
    snippet: null,
  },
  {
    id: "2026-12-11_12-00",
    path: "/Users/ndrsvh/MeetSync/recordings/2026-12-11_12-00",
    title: "Планирование спринта по Smart Monitor",
    title_source: "user",
    started_at: isoDaysAgo(4, 12, 0),
    duration_s: 3180,
    source: "call",
    category_id: "meeting",
    group_id: "factory",
    speakers: ["Андрей", "Елена", "Дмитрий", "Илья"],
    has_transcript: true,
    has_summary: true,
    has_analysis: true,
    has_assistant_chat: false,
    has_audio: true,
    tracks: { sys: true, mic: true, source: false, playback: true },
    kb_export_path: null,
    transcript_phase: null,
    snippet: null,
  },
  {
    id: "2026-11-22_18-40",
    path: "/Users/ndrsvh/MeetSync/recordings/2026-11-22_18-40",
    title: "Обсуждение качества Opus 48 кГц",
    title_source: "user",
    started_at: isoDaysAgo(23, 18, 40),
    duration_s: 1290,
    source: "manual",
    category_id: "personal",
    group_id: null,
    speakers: ["Андрей"],
    has_transcript: false,
    has_summary: false,
    has_analysis: false,
    has_assistant_chat: false,
    has_audio: true,
    tracks: { sys: false, mic: true, source: false, playback: false },
    kb_export_path: null,
    transcript_phase: null,
    snippet: null,
  },
];

let voices: VoiceProfile[] = [
  { name: "Андрей", role: "Product & Engineering Lead", sample_count: 14, embedding_dim: 256, last_date: "2026-12-15" },
  { name: "Илья", role: "ML & Rust Core", sample_count: 9, embedding_dim: 256, last_date: "2026-12-15" },
  { name: "Никита", role: "Frontend & Design Systems", sample_count: 7, embedding_dim: 256, last_date: "2026-12-15" },
  { name: "Валерий", role: "Platform Architect", sample_count: 5, embedding_dim: 256, last_date: "2026-12-14" },
  { name: "Елена", role: "Delivery Manager", sample_count: 4, embedding_dim: 256, last_date: "2026-12-11" },
];

let chatEntries: ChatEntry[] = [
  {
    id: "m1",
    kind: "user",
    text: "Какие три главных решения мы приняли по интерфейсу 1.0?",
    at: Math.floor(Date.parse(isoDaysAgo(0, 14, 40)) / 1000),
    seq: 1,
    after_meeting: true,
  },
  {
    id: "m2",
    kind: "assistant",
    text: "По итогам обсуждения зафиксированы три ключевых решения:\n\n1. **Плеер в нижнем стеклянном доке** [02:14] с сегментами глав и кривой важности при наведении.\n2. **Полный отказ от системных контролов** [08:40] — единые компоненты Radix/shadcn и модалка подтверждения на все удаления.\n3. **Стек аватарок спикеров** [15:20] и сворачиваемые секции дат в списке встреч.",
    at: Math.floor(Date.parse(isoDaysAgo(0, 14, 41)) / 1000),
    seq: 2,
    after_meeting: true,
  },
];

let liveSegments: LiveSegment[] = [
  { id: "ls1", start: 4, end: 11, speaker: "Андрей", text: "Давайте посмотрим новый экран встречи и проверим, как работает живой ассистент.", track: "mic" },
  { id: "ls2", start: 12, end: 21, speaker: "Никита", text: "Нижний плеер с волной важности смотрится в разы чище, и шапка перестала давить.", track: "sys" },
  { id: "ls3", start: 23, end: 31, speaker: "Илья", text: "По скорости ONNX-движка на M2 держим стабильные 0.04x RTF на GigaAM-v4.", track: "sys" },
];

let hotwords = "VolgaBlob\nSmart Monitor\nGigaAM\nWeSpeaker\nProcess Tap\nOpenSearch";
let replacements: ReplacementRule[] = [
  { find: "волга блоб", replace: "VolgaBlob", case_sensitive: false },
  { find: "гига ам", replace: "GigaAM", case_sensitive: false },
];
let ownerVoice: OwnerVoiceStatus = {
  enrolled: true,
  owner_name: "Андрей",
  sample_count: 3,
  updated_at: isoDaysAgo(0, 12, 0),
};
let hudPinned = true;
let mockRecordingState: RecordingSnapshot = {
  active: false,
  id: null,
  folder: null,
  title: null,
  elapsed_s: 0,
  mic_level: 0.25,
  sys_level: 0.4,
  mic_ok: true,
  sys_ok: true,
  mic_device: "MacBook Pro Microphone",
  sys_source: "process_tap",
  temporary: false,
  auto_started: false,
  call_app: null,
  warnings: [],
};

function buildDetail(id: string): RecordingDetail {
  const summary = recordings.find((r) => r.id === id) ?? recordings[0];
  return {
    summary,
    meta: {
      title: summary.title,
      title_source: summary.title_source,
      source: summary.source,
      category: summary.category_id
        ? { id: summary.category_id, source: "user", confidence: 1 }
        : null,
      group: summary.group_id,
      kb_export: summary.kb_export_path
        ? { path: summary.kb_export_path, at: isoDaysAgo(0, 15, 0), files: {} }
        : null,
      system_audio: "ok",
      system_audio_reason: null,
      sleep_gaps: [],
    },
    transcript: summary.has_transcript
      ? {
          version: 1,
          title: summary.title,
          source: summary.source,
          created_at: summary.started_at,
          phase: null,
          diarization: "pyannote-3.0",
          asr_note: null,
          speakers: {},
          segments: [
            {
              start: 12,
              end: 26,
              speaker: "Андрей",
              text: "Всем привет! Сегодня закрываем визуальную полировку Meet 1.0 и проверяем, чтобы не осталось системных контролов.",
              uncertain: false,
              overlap: false,
              track: "mic",
            },
            {
              start: 28,
              end: 42,
              speaker: "Андрей",
              text: "Хочется, чтобы экран встречи выглядел как флагманский продукт — с воздухом, чёткой иерархией и нижним док-плеером.",
              uncertain: false,
              overlap: false,
              track: "mic",
            },
            {
              start: 134,
              end: 158,
              speaker: "Никита",
              text: "Договорились: выносим плеер в нижний стеклянный док с сегментами глав и кривой важности, а шапку оставляем лёгкой с underline-вкладками.",
              uncertain: false,
              overlap: false,
              track: "sys",
            },
            {
              start: 520,
              end: 548,
              speaker: "Илья",
              text: "На бэкенде уже готовы нативный ONNX-движок, 48 кГц Fullband Opus без ffmpeg и прозрачное окно HUD без внешнего квадрата.",
              uncertain: false,
              overlap: false,
              track: "sys",
            },
            {
              start: 920,
              end: 944,
              speaker: "Валерий",
              text: "Нужно обязательно прогнать весь интерфейс кликами в браузере и проверить, что удаление встречи всегда спрашивает подтверждение в модалке.",
              uncertain: false,
              overlap: false,
              track: "sys",
            },
            {
              start: 1410,
              end: 1438,
              speaker: "Елена",
              text: "Подтверждаю, после проверки можно собирать релизный бинарь и обновлять заметки к версии 1.0.0.",
              uncertain: false,
              overlap: false,
              track: "sys",
            },
          ],
          asr: { backend: "sherpa-onnx", device: "cpu", model: "gigaam-v4" },
        }
      : null,
    words: null,
    summary_md: summary.has_summary
      ? `# Итоги встречи\n\n## Принятые решения\n- Перенести аудиоплеер в нижний стеклянный док с сегментами глав и кривой важности [02:14].\n- Заменить все системные контролы на Radix/shadcn и закрыть все удаления модалкой подтверждения [08:40].\n- Сохранить лучшие находки 0.6.8: стек аватарок спикеров и сворачиваемые секции дат [15:20].\n\n## Задачи\n- [x] Убрать внешний полупрозрачный квадрат у окна Live HUD и панели трея\n- [x] Добавить микроанимации переключения вкладок и тактильный отклик кнопок\n- [ ] Провести полный визуальный аудит всех экранов и собрать релизный бандл`
      : null,
    analysis: summary.has_analysis
      ? {
          version: 1,
          model: "sonnet",
          created_at: Math.floor(Date.parse(isoDaysAgo(0, 15, 0)) / 1000),
          title: summary.title,
          chapters: [
            { title: "Цели релиза и аудит UI", short: "Цели релиза", start_i: 0, end_i: 1 },
            { title: "Нижний плеер и архитектура шапки", short: "Нижний плеер", start_i: 2, end_i: 2 },
            { title: "Производительность ONNX и Live HUD", short: "ONNX и HUD", start_i: 3, end_i: 3 },
            { title: "Финальная проверка и выпуск 1.0", short: "Выпуск 1.0", start_i: 4, end_i: 5 },
          ],
          importance: { "0": 0.45, "1": 0.6, "2": 0.92, "3": 0.78, "4": 0.88, "5": 0.55 },
          phrase_types: {
            "0": "statement",
            "1": "objection",
            "2": "decision",
            "3": "action",
            "4": "task",
            "5": "agreement",
          },
          insights: [
            {
              id: "i1",
              kind: "decision",
              text: "Перенос плеера в нижний док освободил ~110 px в шапке и удержал воспроизведение доступным на всех вкладках.",
              refs: [2],
              why: null,
            },
            {
              id: "i2",
              kind: "decision",
              text: "Полный переход на Radix/shadcn убрал 17 несогласованных системных контролов WKWebView.",
              refs: [3],
              why: null,
            },
          ],
        }
      : null,
    chat: summary.has_assistant_chat ? chatEntries : [],
  };
}

export async function devInvoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  switch (cmd) {
    case "get_bootstrap":
      return {
        version: "1.0.0",
        platform: "macos",
        settings,
        stats: {
          total_recordings: recordings.length,
          transcribed_count: recordings.filter((r) => r.has_transcript).length,
          total_duration_s: recordings.reduce((acc, r) => acc + r.duration_s, 0),
          voices_count: voices.length,
          categories: ["demo", "standup", "one_on_one", "meeting", "personal"],
          speakers: voices.map((v) => v.name),
          indexed_in_ms: 11,
        },
        media_port: 8766,
        media_token: "dev",
        recordings_dir: settings.recording.out_dir ?? "",
        voices_dir: settings.recording.voices ?? "",
        models_dir: settings.recording.models_dir ?? "",
        config_path: "/Users/ndrsvh/Library/Application Support/meet/config.json",
      } as BootstrapPayload as T;

    case "get_settings":
      return settings as T;

    case "patch_settings": {
      const p = (args?.patch ?? {}) as Record<string, Record<string, unknown>>;
      settings = {
        ...settings,
        ui: { ...settings.ui, ...(p.ui ?? {}) },
        recording: { ...settings.recording, ...(p.recording ?? {}) },
        auto_record: { ...settings.auto_record, ...(p.auto_record ?? {}) },
        asr: { ...settings.asr, ...(p.asr ?? {}) },
        llm: { ...settings.llm, ...(p.llm ?? {}) },
        assist: { ...settings.assist, ...(p.assist ?? {}) },
        export: { ...settings.export, ...(p.export ?? {}) },
        developer: { ...settings.developer, ...(p.developer ?? {}) },
      };
      return settings as T;
    }

    case "list_recordings": {
      const q = (args?.query ?? {}) as {
        q?: string | null;
        category_id?: string | null;
        group_id?: string | null;
        speaker?: string | null;
      };
      let out = [...recordings];
      if (q.q) {
        const needle = q.q.toLowerCase();
        out = out.filter((r) => r.title.toLowerCase().includes(needle));
      }
      if (q.category_id) out = out.filter((r) => r.category_id === q.category_id);
      if (q.group_id) out = out.filter((r) => r.group_id === q.group_id);
      if (q.speaker) out = out.filter((r) => r.speakers.includes(q.speaker!));
      return out as T;
    }

    case "get_recording_detail":
      return buildDetail(String(args?.id ?? recordings[0].id)) as T;

    case "rename_recording": {
      const id = String(args?.id ?? "");
      const title = String(args?.title ?? "");
      recordings = recordings.map((r) => (r.id === id ? { ...r, title } : r));
      return recordings.find((r) => r.id === id) as T;
    }

    case "set_recording_category": {
      const id = String(args?.id ?? "");
      const cat = (args?.categoryId as string | null) ?? null;
      recordings = recordings.map((r) => (r.id === id ? { ...r, category_id: cat } : r));
      return recordings.find((r) => r.id === id) as T;
    }

    case "set_recording_group": {
      const id = String(args?.id ?? "");
      const grp = (args?.groupId as string | null) ?? null;
      recordings = recordings.map((r) => (r.id === id ? { ...r, group_id: grp } : r));
      return recordings.find((r) => r.id === id) as T;
    }

    case "delete_recording": {
      const id = String(args?.id ?? "");
      recordings = recordings.filter((r) => r.id !== id);
      return undefined as T;
    }

    case "sync_library":
      return {
        total_recordings: recordings.length,
        transcribed_count: recordings.filter((r) => r.has_transcript).length,
        total_duration_s: recordings.reduce((acc, r) => acc + r.duration_s, 0),
        voices_count: voices.length,
        categories: ["demo", "standup", "one_on_one", "meeting", "personal"],
        speakers: voices.map((v) => v.name),
        indexed_in_ms: 8,
      } as T;

    case "export_to_kb": {
      const id = String(args?.id ?? "");
      const target = recordings.find((r) => r.id === id);
      const exportDir = `/Users/ndrsvh/Vaults/Work/20 Meetings/${target?.title ?? id}`;
      recordings = recordings.map((r) =>
        r.id === id ? { ...r, kb_export_path: exportDir } : r,
      );
      return {
        export_dir: exportDir,
        written_files: ["Транскрипт.md", "Итоги.md"],
        skipped_modified: [],
        renamed_from: null,
      } as T;
    }

    case "merge_recordings": {
      const ids = (args?.ids as string[]) ?? [];
      const keepOriginals = args?.keepOriginals !== false;
      const first = recordings.find((r) => ids.includes(r.id)) ?? recordings[0];
      const merged: RecordingSummary = {
        ...first,
        id: `merged-${Date.now()}`,
        title: String(args?.title ?? `${first.title} (объединённая)`),
        duration_s: recordings
          .filter((r) => ids.includes(r.id))
          .reduce((acc, r) => acc + r.duration_s, 0),
      };
      recordings = keepOriginals
        ? [merged, ...recordings]
        : [merged, ...recordings.filter((r) => !ids.includes(r.id))];
      return merged as T;
    }

    case "list_voices":
      return voices as T;

    case "set_voice_role": {
      const name = String(args?.name ?? "");
      const role = (args?.role as string | null) ?? null;
      voices = voices.map((v) => (v.name === name ? { ...v, role } : v));
      return undefined as T;
    }

    case "rename_voice": {
      const oldName = String(args?.oldName ?? "");
      const newName = String(args?.newName ?? "").trim();
      if (newName && oldName !== newName) {
        voices = voices.map((v) => (v.name === oldName ? { ...v, name: newName } : v));
      }
      return undefined as T;
    }

    case "merge_voices": {
      const fromName = String(args?.fromName ?? "");
      const toName = String(args?.toName ?? "");
      const src = voices.find((v) => v.name === fromName);
      if (src && fromName !== toName) {
        voices = voices
          .filter((v) => v.name !== fromName)
          .map((v) =>
            v.name === toName
              ? {
                  ...v,
                  sample_count: v.sample_count + src.sample_count,
                  role: v.role ?? src.role,
                }
              : v,
          );
      }
      return undefined as T;
    }

    case "delete_voice": {
      const name = String(args?.name ?? "");
      voices = voices.filter((v) => v.name !== name);
      return undefined as T;
    }

    case "list_recording_speakers":
      return {
        can_undo: true,
        speakers: [
          {
            name: "Андрей",
            segment_count: 18,
            duration_s: 640,
            share_pct: 33,
            sample_quote: "Хочется, чтобы экран встречи выглядел как флагманский продукт.",
            has_embedding: true,
            in_voice_db: true,
            suggestions: [],
          },
          {
            name: "Никита",
            segment_count: 14,
            duration_s: 520,
            share_pct: 27,
            sample_quote: "Выносим плеер в нижний стеклянный док с сегментами глав.",
            has_embedding: true,
            in_voice_db: true,
            suggestions: [],
          },
          {
            name: "Спикер 3",
            segment_count: 9,
            duration_s: 380,
            share_pct: 20,
            sample_quote: "На бэкенде уже готовы нативный ONNX-движок и 48 кГц Opus.",
            has_embedding: true,
            in_voice_db: false,
            suggestions: [
              { name: "Илья", score_pct: 87 },
              { name: "Валерий", score_pct: 61 },
            ],
          },
        ],
      } as SpeakerPanelData as T;

    case "list_categories":
      return categories as T;
    case "save_categories":
      categories = (args?.categories as CategoryDef[]) ?? categories;
      return undefined as T;
    case "list_groups":
      return groups as T;
    case "save_groups":
      groups = (args?.groups as GroupDef[]) ?? groups;
      return undefined as T;
    case "list_jobs":
      return [] as T;

    case "list_models":
      return mockModels.map((m) => ({ ...m })) as T;

    case "download_model": {
      const id = String(args?.id ?? "");
      const m = mockModels.find((x) => x.id === id);
      if (m) {
        m.installed = true;
        m.disk_bytes = m.size_mb * 1_048_576;
      }
      return undefined as T;
    }

    case "delete_model": {
      const id = String(args?.id ?? "");
      const m = mockModels.find((x) => x.id === id);
      if (m && !m.required) {
        const freed = m.disk_bytes;
        m.installed = false;
        m.disk_bytes = 0;
        if (settings.asr.preset === id) {
          settings.asr.preset = "gigaam-v4";
        }
        return freed as T;
      }
      return 0 as T;
    }

    case "list_audio_devices":
      return {
        platform: "macos",
        audiotap_available: true,
        inputs: [
          { name: "MacBook Pro Microphone", is_default: true, is_bluetooth: false, sample_rate: 48000, channels: 1 },
          { name: "AirPods Pro", is_default: false, is_bluetooth: true, sample_rate: 16000, channels: 1 },
        ],
        outputs: [
          { name: "MacBook Pro Speakers", is_default: true, is_bluetooth: false, sample_rate: 48000, channels: 2 },
        ],
      } as AudioDevices as T;

    case "check_audio_permissions":
      return {
        microphone: "granted",
        screen_recording: true,
        process_tap_supported: true,
        audiotap_available: true,
      } as AudioPermissions as T;

    case "get_recording_status":
      return mockRecordingState as T;

    case "start_recording": {
      const title = (args?.title as string | null) ?? null;
      const temporary = Boolean(args?.temporary);
      mockRecordingState = {
        ...mockRecordingState,
        active: true,
        id: `rec-${Date.now()}`,
        title,
        temporary,
        elapsed_s: 12,
        mic_level: 0.42,
        sys_level: 0.58,
        mic_ok: true,
        sys_ok: true,
        warnings: [],
        silent_for_s: 0,
      };
      return mockRecordingState as T;
    }

    case "set_recording_title": {
      mockRecordingState = {
        ...mockRecordingState,
        title: (args?.title as string | null) ?? null,
      };
      return mockRecordingState as T;
    }

    case "stop_recording": {
      const discard = Boolean(args?.discard);
      const id = mockRecordingState.id ?? `rec-${Date.now()}`;
      mockRecordingState = {
        ...mockRecordingState,
        active: false,
        id: null,
        title: null,
        temporary: false,
        elapsed_s: 0,
      };
      return {
        id,
        folder: `/Users/ndrsvh/MeetSync/recordings/${id}`,
        duration_s: 12,
        has_mic: true,
        has_sys: true,
        discarded: discard,
      } as T;
    }

    case "get_watcher_status":
      return {
        enabled: true,
        in_call: false,
        active_app: null,
        grace_remaining_s: null,
        supported: true,
      } as WatcherSnapshot as T;

    case "list_llm_providers":
      return [
        { id: "agy", name: "Antigravity CLI (agy)", available: true, binary_path: "/usr/local/bin/agy", hint: "Подключён" },
        { id: "claude", name: "Claude Code", available: true, binary_path: "/usr/local/bin/claude", hint: "Подключён" },
        { id: "codex", name: "OpenAI Codex", available: false, binary_path: null, hint: "Не найден в PATH" },
        { id: "openai", name: "OpenAI / Ollama API", available: false, binary_path: null, hint: "Укажите URL" },
      ] as ProviderInfo[] as T;

    case "list_llm_models":
      return [
        { id: "sonnet", label: "Claude Sonnet 4.5" },
        { id: "gemini-2.5-pro", label: "Gemini 2.5 Pro" },
        { id: "opus", label: "Claude Opus 4" },
      ] as ModelOption[] as T;

    case "get_hotwords":
      return hotwords as T;
    case "save_hotwords":
      hotwords = String(args?.text ?? "");
      return undefined as T;
    case "get_replacements":
      return replacements as T;
    case "save_replacements":
      replacements = (args?.rules as ReplacementRule[]) ?? replacements;
      return undefined as T;
    case "apply_text_fix":
      return 2 as T;
    case "get_owner_voice":
      return ownerVoice as T;
    case "enroll_owner_voice":
      ownerVoice = {
        ...ownerVoice,
        enrolled: true,
        sample_count: ownerVoice.sample_count + 1,
        updated_at: new Date().toISOString().slice(0, 10),
      };
      return ownerVoice as T;
    case "delete_owner_voice":
      ownerVoice = {
        ...ownerVoice,
        enrolled: false,
        sample_count: 0,
        updated_at: null,
      };
      return ownerVoice as T;
    case "derive_owner_voice":
      ownerVoice = {
        ...ownerVoice,
        enrolled: true,
        sample_count: ownerVoice.sample_count + 1,
        updated_at: new Date().toISOString().slice(0, 10),
      };
      return ownerVoice as T;
    case "pick_and_set_voice_avatar": {
      const name = String(args?.name ?? "");
      voices = voices.map((v) =>
        v.name === name ? { ...v, has_avatar: true } : v,
      );
      return true as T;
    }
    case "delete_voice_avatar": {
      const name = String(args?.name ?? "");
      voices = voices.map((v) =>
        v.name === name ? { ...v, has_avatar: false } : v,
      );
      return undefined as T;
    }
    case "get_hud_pinned":
      return hudPinned as T;
    case "set_hud_pinned":
      hudPinned = Boolean(args?.pinned);
      return hudPinned as T;
    case "get_live_segments":
      return liveSegments as T;
    case "get_live_chat":
      return chatEntries as T;
    case "list_harness_commands":
      return {
        provider: "agy",
        commands: [
          { name: "summary", hint: "", description: "Краткие промежуточные итоги обсуждения", source: "meet" },
          { name: "tasks", hint: "", description: "Список задач и договорённостей со звонка", source: "meet" },
          { name: "decisions", hint: "", description: "Какие решения уже приняты", source: "meet" },
          { name: "risks", hint: "", description: "Риски и открытые вопросы прямо сейчас", source: "meet" },
          { name: "brief", hint: "", description: "Что было за последние 5 минут и что ждут от вас", source: "meet" },
          { name: "help", hint: "", description: "Показать все команды и доступные навыки харнесса", source: "meet" },
          { name: "mcp", hint: "", description: "Список настроенных MCP-серверов харнесса", source: "meet" },
          { name: "model", hint: "[модель]", description: "Показать текущую модель или переключить модель", source: "meet" },
          { name: "clear", hint: "", description: "Очистить переписку текущей сессии", source: "meet" },
          { name: "plan", hint: "[задача]", description: "Пошаговое планирование перед выполнением", source: "cli" },
          { name: "compact", hint: "[указание]", description: "Сжать контекст разговора", source: "cli" },
          { name: "newbug", hint: "[описание]", description: "Оформить баг в Jira-проект SMDEV", source: "skill", plugin: "tasks-powers" },
          { name: "supreply", hint: "[заявка]", description: "Разобрать заявку клиента из поддержки", source: "skill", plugin: "integrator-powers" },
        ],
        mcp_servers: [
          { name: "vb-jira-tasks", status: "configured" },
          { name: "vb-atlas", status: "configured" },
        ],
      } as T;
    case "get_live_summary":
    case "refresh_live_summary":
      return {
        topic: "Обсуждение стенда и релиза",
        points: [{ id: "p1", text: "Агрегации на тестовом стенде работают медленно" }],
        decisions: [],
        tasks: [],
        open_questions: [],
      } as T;
    case "react_live_message":
      return null as T;
    case "clear_assistant_chat":
    case "clear_live_chat":
      chatEntries = [];
      return undefined as T;
    case "rediarize_recording":
      return {
        id: `job-${Date.now()}`,
        recording_id: String(args?.id ?? ""),
        kind: "rediarize",
        status: "done",
        stage: "done",
        percent: 100,
        message: "Спикеры обновлены за 1.2 с (3 спикеров)",
        error: null,
      } as T;
    case "cancel_job":
      return true as T;
    case "preview_improve_transcript":
      return [
        {
          index: 0,
          start: 12,
          speaker: "Андрей",
          old_text: "Всем привет! Давайте зафиксируем ключевые решения по интерфейсу 1.0 перед запуском ветки.",
          new_text: "Всем привет! Давайте зафиксируем ключевые решения по интерфейсу Meet 1.0 перед запуском релизной ветки.",
        },
        {
          index: 2,
          start: 28,
          speaker: "Никита",
          old_text: "Убрали все нативные контролы WKWebView и собрали на Radix и shadcn.",
          new_text: "Убрали все нативные контролы WKWebView и собрали интерфейс на Radix UI и shadcn/ui.",
        },
      ] as T;
    case "apply_improve_edits": {
      const edits = (args?.edits as unknown[]) ?? [];
      return edits.length as T;
    }
    case "preview_split_speaker": {
      const name = String(args?.speakerName ?? "Спикер 3");
      return {
        speaker_name: name,
        total_segments: 6,
        groups: [
          {
            key: "a",
            default_name: name,
            segment_indices: [0, 2, 4],
            segment_count: 3,
            duration_s: 210,
            share_pct: 58,
            samples: [
              { index: 0, start: 12, end: 24, text: "На бэкенде уже готовы нативный ONNX-движок и 48 кГц Opus." },
              { index: 2, start: 134, end: 148, text: "Кэшируем эмбеддинги сегментов, чтобы переразделение работало за секунды." },
            ],
          },
          {
            key: "b",
            default_name: `${name} (Б)`,
            segment_indices: [1, 3, 5],
            segment_count: 3,
            duration_s: 152,
            share_pct: 42,
            samples: [
              { index: 1, start: 46, end: 58, text: "Давайте ещё проверим переключение дорожек на узком окне." },
              { index: 3, start: 215, end: 229, text: "Да, и добавим подтверждения перед всеми удалениями." },
            ],
          },
        ],
      } as T;
    }
    case "apply_split_speaker": {
      const assigns = (args?.assignments as unknown[]) ?? [];
      return assigns.length as T;
    }
    case "split_recording_speaker": {
      const name = String(args?.speakerName ?? "Спикер");
      return { name_a: `${name} A`, name_b: `${name} B`, moved: 4 } as T;
    }
    case "ask_live_assistant":
    case "click_live_button":
    case "respond_assistant_consent":
      return true as T;
    case "ask_assistant": {
      const msg = String(args?.message ?? "");
      const nowSec = Math.floor(Date.now() / 1000);
      const nextSeq = chatEntries.length + 1;
      const userMsg: ChatEntry = {
        id: `u-${Date.now()}`,
        kind: "user",
        text: msg,
        at: nowSec,
        seq: nextSeq,
        after_meeting: true,
      };
      const botMsg: ChatEntry = {
        id: `a-${Date.now() + 1}`,
        kind: "assistant",
        text: `Готово! Проверил контекст встречи по запросу «${msg}»: всё зафиксировано в итогах [02:14].`,
        at: nowSec + 1,
        seq: nextSeq + 1,
        after_meeting: true,
      };
      chatEntries = [...chatEntries, userMsg, botMsg];
      return botMsg as T;
    }
    case "get_diagnostics":
      return {
        version: "1.0.0",
        platform: "macos",
        data_dir: "/Users/ndrsvh/Library/Application Support/meet",
        recordings_dir: settings.recording.out_dir ?? "",
        voices_dir: settings.recording.voices ?? "",
        models_dir: settings.recording.models_dir ?? "",
        recordings_bytes: 1_240_000_000,
        models_bytes: 295_000_000,
        cache_bytes: 18_400_000,
        permissions: {
          microphone: "granted",
          screen_recording: true,
          process_tap_supported: true,
          audiotap_available: true,
        },
        providers: [
          { id: "agy", name: "Antigravity CLI", available: true, binary_path: "/usr/local/bin/agy", hint: "" },
          { id: "claude", name: "Claude Code", available: true, binary_path: "/usr/local/bin/claude", hint: "" },
        ],
        http_api_enabled: true,
        http_api_port: 8766,
        autostart_enabled: true,
      } as DiagnosticsPayload as T;
    case "check_for_updates":
      return {
        current: "1.0.0-rc.1",
        latest: "1.0.0-rc.2",
        has_update: true,
        is_prerelease: true,
        url: "https://github.com/rnv812/meet-transcriber/releases/tag/v1.0.0-rc.2",
        notes: "Обновление с проверкой SHA-256",
        error: null,
        asset_name: "Meet_1.0.0-rc.2_aarch64.dmg",
        asset_url:
          "https://github.com/rnv812/meet-transcriber/releases/download/v1.0.0-rc.2/Meet_1.0.0-rc.2_aarch64.dmg",
        checksums_url:
          "https://github.com/rnv812/meet-transcriber/releases/download/v1.0.0-rc.2/SHA256SUMS.txt",
        asset_size: 48 * 1024 * 1024,
      } as T;
    case "notify_update_available":
      return undefined as T;
    case "download_and_install_update":
      return {
        downloaded_path: "/tmp/meet-update/Meet_1.0.0-rc.2_aarch64.dmg",
        sha256_verified: true,
        restarting: false,
        message: "Обновление скачано и проверено по SHA-256 (демо-режим)",
      } as T;
    case "scan_legacy_cleanup":
      return {
        total_bytes: 0,
        items: [],
      } as T;
    case "run_legacy_cleanup":
      return {
        freed_bytes: 0,
        removed_count: 0,
        errors: [],
      } as T;
    case "get_glossary":
      return "Smart Monitor — платформа наблюдаемости и безопасности\nOpenSearch — поисковый кластер" as T;
    case "save_glossary":
      return undefined as T;
    case "test_hook":
      return {
        event: String(args?.event ?? "post_record"),
        recording_id: "2026-12-16_12-00",
        launched: true,
        command: ["echo", "ok"],
        message: "Тестовый запуск выполнен (dev-мок)",
        at: Date.now() / 1000,
      } as T;
    case "get_hook_history":
      return [] as T;
    case "get_cli_status":
      return {
        bundled_path: "/Applications/Meet.app/Contents/Resources/meet",
        in_path: false,
        installed_path: null,
        hint: "Утилита meet встроена в приложение — можно добавить в PATH одной кнопкой",
      } as T;
    case "install_cli_in_path":
      return {
        bundled_path: "/Applications/Meet.app/Contents/Resources/meet",
        in_path: true,
        installed_path: "/Users/ndrsvh/.local/bin/meet",
        hint: "Команда meet доступна в терминале и скриптах",
      } as T;
    case "preview_kb_relocate":
      return { count: 0, items: [] } as T;
    case "run_kb_relocate":
      return { moved: 0, skipped: 0, errors: [] } as T;
    case "keep_temporary_recording":
      mockRecordingState = { ...mockRecordingState, temporary: false };
      return mockRecordingState as T;
    case "extend_recording_silence":
      mockRecordingState = { ...mockRecordingState, silent_for_s: 0 };
      return undefined as T;
    case "get_live_yolo":
      return Boolean((window as unknown as { __meetYolo?: boolean }).__meetYolo) as T;
    case "set_live_yolo": {
      const next = Boolean(args?.on);
      (window as unknown as { __meetYolo?: boolean }).__meetYolo = next;
      return next as T;
    }
    case "create_backup":
      return {
        path: "/Users/ndrsvh/Library/Application Support/meet/backups/meet-backup-2026-12-16_15-30-00.tar.bz2",
        size_bytes: 184_320,
        files_count: 9,
      } as T;
    case "save_pasted_image":
      return `/tmp/paste-${Date.now()}.${String(args?.ext ?? "png")}` as T;
    case "pick_chat_attachment":
      return `/tmp/attachment-${Date.now()}.png` as T;
    case "set_autostart":
      settings = { ...settings, ui: { ...settings.ui, autostart: Boolean(args?.enabled) } };
      return settings as T;
    case "pty_spawn":
      return `mock-pty-${Date.now()}` as T;
    case "pty_write":
    case "pty_resize":
    case "pty_kill":
      return undefined as T;
    case "list_action_items": {
      const f = (args?.filter ?? {}) as ActionItemsFilter;
      const status = f.status ?? "open";
      const scope = f.scope ?? "all";
      const q = (f.q ?? "").trim().toLowerCase();
      const whoFilter = (f.who ?? "").trim().toLowerCase();
      const groupFilter = (f.group_id ?? "").trim();
      const out = mockActionItems.filter((item) => {
        if (status !== "all" && item.status !== status) return false;
        const isMine =
          item.who.toLowerCase().includes("вы") ||
          item.who.toLowerCase().includes("андрей сивуха");
        if (scope === "mine" && !isMine) return false;
        if (scope === "others" && isMine) return false;
        if (whoFilter && !item.who.toLowerCase().includes(whoFilter)) return false;
        if (groupFilter && item.group_id !== groupFilter) return false;
        if (
          q &&
          !`${item.what} ${item.who} ${item.recording_title} ${item.due ?? ""}`
            .toLowerCase()
            .includes(q)
        ) {
          return false;
        }
        return true;
      });
      return out as T;
    }
    case "set_action_item_status": {
      const id = String(args?.id ?? "");
      const status = String(args?.status ?? "open");
      mockActionItems = mockActionItems.map((it) =>
        it.id === id ? { ...it, status } : it,
      );
      return undefined as T;
    }
    case "add_manual_action_item": {
      const item: ActionItem = {
        id: `m_${Date.now().toString(36)}`,
        recording_id: String(args?.recordingId ?? ""),
        recording_title: args?.recordingId ? "Архитектурный синк" : "Личная задача",
        recording_started_at: new Date().toISOString(),
        group_id: (args?.groupId as string | null) ?? null,
        who: String(args?.who ?? "Вы").trim() || "Вы",
        what: String(args?.what ?? "").trim(),
        due: (args?.due as string | null) ?? null,
        at_s: null,
        status: "open",
        is_manual: true,
        created_at: new Date().toISOString(),
      };
      mockActionItems = [item, ...mockActionItems];
      return item as T;
    }
    case "delete_manual_action_item": {
      const id = String(args?.id ?? "");
      const before = mockActionItems.length;
      mockActionItems = mockActionItems.filter((it) => it.id !== id);
      return (mockActionItems.length !== before) as T;
    }
    case "get_live_briefings":
      return mockLiveBriefings as T;
    case "get_speaker_briefing": {
      const name = String(args?.name ?? "").toLowerCase();
      return (mockLiveBriefings.find((b) => b.speaker.toLowerCase() === name) ?? null) as T;
    }
    case "capture_live_slide": {
      const idx = mockLiveSlides.length + 1;
      const at_s = Math.round(mockRecordingState.elapsed_s || 145);
      const slide: SlideCapture = {
        id: `slide_${Date.now().toString(36)}`,
        filename: `slide_${String(idx).padStart(3, "0")}_${at_s}s.png`,
        at_s,
        manual: true,
        caption: (args?.caption as string | null) ?? "Снимок экрана",
      };
      mockLiveSlides = [...mockLiveSlides, slide];
      return { slide, path: `/tmp/meet-slides/${slide.filename}` } as T;
    }
    case "get_live_slides":
      return mockLiveSlides as T;
    case "get_live_auto_slides":
      return mockAutoSlides as T;
    case "set_live_auto_slides":
      mockAutoSlides = Boolean(args?.on);
      return mockAutoSlides as T;
    case "get_recording_slides":
      return mockRecordingSlides as T;
    case "get_live_agenda":
      return mockLiveAgenda as T;
    case "set_live_agenda":
      mockLiveAgenda = Array.isArray(args?.items)
        ? (args.items as AgendaItem[])
        : [];
      return mockLiveAgenda as T;
    case "toggle_live_agenda_item": {
      const id = String(args?.id ?? "");
      const done = Boolean(args?.done);
      mockLiveAgenda = mockLiveAgenda.map((item) =>
        item.id === id
          ? { ...item, done, at_s: done ? item.at_s ?? 132 : null }
          : item,
      );
      return mockLiveAgenda as T;
    }
    case "get_recording_agenda":
      return mockRecordingAgenda as T;
    case "save_recording_agenda":
      mockRecordingAgenda = Array.isArray(args?.items)
        ? (args.items as AgendaItem[])
        : [];
      return undefined as T;
    case "get_live_dnd":
      return Boolean((window as unknown as { __meetDnd?: boolean }).__meetDnd) as T;
    case "set_live_dnd":
      (window as unknown as { __meetDnd?: boolean }).__meetDnd = Boolean(args?.dnd);
      return undefined as T;
    case "open_recording_in_main_window":
      return undefined as T;
    case "save_text_file":
      return false as T;
    case "relabel_recording_segments":
      return Array.isArray(args?.indices) ? (args.indices.length as T) : (0 as T);
    default:
      return undefined as T;
  }
}

let mockActionItems: ActionItem[] = [
  {
    id: "t_101",
    recording_id: "2026-12-16_12-00",
    recording_title: "Ежедневный стендап и обсуждение трассировок",
    recording_started_at: isoDaysAgo(0, 10, 0),
    group_id: "work",
    who: "Вы",
    what: "Разобрать проблемы трансляции в SQL по Иннотеху и передать баги в разработку",
    due: "Сегодня",
    at_s: 366,
    status: "open",
    is_manual: false,
    created_at: isoDaysAgo(0, 10, 0),
  },
  {
    id: "t_102",
    recording_id: "2026-12-16_12-00",
    recording_title: "Ежедневный стендап и обсуждение трассировок",
    recording_started_at: isoDaysAgo(0, 10, 0),
    group_id: "work",
    who: "Андрей Алейников",
    what: "Проверить сборку Meet 1.0 на Windows 26H2 на живом звонке в Дионе",
    due: "До пятницы",
    at_s: 422,
    status: "open",
    is_manual: false,
    created_at: isoDaysAgo(0, 10, 0),
  },
  {
    id: "t_103",
    recording_id: "2026-12-15_16-30",
    recording_title: "Ревью архитектуры хранилища и ClickHouse",
    recording_started_at: isoDaysAgo(1, 16, 30),
    group_id: "work",
    who: "Егор",
    what: "Замерить время агрегаций после переноса витрины в ClickHouse",
    due: "Завтра",
    at_s: 815,
    status: "open",
    is_manual: false,
    created_at: isoDaysAgo(1, 16, 30),
  },
  {
    id: "t_104",
    recording_id: "2026-12-15_16-30",
    recording_title: "Ревью архитектуры хранилища и ClickHouse",
    recording_started_at: isoDaysAgo(1, 16, 30),
    group_id: "work",
    who: "Вы",
    what: "Добавить настройку слова-обращения и вернуть режим YOLO в живом ассистенте",
    due: null,
    at_s: 210,
    status: "done",
    is_manual: false,
    created_at: isoDaysAgo(1, 16, 30),
  },
];

const mockLiveBriefings: SpeakerBriefing[] = [
  {
    speaker: "Андрей Алейников",
    role: "Архитектор решений",
    detected_at_s: 14,
    recent_meetings: [
      {
        id: "2026-12-16_12-00",
        title: "Ежедневный стендап и обсуждение трассировок",
        started_at: isoDaysAgo(0, 10, 0),
        snippet: "Проверили новый экран живой встречи, защиту от случайных срабатываний и режим YOLO.",
      },
      {
        id: "2026-12-15_16-30",
        title: "Ревью архитектуры хранилища и ClickHouse",
        started_at: isoDaysAgo(1, 16, 30),
        snippet: "Согласовали перенос тяжёлых агрегаций на витрину ClickHouse.",
      },
    ],
    open_tasks: [mockActionItems[1]],
  },
];

let mockAutoSlides = false;
let mockLiveSlides: SlideCapture[] = [
  {
    id: "sl_1",
    filename: "slide_001_42s.png",
    at_s: 42,
    manual: false,
    caption: "Схема пайплайна сбора трассировок",
  },
  {
    id: "sl_2",
    filename: "slide_002_118s.png",
    at_s: 118,
    manual: true,
    caption: "График задержек OpenSearch vs ClickHouse",
  },
];

const mockRecordingSlides: SlideCapture[] = [
  {
    id: "rsl_1",
    filename: "slide_001_65s.png",
    at_s: 65,
    manual: false,
    caption: "Архитектура контура трассировок",
  },
  {
    id: "rsl_2",
    filename: "slide_002_310s.png",
    at_s: 310,
    manual: true,
    caption: "План пилота и сроки релиза",
  },
];

let mockLiveAgenda: AgendaItem[] = [
  {
    id: "ag_1",
    text: "Проверить статус по медленным агрегациям в OpenSearch",
    done: true,
    at_s: 74,
    note: "Перенесли тяжёлый join на витрину ClickHouse",
  },
  {
    id: "ag_2",
    text: "Согласовать дату выпуска v1.0.0-rc.6 и план теста на Windows",
    done: false,
    at_s: null,
    note: null,
  },
  {
    id: "ag_3",
    text: "Определить ответственного за обновление документации пилота",
    done: false,
    at_s: null,
    note: null,
  },
];

let mockRecordingAgenda: AgendaItem[] = [
  {
    id: "rag_1",
    text: "Демонстрация нового экрана живой встречи",
    done: true,
    at_s: 120,
    note: "Показали ленту реплик, брифинг и скиллы",
  },
  {
    id: "rag_2",
    text: "Границы автономности и режим YOLO",
    done: true,
    at_s: 390,
    note: "Решили оставить YOLO сессионным с защитой от чужих реплик",
  },
];
