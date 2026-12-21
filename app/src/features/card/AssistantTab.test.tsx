// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { TooltipProvider } from "../../components/ui/tooltip";
import { AssistantTab } from "./AssistantTab";

afterEach(cleanup);

const mockApi = vi.hoisted(() => ({
  listHarnessCommands: vi.fn(),
  askAssistant: vi.fn(),
  clearAssistantChat: vi.fn(),
  pickChatAttachment: vi.fn(),
  savePastedImage: vi.fn(),
  respondAssistantConsent: vi.fn(),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn().mockResolvedValue(() => {}),
}));

vi.mock("../../lib/ipc", () => ({
  api: mockApi,
}));

describe("AssistantTab E2E", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    Element.prototype.scrollIntoView = vi.fn();
    mockApi.listHarnessCommands.mockResolvedValue({
      provider: "claude",
      commands: [
        { name: "summary", hint: "", description: "Краткие итоги", source: "meet" },
        { name: "newfeat", hint: "[описание]", description: "Оформить фичу в FEATURES", source: "skill", plugin: "tasks-powers" },
      ],
      mcp_servers: [],
    });
    mockApi.askAssistant.mockResolvedValue({
      id: "a1",
      kind: "assistant",
      text: "Готово: проверил итоги",
      at: 200,
      seq: 2,
      after_meeting: true,
    });
    mockApi.clearAssistantChat.mockResolvedValue(undefined);
  });

  it("shows harness skills on '/' and sends questions with quote", async () => {
    const qc = new QueryClient();
    const onClearQuote = vi.fn();

    render(
      <QueryClientProvider client={qc}>
        <TooltipProvider>
          <AssistantTab
            recordingId="2026-12-17_10-00"
            chat={[]}
            quote="Проверь SMDEV-123"
            onClearQuote={onClearQuote}
          />
        </TooltipProvider>
      </QueryClientProvider>,
    );

    expect(screen.getByText("Проверь SMDEV-123")).toBeInTheDocument();

    const textarea = screen.getByPlaceholderText(/команды и навыки/i);
    fireEvent.change(textarea, { target: { value: "/newf" } });
    expect(await screen.findByText("/newfeat")).toBeInTheDocument();
    expect(screen.getByText("tasks-powers")).toBeInTheDocument();

    // Нажатие Tab дополняет навык с пробелом
    fireEvent.keyDown(textarea, { key: "Tab" });
    expect((textarea as HTMLTextAreaElement).value).toBe("/newfeat ");

    // Вводим аргумент и отправляем
    fireEvent.change(textarea, { target: { value: "/newfeat ускорить поиск" } });
    fireEvent.keyDown(textarea, { key: "Enter" });

    await waitFor(() =>
      expect(mockApi.askAssistant).toHaveBeenCalledWith(
        "2026-12-17_10-00",
        "/newfeat ускорить поиск",
        "Проверь SMDEV-123",
        [],
      ),
    );
    expect(onClearQuote).toHaveBeenCalled();
  });
});
