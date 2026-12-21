// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { TooltipProvider } from "../../components/ui/tooltip";
import { api } from "../../lib/ipc";
import { useRecordingStore } from "../../lib/recordingStore";
import type { ChatEntry, LiveSegment, RecordingSnapshot } from "../../lib/types";
import { ActiveRecordingView } from "./ActiveRecordingView";

afterEach(cleanup);

const BASE_REC: RecordingSnapshot = {
  active: true,
  id: "2026-12-17_14-00",
  folder: "/tmp/2026-12-17_14-00",
  title: "Синк по релизу",
  elapsed_s: 320,
  mic_level: 0.35,
  sys_level: 0.45,
  mic_ok: true,
  sys_ok: true,
  mic_device: "MacBook Pro Mic",
  sys_source: "process_tap",
  temporary: false,
  auto_started: false,
  call_app: null,
  warnings: [],
  silent_for_s: 0,
};

const MOCK_SEGS: LiveSegment[] = [
  {
    id: "s1",
    start: 12,
    end: 18,
    speaker: "Олег",
    text: "Давайте проверим задачу SMDEV-42 на стенде.",
    track: "sys",
  },
];

const MOCK_CHAT: ChatEntry[] = [
  {
    id: "u1",
    kind: "user",
    text: "Ассистент, проверь SMDEV-42",
    at: 1700000000,
    seq: 1,
    after_meeting: false,
    via: "voice",
  },
  {
    id: "a1",
    kind: "assistant",
    text: "Задача SMDEV-42 сейчас в работе у Ильи.",
    at: 1700000002,
    seq: 2,
    after_meeting: false,
    buttons: ["Открыть подробности", "Не надо"],
  },
];

vi.mock("../../lib/ipc", () => ({
  api: {
    getLiveSegments: vi.fn(async () => MOCK_SEGS),
    getLiveChat: vi.fn(async () => MOCK_CHAT),
    getLiveSummary: vi.fn(async () => ({
      topic: "Релиз 1.0",
      points: [],
      decisions: [],
      tasks: [],
      open_questions: [],
    })),
    listHarnessCommands: vi.fn(async () => ({
      provider: "agy",
      commands: [],
      mcp_servers: [],
    })),
    setRecordingTitle: vi.fn(async () => BASE_REC),
    stopRecording: vi.fn(async (discard: boolean) => ({
      id: "2026-12-17_14-00",
      folder: "/tmp/2026-12-17_14-00",
      duration_s: 320,
      has_mic: true,
      has_sys: true,
      discarded: discard,
    })),
    getRecordingStatus: vi.fn(async () => ({ ...BASE_REC, active: false })),
    extendRecordingSilence: vi.fn(async () => {}),
    openLiveHud: vi.fn(async () => {}),
    askLiveAssistant: vi.fn(async () => MOCK_CHAT[1]),
    clickLiveButton: vi.fn(async () => MOCK_CHAT[1]),
    reactLiveMessage: vi.fn(async () => null),
    getLiveDnd: vi.fn(async () => false),
    setLiveDnd: vi.fn(async () => {}),
    getLiveYolo: vi.fn(async () => false),
    setLiveYolo: vi.fn(async (on: boolean) => on),
    getLiveSlides: vi.fn(async () => []),
    getLiveAutoSlides: vi.fn(async () => false),
    setLiveAutoSlides: vi.fn(async (on: boolean) => on),
    captureLiveSlide: vi.fn(async () => ({
      slide: { id: "sl1", filename: "slide_001_10s.png", at_s: 10, manual: true, caption: null },
      path: "/tmp/slide_001_10s.png",
    })),
    getLiveBriefings: vi.fn(async () => []),
    getLiveAgenda: vi.fn(async () => []),
    setLiveAgenda: vi.fn(async (items: unknown[]) => items),
    toggleLiveAgendaItem: vi.fn(async () => []),
    clearLiveChat: vi.fn(async () => {}),
    refreshLiveSummary: vi.fn(async () => ({
      topic: "Релиз 1.0",
      points: [],
      decisions: [],
      tasks: [],
      open_questions: [],
    })),
    keepTemporaryRecording: vi.fn(async () => ({ ...BASE_REC, temporary: false })),
    pickChatAttachment: vi.fn(async () => null),
    savePastedImage: vi.fn(async () => "/tmp/img.png"),
    respondAssistantConsent: vi.fn(async () => true),
    getSettings: vi.fn(async () => ({
      ui: { theme: "light", aurora: "crimson", motion: true },
      assist: { profile: "work", autonomy: "confirm", frequency: "normal", kb_map: true, kb_exclude: [] },
    })),
    patchSettings: vi.fn(async (patch: { assist?: { profile?: string; autonomy?: string; frequency?: string } }) => ({
      ui: { theme: "light", aurora: "crimson", motion: true },
      assist: {
        profile: patch.assist?.profile ?? "work",
        autonomy: patch.assist?.autonomy ?? "confirm",
        frequency: patch.assist?.frequency ?? "normal",
        kb_map: true,
        kb_exclude: [],
      },
    })),
  },
  slideUrl: vi.fn(() => "data:image/svg+xml;charset=utf-8,<svg/>"),
}));

