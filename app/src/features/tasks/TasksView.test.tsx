// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { api } from "../../lib/ipc";
import { useUiStore } from "../../lib/store";
import type { ActionItem } from "../../lib/types";
import { TasksView } from "./TasksView";
import { LiveAgendaPanel } from "../card/LiveAgendaPanel";
import { LiveBriefingStrip } from "../card/LiveBriefingStrip";

afterEach(cleanup);

const MOCK_ITEMS: ActionItem[] = [
  {
    id: "t1",
    recording_id: "2026-12-17_10-00",
    recording_title: "Ежедневный стендап",
    recording_started_at: "2026-12-17T10:00:00",
    group_id: "work",
    who: "Вы",
    what: "Передать баги по SQL в разработку",
    due: "Сегодня",
    at_s: 125,
    status: "open",
    is_manual: false,
    created_at: "2026-12-17T10:00:00",
  },
  {
    id: "t2",
    recording_id: "2026-12-17_10-00",
    recording_title: "Ежедневный стендап",
    recording_started_at: "2026-12-17T10:00:00",
    group_id: "work",
    who: "Егор",
    what: "Замерить скорость витрины ClickHouse",
    due: "Завтра",
    at_s: 240,
    status: "open",
    is_manual: false,
    created_at: "2026-12-17T10:00:00",
  },
];

vi.mock("../../lib/ipc", () => ({
  api: {
    listActionItems: vi.fn(async () => MOCK_ITEMS),
    listGroups: vi.fn(async () => [{ id: "work", name: "Работа", color: "#3b82f6" }]),
    setActionItemStatus: vi.fn(async () => {}),
    addManualActionItem: vi.fn(async (who: string, what: string) => ({
      id: "m_new",
      recording_id: "",
      recording_title: "Личная задача",
      recording_started_at: "2026-12-17T12:00:00",
      group_id: null,
      who,
      what,
      due: null,
      at_s: null,
      status: "open",
      is_manual: true,
      created_at: "2026-12-17T12:00:00",
    })),
    deleteManualActionItem: vi.fn(async () => true),
  },
}));

function renderWithQuery(ui: React.ReactElement) {
  const qc = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  });
  return render(<QueryClientProvider client={qc}>{ui}</QueryClientProvider>);
}

describe("TasksView, LiveAgendaPanel & LiveBriefingStrip", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    useUiStore.setState({
      section: "tasks",
      selectedId: null,
      cardTab: "transcript",
      pendingAssistantPrompt: null,
    });
  });

  it("renders tasks, filters by Mine/Others, toggles status and sends task to assistant", async () => {
    renderWithQuery(<TasksView ownerName="Андрей Сивуха" />);

    await waitFor(() => {
      expect(screen.getByText("Передать баги по SQL в разработку")).toBeInTheDocument();
      expect(screen.getByText("Замерить скорость витрины ClickHouse")).toBeInTheDocument();
    });

    // Фильтр «Мои»
    fireEvent.click(screen.getByRole("button", { name: /Мои/i }));
    expect(screen.getByText("Передать баги по SQL в разработку")).toBeInTheDocument();
    expect(screen.queryByText("Замерить скорость витрины ClickHouse")).not.toBeInTheDocument();

    // Отметка выполнения
    fireEvent.click(screen.getByRole("button", { name: "Отметить выполненной" }));
    await waitFor(() => {
      expect(api.setActionItemStatus).toHaveBeenCalledWith("t1", "done");
    });

    // Отправка агенту переводит в карточку встречи на вкладку «Ассистент»
    fireEvent.click(screen.getByRole("button", { name: /Агенту/i }));
    expect(useUiStore.getState().section).toBe("recordings");
    expect(useUiStore.getState().selectedId).toBe("2026-12-17_10-00");
    expect(useUiStore.getState().cardTab).toBe("assistant");
    expect(useUiStore.getState().pendingAssistantPrompt).toContain(
      "Передать баги по SQL в разработку",
    );
  });

  it("applies agenda preset and toggles agenda item", () => {
    const onSave = vi.fn();
    const onToggle = vi.fn();
    const { rerender } = render(
      <LiveAgendaPanel items={[]} onSaveItems={onSave} onToggleItem={onToggle} />,
    );

    fireEvent.click(screen.getByRole("button", { name: "Стендап" }));
    expect(onSave).toHaveBeenCalledTimes(1);
    const created = onSave.mock.calls[0][0];
    expect(created.length).toBe(3);

    rerender(
      <LiveAgendaPanel items={created} onSaveItems={onSave} onToggleItem={onToggle} />,
    );
    fireEvent.click(screen.getAllByRole("button", { name: "Отметить пункт пройденным" })[0]);
    expect(onToggle).toHaveBeenCalledWith(created[0].id, true);
  });

  it("renders speaker briefing card and triggers assistant question", () => {
    const onAsk = vi.fn();
    render(
      <LiveBriefingStrip
        briefings={[
          {
            speaker: "Андрей Алейников",
            role: "Архитектор",
            detected_at_s: 15,
            recent_meetings: [
              {
                id: "r1",
                title: "Демо ассистента",
                started_at: "2026-12-16T12:00:00",
                snippet: "Обсудили режим YOLO и слово-обращение.",
              },
            ],
            open_tasks: [MOCK_ITEMS[1]],
          },
        ]}
        onAskAboutSpeaker={onAsk}
      />,
    );

    expect(screen.getByText("С прошлого раза")).toBeInTheDocument();
    expect(screen.getByText("Андрей Алейников")).toBeInTheDocument();
    expect(screen.getByText("Демо ассистента")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: /Подробнее/i }));
    expect(onAsk).toHaveBeenCalledTimes(1);
  });
});
