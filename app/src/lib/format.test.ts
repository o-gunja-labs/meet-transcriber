import { describe, expect, it } from "vitest";
import {
  PHRASE_TYPE_LABELS,
  categoryLabel,
  formatDuration,
  formatShortDuration,
  isVisiblePhraseType,
  normalizePhraseType,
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

  it("maps category labels including aliases and falls back to id", () => {
    expect(categoryLabel("planning")).toBe("Планирование");
    expect(categoryLabel("standup")).toBe("Дейлик");
    expect(categoryLabel("architecture")).toBe("Архитектура");
    expect(categoryLabel("1on1")).toBe("1 на 1");
    expect(categoryLabel("custom")).toBe("custom");
    expect(categoryLabel(null)).toBeNull();
  });

  it("normalizes and translates phrase types while hiding statement", () => {
    expect(normalizePhraseType("Action")).toBe("task");
    expect(normalizePhraseType("follow_up")).toBe("followup");
    expect(isVisiblePhraseType("statement")).toBe(false);
    expect(isVisiblePhraseType("objection")).toBe(true);
    expect(isVisiblePhraseType("agreement")).toBe(true);
    expect(PHRASE_TYPE_LABELS.objection.label).toBe("Возражение");
    expect(PHRASE_TYPE_LABELS.agreement.label).toBe("Согласие");
    expect(PHRASE_TYPE_LABELS.statement.label).toBe("Утверждение");
    expect(PHRASE_TYPE_LABELS.note.label).toBe("Заметка");
  });

  it("assigns deterministic speaker badge styles", () => {
    expect(speakerBadgeClass("Вы")).toContain("accent");
    expect(speakerBadgeClass("Илья")).toBe(speakerBadgeClass("Илья"));
  });
});
