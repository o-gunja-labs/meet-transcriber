import { describe, expect, it } from "vitest";
import {
  categoryLabel,
  formatDuration,
  formatShortDuration,
  speakerBadgeClass,
} from "./format";

describe("format utilities", () => {
  it("formats durations cleanly", () => {
    expect(formatDuration(0)).toBe("0:00");
    expect(formatDuration(75)).toBe("1:15");
    expect(formatDuration(3665)).toBe("1:01:05");
    expect(formatShortDuration(45)).toBe("45 с");
    expect(formatShortDuration(1080)).toBe("18 мин");
    expect(formatShortDuration(4500)).toBe("1 ч 15 мин");
  });

  it("maps category labels and falls back to id", () => {
    expect(categoryLabel("planning")).toBe("Планирование");
    expect(categoryLabel("custom")).toBe("custom");
    expect(categoryLabel(null)).toBeNull();
  });

  it("assigns deterministic speaker badge styles", () => {
    expect(speakerBadgeClass("Вы")).toContain("accent");
    expect(speakerBadgeClass("Илья")).toBe(speakerBadgeClass("Илья"));
  });
});
