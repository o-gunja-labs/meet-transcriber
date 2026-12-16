// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest";
import { cleanup, render, screen, fireEvent } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { WhatsNewDialog } from "./WhatsNewDialog";

afterEach(cleanup);

describe("WhatsNewDialog", () => {
  it("renders version, pipeline speedup metrics and action buttons", () => {
    const onOpenChange = vi.fn();
    const onOpenSettings = vi.fn();

    render(
      <WhatsNewDialog
        open={true}
        version="1.0.0-beta"
        onOpenChange={onOpenChange}
        onOpenSettings={onOpenSettings}
      />,
    );

    expect(screen.getByAltText("Meet")).toBeInTheDocument();
    expect(screen.getByText(/1\.0\.0-beta/)).toBeInTheDocument();
    expect(screen.getAllByText("~50×").length).toBeGreaterThanOrEqual(1);
    expect(screen.getAllByText("3.8×").length).toBeGreaterThanOrEqual(1);
    expect(screen.getAllByText("до 10×").length).toBeGreaterThanOrEqual(1);
    expect(screen.getByText("< 1 мс")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: /^Настройки$/i }));
    expect(onOpenSettings).toHaveBeenCalledTimes(1);

    fireEvent.click(screen.getByRole("button", { name: /Продолжить/i }));
    expect(onOpenChange).toHaveBeenCalledWith(false);
  });
});
