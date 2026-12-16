// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { TooltipProvider } from "../../components/ui/tooltip";
import { ModelsCatalog } from "./ModelsCatalog";
import { api } from "../../lib/ipc";
import type { ModelStatus } from "../../lib/types";

afterEach(cleanup);

const SAMPLE_MODELS: ModelStatus[] = [
  {
    id: "gigaam-v4",
    title: "GigaAM-v4 RNN-T",
    group: "asr",
    family: "gigaam",
    language: "ru-en",
    speed: "fast",
    tags: ["RU + EN", "Пунктуация", "Словарь терминов"],
    description: "Основная модель",
    size_mb: 248,
    required: true,
    installed: true,
    disk_bytes: 259_000_000,
  },
  {
    id: "gigaam-v4-ctc",
    title: "GigaAM-v4 CTC",
    group: "asr",
    family: "gigaam",
    language: "ru-en",
    speed: "ultra",
    tags: ["RU + EN", "Ускоренная CTC"],
    description: "Быстрая CTC модель",
    size_mb: 230,
    required: false,
    installed: false,
    disk_bytes: 0,
  },
  {
    id: "parakeet-tdt-v3",
    title: "Parakeet TDT 0.6B v3",
    group: "asr",
    family: "parakeet",
    language: "multi",
    speed: "fast",
    tags: ["25 языков"],
    description: "Мультиязычная NVIDIA",
    size_mb: 466,
    required: false,
    installed: false,
    disk_bytes: 0,
  },
  {
    id: "whisper-turbo-ru",
    title: "Whisper large-v3 turbo (Русский fine-tune)",
    group: "asr",
    family: "whisper",
    language: "ru-en",
    speed: "balanced",
    tags: ["RU + EN", "Fine-tune"],
    description: "Русский fine-tune Whisper",
    size_mb: 537,
    required: false,
    installed: true,
    disk_bytes: 563_000_000,
  },
  {
    id: "silero-vad-v5",
    title: "Silero VAD v5",
    group: "vad",
    family: "system",
    language: "any",
    speed: "ultra",
    tags: ["Базовая"],
    description: "Детектор речи",
    size_mb: 2,
    required: true,
    installed: true,
    disk_bytes: 2_100_000,
  },
];

vi.mock("../../lib/ipc", () => ({
  api: {
    listModels: vi.fn(async () => SAMPLE_MODELS),
    downloadModel: vi.fn(async () => {}),
    downloadDefaultModels: vi.fn(async () => {}),
    deleteModel: vi.fn(async () => 563_000_000),
  },
}));

function renderCatalog(props: Parameters<typeof ModelsCatalog>[0]) {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(
    <QueryClientProvider client={qc}>
      <TooltipProvider>
        <ModelsCatalog {...props} />
      </TooltipProvider>
    </QueryClientProvider>,
  );
}

describe("ModelsCatalog", () => {
  beforeEach(() => {
    vi.clearAllMocks();
  });

  it("filters ASR families, selects installed model and confirms deletion", async () => {
    const onSelectPreset = vi.fn();
    renderCatalog({ activePreset: "gigaam-v4", onSelectPreset });

    expect(await screen.findByText("GigaAM-v4 RNN-T")).toBeInTheDocument();
    expect(screen.getByText("GigaAM-v4 CTC")).toBeInTheDocument();
    expect(screen.getByText("Parakeet TDT 0.6B v3")).toBeInTheDocument();
    expect(screen.getByText("Whisper large-v3 turbo (Русский fine-tune)")).toBeInTheDocument();
    expect(screen.getByText("Silero VAD v5")).toBeInTheDocument();

    // Фильтрация по семейству Whisper
    fireEvent.click(screen.getByRole("button", { name: /^Whisper\s+\d+$/i }));
    expect(screen.queryByText("GigaAM-v4 CTC")).not.toBeInTheDocument();
    expect(screen.getByText("Whisper large-v3 turbo (Русский fine-tune)")).toBeInTheDocument();

    // Выбор установленной модели Whisper
    fireEvent.click(screen.getByRole("button", { name: /Выбрать/i }));
    expect(onSelectPreset).toHaveBeenCalledWith("whisper-turbo-ru");

    // Удаление через ConfirmDialog
    fireEvent.click(
      screen.getByRole("button", {
        name: /Удалить модель Whisper large-v3 turbo \(Русский fine-tune\)/i,
      }),
    );
    const confirmBtn = await screen.findByRole("button", { name: /Удалить модель/i });
    fireEvent.click(confirmBtn);

    await waitFor(() => {
      expect(api.deleteModel).toHaveBeenCalledWith("whisper-turbo-ru");
    });
  });
});
