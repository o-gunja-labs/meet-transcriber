// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { MarkdownView } from "./MarkdownView";

afterEach(cleanup);

describe("MarkdownView", () => {
  it("renders headings, lists, tables, and clickable timecodes", () => {
    const onSeek = vi.fn();
    const md = [
      "## Главное",
      "Обсудили **архитектуру** на [02:15] и [1:01:05].",
      "",
      "- Пункт один",
      "- Пункт два",
      "",
      "| Кто | Задача |",
      "| --- | --- |",
      "| Илья | Проверить релиз |",
    ].join("\n");

    render(<MarkdownView content={md} onSeekTimecode={onSeek} />);

    expect(screen.getByText("Главное")).toBeTruthy();
    expect(screen.getByText("архитектуру")).toBeTruthy();
    expect(screen.getByText("Пункт один")).toBeTruthy();
    expect(screen.getByText("Проверить релиз")).toBeTruthy();

    fireEvent.click(screen.getByText("02:15"));
    expect(onSeek).toHaveBeenCalledWith(135);

    fireEvent.click(screen.getByText("1:01:05"));
    expect(onSeek).toHaveBeenCalledWith(3665);
  });

  it("does not hang on partial headings, h5/h6, hashtags, or indented # during streaming", () => {
    const cases = [
      "#",
      "##",
      "### ",
      "##### Пятый уровень",
      "###### Шестой уровень",
      "#123 хештег в начале строки",
      "  ## Заголовок с отступом",
      "####### Семь решёток",
      "```ts\nconst x = 1;",
    ];
    for (const sample of cases) {
      const { unmount } = render(<MarkdownView content={sample} />);
      unmount();
    }

    render(
      <MarkdownView
        content={[
          "##### Пятый уровень",
          "#123 хештег в начале строки",
          "  ## Заголовок с отступом",
        ].join("\n")}
      />,
    );
    expect(screen.getByText("Пятый уровень")).toBeTruthy();
    expect(screen.getByText("#123 хештег в начале строки")).toBeTruthy();
    expect(screen.getByText("Заголовок с отступом")).toBeTruthy();
  });
});
