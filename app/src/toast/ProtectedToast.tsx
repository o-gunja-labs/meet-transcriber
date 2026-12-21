import { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { EyeOff, ExternalLink, X } from "lucide-react";
import { MeetRingMark } from "../components/MeetRingMark";
import { api } from "../lib/ipc";

interface ToastPayload {
  title: string;
  body: string;
  recording: boolean;
}

export function ProtectedToast() {
  const [payload, setPayload] = useState<ToastPayload | null>(null);

  useEffect(() => {
    const applyTheme = (theme: string | undefined) => {
      const prefersDark =
        typeof window !== "undefined" &&
        window.matchMedia?.("(prefers-color-scheme: dark)")?.matches;
      const dark = theme === "dark" || (theme !== "light" && prefersDark);
      document.documentElement.classList.toggle("dark", dark);
    };

    api
      .getSettings()
      .then((s) => applyTheme(s?.ui?.theme))
      .catch(() => applyTheme(undefined));

    api
      .getToastPayload()
      .then((data) => {
        if (data) setPayload(data);
      })
      .catch(() => {});

    let unsub: (() => void) | null = null;
    listen<ToastPayload>("toast:show", (e) => {
      if (e.payload) setPayload(e.payload);
    })
      .then((fn) => {
        unsub = fn;
      })
      .catch(() => {});

    return () => {
      unsub?.();
    };
  }, []);

  if (!payload) return null;

  return (
    <div className="h-full w-full p-1 select-none">
      <div className="meet-hud-surface flex h-full w-full items-center gap-2.5 rounded-2xl border border-emerald-500/45 px-3 py-2 text-foreground">
        <div className="shrink-0">
          <MeetRingMark
            variant="ring"
            size={28}
            recording={payload.recording}
            alt="Meet"
          />
        </div>
        <div className="min-w-0 flex-1">
          <div className="flex items-center gap-1.5">
            <span className="truncate text-xs font-semibold leading-tight">
              {payload.title}
            </span>
            <span
              className="inline-flex shrink-0 items-center gap-0.5 rounded-md border border-emerald-500/35 bg-emerald-500/12 px-1.5 py-px text-[9.5px] font-medium text-emerald-700 dark:text-emerald-300"
              title="Окно скрыто от демонстрации и записи экрана"
            >
              <EyeOff className="h-2.5 w-2.5" />
              Скрыт
            </span>
          </div>
          <p className="mt-0.5 truncate text-[11px] leading-snug text-muted">
            {payload.body}
          </p>
        </div>
        <div className="flex shrink-0 items-center gap-1">
          <button
            type="button"
            onClick={() => {
              api.openLiveHud().catch(() => {});
              api.hideProtectedToast().catch(() => {});
            }}
            className="inline-flex h-6 items-center gap-1 rounded-lg border border-border/80 bg-surface-secondary px-2 text-[10.5px] font-medium text-foreground transition-colors hover:bg-surface-hover"
          >
            <ExternalLink className="h-3 w-3" />
            HUD
          </button>
          <button
            type="button"
            aria-label="Закрыть уведомление"
            onClick={() => {
              api.hideProtectedToast().catch(() => {});
            }}
            className="flex h-6 w-6 items-center justify-center rounded-lg text-muted transition-colors hover:bg-surface-secondary hover:text-foreground"
          >
            <X className="h-3.5 w-3.5" />
          </button>
        </div>
      </div>
    </div>
  );
}
