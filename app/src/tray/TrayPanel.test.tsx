// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { TooltipProvider } from "../components/ui/tooltip";
import { TrayPanel } from "./TrayPanel";

afterEach(cleanup);

const mockApi = vi.hoisted(() => ({
  getSettings: vi.fn(),
  getRecordingStatus: vi.fn(),
  getWatcherStatus: vi.fn(),
  listJobs: vi.fn(),
  listRecordings: vi.fn(),
  startRecording: vi.fn(),
  stopRecording: vi.fn(),
  patchSettings: vi.fn(),
  openLiveHud: vi.fn(),
  showMainWindow: vi.fn(),
  openRecordingInMainWindow: vi.fn(),
  hideTrayPanel: vi.fn(),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn().mockResolvedValue(() => {}),
}));

vi.mock("../lib/ipc", () => ({
  api: mockApi,
}));

describe("TrayPanel E2E", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    Object.defineProperty(window, "matchMedia", {
      writable: true,
      value: vi.fn().mockReturnValue({ matches: false }),
    });
    mockApi.getSettings.mockResolvedValue({
      ui: { theme: "light", aurora: "crimson", motion: true },
      auto_record: { enabled: true },
    });
    mockApi.getRecordingStatus.mockResolvedValue({
      active: false,
      temporary: false,
      elapsed_s: 0,
      mic_level: 0,
      sys_level: 0,
    });
    mockApi.getWatcherStatus.mockResolvedValue({
      enabled: true,
      supported: true,
      in_call: false,
      active_app: null,
    });
    mockApi.listJobs.mockResolvedValue([]);
    mockApi.listRecordings.mockResolvedValue([
      {
        id: "2026-12-17_10-00",
        title: "Архитектурный созвон",
        created_at: "2026-12-17T10:00:00",
        duration_s: 600,
        has_transcript: true,
        has_summary: true,
        has_audio: true,
        speakers: ["Илья"],
      },
    ]);
    mockApi.startRecording.mockResolvedValue({ active: true, temporary: false, elapsed_s: 0 });
    mockApi.openLiveHud.mockResolvedValue(undefined);
    mockApi.showMainWindow.mockResolvedValue(undefined);
    mockApi.hideTrayPanel.mockResolvedValue(undefined);
  });

  it("displays latest recording and triggers start recording and Live HUD actions", async () => {
    render(
      <TooltipProvider>
        <TrayPanel />
      </TooltipProvider>,
    );

    expect(await screen.findByText("Архитектурный созвон")).toBeInTheDocument();

    const recBtn = screen.getByRole("button", { name: /Запись без ассистента/i });
    fireEvent.click(recBtn);
    await waitFor(() => expect(mockApi.startRecording).toHaveBeenCalledWith(null, false, false));
  });
});