describe("ActiveRecordingView", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    Element.prototype.scrollIntoView = vi.fn();
    useRecordingStore.setState({ recording: { ...BASE_REC } });
  });

  it("renders live transcript, voice-tagged user message and assistant buttons", async () => {
    render(
      <TooltipProvider>
        <ActiveRecordingView mediaPort={0} mediaToken="dev" autoStopMinutes={15} onStopped={() => {}} />
      </TooltipProvider>,
    );

    expect(screen.getByDisplayValue("Синк по релизу")).toBeInTheDocument();
    expect(screen.getByText("5:20")).toBeInTheDocument();

    await waitFor(() => {
      expect(
        screen.getAllByText("Давайте проверим задачу SMDEV-42 на стенде.").length,
      ).toBeGreaterThan(0);
    });

    expect(screen.getByText("Голосом")).toBeInTheDocument();
    expect(screen.getByText("Ассистент, проверь SMDEV-42")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Открыть подробности" })).toBeInTheDocument();
  });

  it("shows silence auto-stop banner in the last 60s and calls extendRecordingSilence", async () => {
    useRecordingStore.setState({
      recording: {
        ...BASE_REC,
        elapsed_s: 900,
        silent_for_s: 865, // 35s left out of 15 min (900s)
      },
    });

    render(
      <TooltipProvider>
        <ActiveRecordingView mediaPort={0} mediaToken="dev" autoStopMinutes={15} onStopped={() => {}} />
      </TooltipProvider>,
    );

    expect(screen.getByText(/На дорожках давно нет речи/i)).toBeInTheDocument();
    const extendBtn = screen.getByRole("button", { name: "Не останавливать" });
    fireEvent.click(extendBtn);

    await waitFor(() => {
      expect(api.extendRecordingSilence).toHaveBeenCalledTimes(1);
    });
  });

  it("stops and saves recording cleanly", async () => {
    const onStopped = vi.fn();
    render(
      <TooltipProvider>
        <ActiveRecordingView mediaPort={0} mediaToken="dev" autoStopMinutes={15} onStopped={onStopped} />
      </TooltipProvider>,
    );

    fireEvent.click(screen.getByRole("button", { name: /Остановить/i }));
    await waitFor(() => {
      expect(api.stopRecording).toHaveBeenCalledWith(false);
      expect(onStopped).toHaveBeenCalledWith("2026-12-17_14-00");
    });
  });

  it("enables session YOLO mode after explicit confirmation", async () => {
    render(
      <TooltipProvider>
        <ActiveRecordingView mediaPort={0} mediaToken="dev" autoStopMinutes={15} onStopped={() => {}} />
      </TooltipProvider>,
    );

    fireEvent.click(screen.getByRole("button", { name: /YOLO/i }));
    expect(screen.getByText("Включить YOLO до конца встречи?")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Включить YOLO" }));

    await waitFor(() => {
      expect(api.setLiveYolo).toHaveBeenCalledWith(true);
    });
  });

  it("renders frequency selector and session params panel inside ActiveRecordingView and avoids duplicate transcript pane", async () => {
    render(
      <TooltipProvider>
        <ActiveRecordingView mediaPort={0} mediaToken="dev" autoStopMinutes={15} onStopped={() => {}} />
      </TooltipProvider>,
    );

    // В DOM ровно один экземпляр живой расшифровки
    expect(screen.getAllByText("Живая расшифровка")).toHaveLength(1);

    // Переключатель частоты прямо в шапке чата (Issue #15)
    const moreBtn = await screen.findByRole("button", { name: "Чаще" });
    fireEvent.click(moreBtn);
    await waitFor(() => {
      expect(api.patchSettings).toHaveBeenCalledWith({ assist: { frequency: "more" } });
    });

    // Кнопка параметров сессии: профиль и права
    fireEvent.click(screen.getByRole("button", { name: "Параметры сессии: профиль и права" }));
    fireEvent.click(screen.getByRole("button", { name: "Авто" }));
    await waitFor(() => {
      expect(api.patchSettings).toHaveBeenCalledWith({ assist: { autonomy: "auto" } });
    });
  });

  it("shows combined summary banner in chat and displays user message immediately before reply resolves", async () => {
    let resolveAsk!: (v: ChatEntry) => void;
    vi.mocked(api.askLiveAssistant).mockImplementationOnce(
      () => new Promise<ChatEntry>((r) => { resolveAsk = r; }),
    );

    render(
      <TooltipProvider>
        <ActiveRecordingView mediaPort={0} mediaToken="dev" autoStopMinutes={15} onStopped={() => {}} />
      </TooltipProvider>,
    );

    expect((await screen.findAllByText("Релиз 1.0")).length).toBeGreaterThan(0);

    const textarea = screen.getByPlaceholderText(/Спросите ассистента/i);
    fireEvent.change(textarea, { target: { value: "Кто отвечает за стенд?" } });
    fireEvent.keyDown(textarea, { key: "Enter" });
    expect(await screen.findByText("Кто отвечает за стенд?")).toBeInTheDocument();

    expect(api.askLiveAssistant).toHaveBeenCalledTimes(1);
    resolveAsk(MOCK_CHAT[1]);
    await waitFor(() => expect(screen.queryByText("Кто отвечает за стенд?")).not.toBeInTheDocument());
  });
});
