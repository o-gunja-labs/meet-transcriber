// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { LiveAgendaPanel } from "./LiveAgendaPanel";
import { LiveBriefingStrip } from "./LiveBriefingStrip";

afterEach(cleanup);

describe("LiveAgendaPanel & LiveBriefingStrip", () => {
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
