// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  PipelineProgress,
  buildPipelineView,
  formatDockJobLabel,
} from "./PipelineProgress";
import type { JobInfo } from "../lib/types";

afterEach(cleanup);

function makeJob(over: Partial<JobInfo>): JobInfo {
  return {
    id: "j1",
    recording_id: "2026-12-16_12-00",
    kind: "transcribe",
    status: "running",
    stage: "asr",
    percent: 42,
    message: "Распознаю речь (46/122)…",
    error: null,
    ...over,
  };
}

describe("PipelineProgress", () => {
  it("marks text recognition step as done when diarization is running", () => {
    const job = makeJob({
      stage: "diarize",
      percent: 78,
      message: "Определяю голоса спикеров (310/421)…",
    });
    const vm = buildPipelineView(job);
    expect(vm.steps.map((s) => [s.id, s.status])).toEqual([
      ["prep", "done"],
      ["asr", "done"],
      ["diarize", "active"],
    ]);
    expect(vm.textReadyHint).toBe(true);
    expect(vm.counterText).toBe("отрезок 310 из 421");
    expect(formatDockJobLabel(job)).toBe("Этап 3 из 3: Спикеры (текст готов)");
  });

  it("renders stepped pills, ready text badge and cancel action", () => {
    const onCancel = vi.fn();
    render(
      <PipelineProgress
        job={makeJob({
          stage: "diarize",
          percent: 82,
          message: "Определяю голоса спикеров (350/421)…",
        })}
        onCancel={onCancel}
      />,
    );

    expect(screen.getByText("Определяю голоса спикеров")).toBeInTheDocument();
    expect(screen.getByText("отрезок 350 из 421")).toBeInTheDocument();
    expect(screen.getByText("Текст уже можно читать")).toBeInTheDocument();
    expect(screen.getByText("Подготовка")).toBeInTheDocument();
    expect(screen.getByText("Текст речи")).toBeInTheDocument();
    expect(screen.getByText("Спикеры")).toBeInTheDocument();
    expect(screen.getByText("82%")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Отменить" }));
    expect(onCancel).toHaveBeenCalledTimes(1);
  });

  it("builds 2-step view for rediarize jobs", () => {
    const job = makeJob({
      kind: "rediarize",
      stage: "diarize",
      percent: 65,
      message: "Переразделяю спикеров и сверяю голоса (12/20)…",
    });
    const vm = buildPipelineView(job);
    expect(vm.steps.map((s) => [s.id, s.status])).toEqual([
      ["prep", "done"],
      ["diarize", "active"],
    ]);
    expect(vm.textReadyHint).toBe(false);
    expect(vm.counterText).toBe("12 из 20");
  });
});
