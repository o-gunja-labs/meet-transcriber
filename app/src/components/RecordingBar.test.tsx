// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest";
import { cleanup, render, screen, fireEvent, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

afterEach(cleanup);
import { TooltipProvider } from "./ui/tooltip";
import { RecordingBar } from "./RecordingBar";
import { useRecordingStore } from "../lib/recordingStore";
import { api } from "../lib/ipc";
import type { RecordingSnapshot } from "../lib/types";

const BASE_REC: RecordingSnapshot = {
  active: false,
  id: null,
  folder: null,
  title: null,
  temporary: false,
  auto_started: false,
  call_app: null,
  elapsed_s: 0,
  mic_level: 0,
  sys_level: 0,
  mic_ok: false,
  sys_ok: false,
  mic_device: null,
  sys_source: "",
  warnings: [],
};

vi.mock("../lib/ipc", () => ({
  api: {
    setRecordingTitle: vi.fn(async () => ({})),
    stopRecording: vi.fn(async (discard: boolean) => ({
      id: "2026-12-16_12-00",
      folder: "/tmp/2026-12-16_12-00",
      duration_s: 42,
      has_mic: true,
      has_sys: true,
      discarded: discard,
    })),
    getRecordingStatus: vi.fn(async () => ({ ...BASE_REC })),
    getLiveDnd: vi.fn(async () => false),
    openLiveHud: vi.fn(async () => {}),
  },
}));

describe("RecordingBar", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    useRecordingStore.setState({ recording: { ...BASE_REC } });
  });

  it("renders nothing when recording is inactive", () => {
    const { container } = render(
      <TooltipProvider>
        <RecordingBar onStopped={() => {}} />
      </TooltipProvider>,
    );
    expect(container.firstChild).toBeNull();
  });

  it("saves updated title and stops recording cleanly", async () => {
    const onStopped = vi.fn();
    useRecordingStore.setState({
      recording: {
        ...BASE_REC,
        active: true,
        id: "2026-12-16_12-00",
        auto_started: true,
        call_app: "zoom.us",
        elapsed_s: 75,
        mic_level: 0.4,
        sys_level: 0.2,
        mic_ok: true,
        sys_ok: true,
      },
    });

    render(
      <TooltipProvider>
        <RecordingBar onStopped={onStopped} />
      </TooltipProvider>,
    );

    expect(screen.getByText("1:15")).toBeInTheDocument();
    expect(screen.getByText("Автозапись: zoom.us")).toBeInTheDocument();

    const input = screen.getByPlaceholderText("Звонок (zoom.us)");
    fireEvent.change(input, { target: { value: "Планирование релиза" } });

    const stopBtn = screen.getByRole("button", { name: /Остановить/i });
    fireEvent.click(stopBtn);

    await waitFor(() => {
      expect(api.setRecordingTitle).toHaveBeenCalledWith("Планирование релиза");
      expect(api.stopRecording).toHaveBeenCalledWith(false);
      expect(onStopped).toHaveBeenCalledWith("2026-12-16_12-00");
    });
  });

  it("opens custom ConfirmDialog before discarding a recording", async () => {
    const onStopped = vi.fn();
    useRecordingStore.setState({
      recording: {
        ...BASE_REC,
        active: true,
        id: "2026-12-16_12-00",
        title: "Тест",
        elapsed_s: 12,
        mic_level: 0.1,
        mic_ok: true,
      },
    });

    render(
      <TooltipProvider>
        <RecordingBar onStopped={onStopped} />
      </TooltipProvider>,
    );

    const discardTrigger = screen.getByRole("button", { name: /Удалить без сохранения/i });
    fireEvent.click(discardTrigger);

    // Должен открыться кастомный ConfirmDialog
    const confirmBtn = await screen.findByRole("button", { name: /Удалить запись/i });
    fireEvent.click(confirmBtn);

    await waitFor(() => {
      expect(api.stopRecording).toHaveBeenCalledWith(true);
      expect(onStopped).toHaveBeenCalledWith(null);
    });
  });
});
