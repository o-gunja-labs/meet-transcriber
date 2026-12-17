// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { TooltipProvider } from "../components/ui/tooltip";
import { LiveHud } from "./LiveHud";

const mockApi = vi.hoisted(() => ({
  getSettings: vi.fn(),
  getHudPinned: vi.fn(),
  setHudPinned: vi.fn(),
  setHudMode: vi.fn(),
  toggleHudMaximize: vi.fn(),
  closeLiveHud: vi.fn(),
  showMainWindow: vi.fn(),
  getRecordingStatus: vi.fn(),
  getLiveSegments: vi.fn(),
  getLiveChat: vi.fn(),
  getLiveSummary: vi.fn(),
  listHarnessCommands: vi.fn(),
  getLiveDnd: vi.fn(),
  setLiveDnd: vi.fn(),
  getLiveYolo: vi.fn(),
  setLiveYolo: vi.fn(),
  getLiveBriefings: vi.fn(),
  getLiveAgenda: vi.fn(),
  setLiveAgenda: vi.fn(),
  toggleLiveAgendaItem: vi.fn(),
  captureLiveSlide: vi.fn(),
  askLiveAssistant: vi.fn(),
  clickLiveButton: vi.fn(),
  reactLiveMessage: vi.fn(),
  refreshLiveSummary: vi.fn(),
  clearLiveChat: vi.fn(),
  patchSettings: vi.fn(),
  startRecording: vi.fn(),
  stopRecording: vi.fn(),
  keepTemporaryRecording: vi.fn(),
  pickChatAttachment: vi.fn(),
  savePastedImage: vi.fn(),
  respondAssistantConsent: vi.fn(),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn().mockResolvedValue(() => {}),
}));

vi.mock("../lib/ipc", () => ({
  api: mockApi,
}));

describe("LiveHud E2E interactions", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    Object.defineProperty(window, "matchMedia", {
      writable: true,
      value: vi.fn().mockReturnValue({ matches: false }),
    });
    Element.prototype.scrollIntoView = vi.fn();

    mockApi.getSettings.mockResolvedValue({
      ui: { theme: "light", aurora: "crimson", motion: true },
      assist: { profile: "work", autonomy: "confirm", frequency: "normal", kb_map: true, kb_exclude: [] },
    });
    mockApi.getHudPinned.mockResolvedValue(true);
    mockApi.getRecordingStatus.mockResolvedValue({
      active: true,
      temporary: false,
      elapsed_s: 42,
      mic_level: 0.3,
      sys_level: 0.4,
    });
    mockApi.getLiveSegments.mockResolvedValue([
      { id: "s1", start: 12, end: 16, speaker: "Илья", text: "Проверь SMDEV-123 по ClickHouse", track: "sys" },
    ]);
    mockApi.getLiveChat.mockResolvedValue([
      {
        id: "m1",
        kind: "assistant",
        text: "Прозвучал тикет SMDEV-123 — проверить в Jira?",
        at: 100,
        seq: 1,
        after_meeting: false,
        pin: true,
        buttons: ["Да, проверь", "Не надо"],
      },
    ]);
    mockApi.getLiveSummary.mockResolvedValue({
      topic: "Производительность ClickHouse",
      points: [{ id: "p1", text: "Агрегации на стенде тормозят" }],
      decisions: [{ id: "d1", text: "Профилировать запрос" }],
      tasks: [{ id: "t1", who: "Илья", what: "Проверить SMDEV-123", due: "пятница" }],
      open_questions: [{ id: "q1", text: "Нужен ли индекс?" }],
    });
    mockApi.listHarnessCommands.mockResolvedValue({
      provider: "agy",
      commands: [
        { name: "summary", hint: "", description: "Краткие итоги", source: "meet" },
        { name: "plan", hint: "[задача]", description: "Пошаговое планирование", source: "cli" },
        { name: "newbug", hint: "[описание]", description: "Завести баг в SMDEV", source: "skill", plugin: "tasks-powers" },
      ],
      mcp_servers: [{ name: "vb-jira-tasks", status: "configured" }],
    });
    mockApi.getLiveDnd.mockResolvedValue(false);
    mockApi.setLiveDnd.mockResolvedValue(undefined);
    mockApi.getLiveYolo.mockResolvedValue(false);
    mockApi.setLiveYolo.mockImplementation(async (on: boolean) => on);
    mockApi.getLiveBriefings.mockResolvedValue([]);
    mockApi.getLiveAgenda.mockResolvedValue([]);
    mockApi.setLiveAgenda.mockImplementation(async (items: unknown[]) => items);
    mockApi.toggleLiveAgendaItem.mockResolvedValue([]);
    mockApi.captureLiveSlide.mockResolvedValue({
      slide: { id: "sl1", filename: "slide_001_10s.png", at_s: 10, manual: true, caption: null },
      path: "/tmp/slide_001_10s.png",
    });
    mockApi.clickLiveButton.mockResolvedValue({ id: "m2", kind: "assistant", text: "Проверил SMDEV-123" });
    mockApi.reactLiveMessage.mockResolvedValue(null);
    mockApi.refreshLiveSummary.mockResolvedValue({
      topic: "Обновлённая тема",
      points: [{ id: "p1", text: "Новый пункт" }],
      decisions: [],
      tasks: [],
      open_questions: [],
    });
  });

  it("shows harness skills on '/', renders pinned message with buttons & reactions, and structured summary", async () => {
    render(
      <TooltipProvider>
        <LiveHud />
      </TooltipProvider>,
    );

    // 1. Закреплённое проактивное сообщение и его кнопки
    expect(await screen.findByText("Вопрос к вам")).toBeInTheDocument();
    const btnCheck = screen.getByRole("button", { name: "Да, проверь" });
    fireEvent.click(btnCheck);
    await waitFor(() => expect(mockApi.clickLiveButton).toHaveBeenCalledWith("Да, проверь"));

    // 2. Реакция «Полезно»
    fireEvent.click(screen.getByRole("button", { name: "Полезно" }));
    await waitFor(() => expect(mockApi.reactLiveMessage).toHaveBeenCalledWith("m1", "up"));

    // 3. Подсказки команд и скиллов харнесса при вводе «/»
    const textarea = screen.getByPlaceholderText(/команды и навыки/i);
    fireEvent.change(textarea, { target: { value: "/new" } });
    expect(await screen.findByText("/newbug")).toBeInTheDocument();
    expect(screen.getByText("tasks-powers")).toBeInTheDocument();

    // Выбор навыка по Enter подставляет `/newbug ` для ввода аргументов
    fireEvent.keyDown(textarea, { key: "Enter" });
    expect((textarea as HTMLTextAreaElement).value).toBe("/newbug ");

    // 4. Синхронизация режима «Не отвлекать» с бэкендом
    fireEvent.click(screen.getByRole("button", { name: "Не отвлекать" }));
    expect(mockApi.setLiveDnd).toHaveBeenCalledWith(true);

    // 5. Структурированная вкладка «Сводка»
    fireEvent.click(screen.getByRole("button", { name: "Сводка" }));
    expect(await screen.findByText("Производительность ClickHouse")).toBeInTheDocument();
    expect(screen.getByText("Агрегации на стенде тормозят")).toBeInTheDocument();
    expect(screen.getByText("Илья, пятница")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Обновить" }));
    await waitFor(() => expect(mockApi.refreshLiveSummary).toHaveBeenCalledTimes(1));
    expect(await screen.findByText("Обновлённая тема")).toBeInTheDocument();
  });
});
