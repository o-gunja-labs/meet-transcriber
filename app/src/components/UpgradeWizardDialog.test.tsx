// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { UpgradeWizardDialog } from "./UpgradeWizardDialog";
import { api } from "../lib/ipc";
import type { LegacyCleanupReport, ModelStatus, Settings } from "../lib/types";

afterEach(cleanup);

const MOCK_MODELS: ModelStatus[] = [
  {
    id: "gigaam-v4",
    title: "GigaAM-v4 RNN-T",
    group: "asr",
    family: "gigaam",
    language: "ru-en",
    speed: "fast",
    tags: ["RU + EN"],
    description: "Основная модель",
    size_mb: 248,
    required: true,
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
    tags: ["Базовая"],
    description: "VAD",
    size_mb: 2,
    required: true,
    installed: true,
    disk_bytes: 2_100_000,
  },
];

const MOCK_LEGACY: LegacyCleanupReport = {
  total_bytes: 3_500_000_000,
  items: [
    {
      id: "legacy-engine",
      label: "Python-движок 0.6.x (venv, PyTorch, pyannote)",
      path: "/tmp/engine",
      bytes: 3_500_000_000,
      is_dir: true,
    },
  ],
};

const MOCK_SETTINGS: Settings = {
  version: 3,
  ui: {
    theme: "dark",
    aurora: "blue",
    motion: true,
    autostart: false,
    terms_accepted: "2026-10-01",
    wizard_completed: true,
  },
  recording: {
    out_dir: null,
    voices: null,
    models_dir: null,
    mic_device: null,
    sys_device: null,
    mac_capture: "process_tap",
    skip_bluetooth_mic: true,
    opus_bitrate_kbps: 64,
    auto_stop_silence_minutes: 15,
    auto_slides: false,
  },
  auto_record: {
    enabled: false,
    grace_minutes: 10,
    min_call_seconds: 120,
    processes: [],
    browser_require_site: false,
    call_sites: [],
  },
  asr: {
    auto_transcribe: true,
    preset: "gigaam-v4",
    language: "ru",
    accelerator: "auto",
    voice_threshold: 0.75,
    mic_dedupe: true,
    mic_speakers: true,
    owner_name: "Вы",
  },
  llm: {
    provider: "auto",
    model: null,
    effort: null,
    openai_base_url: null,
    auto_summary: false,
    auto_analysis: false,
    auto_title: false,
    auto_improve: false,
  },
  assist: {
    profile: "work",
    autonomy: "auto",
    frequency: "more",
    kb_map: true,
    kb_exclude: [],
  },
  export: {
    meetings_dir: null,
    folder_template: "{date} - {title}",
    transcript_name: "Транскрипт",
    summary_name: "Итоги",
    auto_export: false,
    include_srt: false,
    include_audio: false,
    jira_base_url: null,
    jira_projects: [],
  },
  hooks: {
    post_record: false,
    post_transcribe: false,
    post_summary: false,
    command: [],
    post_transcribe_command: [],
    post_summary_command: [],
    prompt: "",
    recurring_window: null,
    recurring_prompt: "",
  },
  developer: {
    enabled: false,
    http_api_enabled: true,
    http_api_port: 8766,
    worker_idle_seconds: 600,
  },
};

vi.mock("../lib/ipc", () => ({
  api: {
    listModels: vi.fn(async () => MOCK_MODELS),
    downloadDefaultModels: vi.fn(async () => {}),
    downloadModel: vi.fn(async () => {}),
    checkAudioPermissions: vi.fn(async () => ({
      microphone: "granted",
      screen_recording: true,
      process_tap_supported: true,
      audiotap_available: true,
    })),
    requestAudioPermission: vi.fn(async () => ({
      microphone: "granted",
      screen_recording: true,
      process_tap_supported: true,
      audiotap_available: true,
    })),
    setAutostart: vi.fn(async () => MOCK_SETTINGS),
    getCliStatus: vi.fn(async () => ({
      bundled_path: "/Applications/Meet.app/Contents/Resources/meet",
      in_path: false,
      installed_path: null,
      hint: "CLI готов",
    })),
    installCliInPath: vi.fn(async () => ({
      bundled_path: "/Applications/Meet.app/Contents/Resources/meet",
      in_path: true,
      installed_path: "/usr/local/bin/meet",
      hint: "Установлено",
    })),
  },
}));

describe("UpgradeWizardDialog", () => {
  beforeEach(() => {
    vi.clearAllMocks();
  });

  it("walks through ONNX download, 0.6.x cleanup and final check", async () => {
    const onCleanLegacy = vi.fn();
    const onPatchSettings = vi.fn();
    const onComplete = vi.fn();
    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });

    render(
      <QueryClientProvider client={qc}>
        <UpgradeWizardDialog
          open={true}
          isMac={true}
          version="1.0.0-rc.1"
          settings={MOCK_SETTINGS}
          recordingsCount={24}
          voicesCount={11}
          legacyReport={MOCK_LEGACY}
          cleaningLegacy={false}
          onCleanLegacy={onCleanLegacy}
          onPatchSettings={onPatchSettings}
          onOpenChange={() => {}}
          onComplete={onComplete}
        />
      </QueryClientProvider>,
    );

    // Шаг 1: скачивание базового комплекта
    expect(await screen.findByText(/Мастер перехода на Meet 1\.0\.0-rc\.1/)).toBeInTheDocument();
    const dlBtn = await screen.findByRole("button", { name: /Скачать базовый комплект/i });
    fireEvent.click(dlBtn);
    await waitFor(() => {
      expect(api.downloadDefaultModels).toHaveBeenCalledTimes(1);
    });

    // Переходим на шаг 2: очистка 0.6.x
    fireEvent.click(screen.getByRole("button", { name: /^Далее$/i }));
    expect(screen.getByText(/Python-движок 0\.6\.x/)).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: /Очистить/i }));
    expect(onCleanLegacy).toHaveBeenCalledTimes(1);

    // Переходим на шаг 3: сводка и завершение
    fireEvent.click(screen.getByRole("button", { name: /Пропустить очистку/i }));
    expect(screen.getByText("24 встреч, 11 голосов")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: /Открыть Meet/i }));
    expect(onComplete).toHaveBeenCalledTimes(1);
  });
});
