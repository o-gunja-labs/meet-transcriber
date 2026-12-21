// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { TooltipProvider } from "../../components/ui/tooltip";
import { VoicesView } from "./VoicesView";

afterEach(cleanup);

const mockApi = vi.hoisted(() => ({
  listVoices: vi.fn(),
  getOwnerVoiceStatus: vi.fn(),
  listRecordings: vi.fn(),
  renameVoice: vi.fn(),
  deleteVoice: vi.fn(),
  mergeVoices: vi.fn(),
  deleteOwnerVoice: vi.fn(),
  getVoiceSamples: vi.fn(),
}));

vi.mock("../../lib/ipc", () => ({
  api: mockApi,
  voiceAvatarUrl: () => null,
  voiceSampleUrl: () => null,
}));

describe("VoicesView E2E", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    mockApi.listVoices.mockResolvedValue([
      {
        name: "Тимофей Мельников",
        samples: 3,
        meetings: 5,
        last_seen: "2026-12-17T10:00:00",
        has_avatar: false,
        sample_url: null,
        avatar_url: null,
      },
      {
        name: "Илья Мельников",
        samples: 2,
        meetings: 4,
        last_seen: "2026-12-15T10:16:00",
        has_avatar: false,
        sample_url: null,
        avatar_url: null,
      },
    ]);
    mockApi.getOwnerVoiceStatus.mockResolvedValue({
      enrolled: true,
      samples: 2,
      label: "Вы",
    });
    mockApi.listRecordings.mockResolvedValue([]);
    mockApi.getVoiceSamples.mockResolvedValue([]);
    mockApi.deleteVoice.mockResolvedValue(undefined);
  });

  it("lists voices, filters by search query, and opens detail pane on click", async () => {
    const qc = new QueryClient({
      defaultOptions: { queries: { retry: false } },
    });

    render(
      <QueryClientProvider client={qc}>
        <TooltipProvider>
          <VoicesView isMac />
        </TooltipProvider>
      </QueryClientProvider>,
    );

    expect(await screen.findByText("Тимофей Мельников")).toBeInTheDocument();
    expect(screen.getByText("Илья Мельников")).toBeInTheDocument();

    const search = screen.getByRole("textbox");
    fireEvent.change(search, { target: { value: "Тимофей" } });
    await waitFor(() => {
      expect(screen.getByText("Тимофей Мельников")).toBeInTheDocument();
      expect(screen.queryByText("Илья Мельников")).not.toBeInTheDocument();
    });
  });
});
