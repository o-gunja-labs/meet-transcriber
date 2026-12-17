// @vitest-environment jsdom
import { cleanup, render, screen } from "@testing-library/react";
import "@testing-library/jest-dom/vitest";
import { afterEach, describe, expect, it } from "vitest";
import { MeetRingMark } from "./MeetRingMark";

describe("MeetRingMark", () => {
  afterEach(() => {
    cleanup();
  });
  it("рендерит кольцо с CSS-классом акцентного сдвига и без точки записи по умолчанию", () => {
    render(<MeetRingMark size={32} />);
    const img = screen.getByRole("img", { name: "Meet" });
    expect(img).toHaveClass("meet-ring-img");
    expect(screen.queryByTestId("meet-ring-rec-dot")).toBeNull();
  });

  it("переключается в рубиновый оттенок и показывает REC-точку при активной записи", () => {
    render(<MeetRingMark size={28} recording />);
    const img = screen.getByRole("img", { name: "Meet" });
    expect(img).toHaveStyle({ filter: "hue-rotate(92deg) saturate(1.22)" });
    expect(screen.getByTestId("meet-ring-rec-dot")).toBeInTheDocument();
  });

  it("поддерживает явный акцент для превью в настройках", () => {
    render(<MeetRingMark variant="squircle" size={40} aurora="green" glow />);
    const img = screen.getByRole("img", { name: "Meet" });
    expect(img).toHaveStyle({ filter: "hue-rotate(-118deg)" });
  });
});
