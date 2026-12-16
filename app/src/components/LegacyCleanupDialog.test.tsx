// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest";
import { cleanup, render, screen, fireEvent } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { LegacyCleanupDialog, formatStorageBytes } from "./LegacyCleanupDialog";
import type { LegacyCleanupReport } from "../lib/types";

afterEach(cleanup);

const SAMPLE_REPORT: LegacyCleanupReport = {
  total_bytes: 2_300_000_000,
  items: [
    {
      id: "legacy-engine",
      label: "Python-движок 0.6.x (venv, PyTorch, pyannote)",
      path: "/Users/test/Library/Application Support/meet/engine",
      bytes: 2_000_000_000,
      is_dir: true,
    },
    {
      id: "legacy-model-gigaam",
      label: "Старые веса GigaAM 0.6.x (PyTorch)",
      path: "/Users/test/Library/Application Support/meet/models/gigaam",
      bytes: 299_500_000,
      is_dir: true,
    },
    {
      id: "legacy-file-watch.log",
      label: "Служебный файл 0.6.x (watch.log)",
      path: "/Users/test/Library/Application Support/meet/watch.log",
      bytes: 12000,
      is_dir: false,
    },
    {
      id: "legacy-file-tray.lock",
      label: "Служебный файл 0.6.x (tray.lock)",
      path: "/Users/test/Library/Application Support/meet/tray.lock",
      bytes: 64,
      is_dir: false,
    },
  ],
};

describe("LegacyCleanupDialog", () => {
  it("formats storage bytes across Б, КБ, МБ and ГБ", () => {
    expect(formatStorageBytes(512)).toBe("512 Б");
    expect(formatStorageBytes(4096)).toBe("4 КБ");
    expect(formatStorageBytes(12.5 * 1024 * 1024)).toBe("12.5 МБ");
    expect(formatStorageBytes(2.5 * 1024 * 1024 * 1024)).toBe("2.50 ГБ");
  });

  it("groups small service files and calls onConfirm", () => {
    const onConfirm = vi.fn();
    const onOpenChange = vi.fn();

    render(
      <LegacyCleanupDialog
        open={true}
        report={SAMPLE_REPORT}
        busy={false}
        onOpenChange={onOpenChange}
        onConfirm={onConfirm}
      />,
    );

    expect(screen.getByText(/Очистить файлы прошлой версии 0\.6\.x/)).toBeInTheDocument();
    expect(screen.getByText(/Python-движок 0\.6\.x/)).toBeInTheDocument();
    expect(screen.getByText(/Служебные файлы и логи 0\.6\.x \(2 шт\.\)/)).toBeInTheDocument();

    const confirmBtn = screen.getByRole("button", { name: /Удалить/i });
    fireEvent.click(confirmBtn);
    expect(onConfirm).toHaveBeenCalledTimes(1);
  });

  it("blocks closing while cleanup is busy", () => {
    const onOpenChange = vi.fn();

    render(
      <LegacyCleanupDialog
        open={true}
        report={SAMPLE_REPORT}
        busy={true}
        onOpenChange={onOpenChange}
        onConfirm={() => {}}
      />,
    );

    const closeBtn = screen.getByRole("button", { name: "Закрыть" });
    expect(closeBtn).toBeDisabled();
    fireEvent.click(closeBtn);
    expect(onOpenChange).not.toHaveBeenCalled();
  });
});
