import { useEffect, useMemo, useRef, useState, type ClipboardEvent } from "react";
import { listen } from "@tauri-apps/api/event";
import {
  Bell,
  BellOff,
  BookmarkCheck,
  Camera,
  Check,
  Clock,
  Copy,
  ExternalLink,
  Eye,
  EyeOff,
  FileText,
  HelpCircle,
  Maximize2,
  Mic,
  Minimize2,
  MoreHorizontal,
  PanelLeft,
  PanelRightClose,
  Paperclip,
  Pin,
  PinOff,
  Send,
  SlidersHorizontal,
  Sparkles,
  Square,
  ThumbsDown,
  ThumbsUp,
  Trash2,
  X,
  Zap,
} from "lucide-react";
import { ConsentCard, LiveToolsList, StoredToolEntry } from "../components/ChatToolBlocks";
import { MarkdownView } from "../components/MarkdownView";
import { ScrollToBottomButton } from "../components/ScrollToBottomButton";
import { useAutoScroll } from "../hooks/useAutoScroll";
import { Button } from "../components/ui/button";
import { MeetRingMark } from "../components/MeetRingMark";
import { ConfirmDialog } from "../components/ui/confirm-dialog";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "../components/ui/dropdown-menu";
import { Spinner } from "../components/ui/spinner";
import { Tooltip, TooltipContent, TooltipTrigger } from "../components/ui/tooltip";
import { formatDuration, speakerBadgeClass } from "../lib/format";
import { api } from "../lib/ipc";
import {
  FALLBACK_MEET_COMMANDS,
  MEET_PROMPT_EXPANSIONS,
  matchSlashSuggestions,
  type SlashSuggestion,
} from "../lib/slash";
import type {
  AgendaItem,
  ChatEntry,
  ConsentRequestPayload,
  HarnessCommand,
  LiveSegment,
  LiveSummaryState,
  LiveToolCall,
  RecordingSnapshot,
  Settings,
  SpeakerBriefing,
  ToolEventPayload,
} from "../lib/types";
import { LiveAgendaPanel } from "../features/card/LiveAgendaPanel";
import { LiveBriefingStrip } from "../features/card/LiveBriefingStrip";
import { LiveSummaryBanner } from "../features/card/LiveSummaryBanner";

const QUICK_CHIPS = [
  { label: "Суть сейчас", prompt: MEET_PROMPT_EXPANSIONS.summary },
  { label: "Задачи", prompt: MEET_PROMPT_EXPANSIONS.tasks },
  { label: "Решения", prompt: MEET_PROMPT_EXPANSIONS.decisions },
  { label: "Что уточнить?", prompt: "Какой важный вопрос стоит задать прямо сейчас?" },
];

type HudTab = "chat" | "transcript" | "agenda";
type HudExpandedMode = "compact" | "chat" | "wide";

const HUD_FEED_WIDTH_KEY = "meet.hud.feed.width";
const HUD_MODE_KEY = "meet.hud.mode";

function loadHudMode(): HudExpandedMode {
  try {
    const v = localStorage.getItem(HUD_MODE_KEY);
    if (v === "compact" || v === "chat" || v === "wide") return v;
  } catch {
    // ignore
  }
  return "wide";
}

function saveHudMode(mode: HudExpandedMode) {
  try {
    localStorage.setItem(HUD_MODE_KEY, mode);
  } catch {
    // ignore
  }
}

/** Изолированный 5 Гц индикатор времени и уровней звука — корень LiveHud не перерисовывается на тики. */
function HudRecordingElapsed({ initial }: { initial: number }) {
  const [elapsed, setElapsed] = useState(initial);
  useEffect(() => {
    setElapsed(initial);
  }, [initial]);
  useEffect(() => {
    let unsub: (() => void) | undefined;
    let cancelled = false;
    listen<RecordingSnapshot>("recording:levels", (e) => {
      if (typeof e.payload?.elapsed_s === "number") {
        setElapsed(e.payload.elapsed_s);
      }
    })
      .then((fn) => {
        if (cancelled) fn();
        else unsub = fn;
      })
      .catch(() => {});
    return () => {
      cancelled = true;
      unsub?.();
    };
  }, []);
  return <>{formatDuration(elapsed)}</>;
}

function HudLevelBars({
  initialMic,
  initialSys,
}: {
  initialMic: number;
  initialSys: number;
}) {
  const [mic, setMic] = useState(initialMic);
  const [sys, setSys] = useState(initialSys);
  useEffect(() => {
    let unsub: (() => void) | undefined;
    let cancelled = false;
    listen<RecordingSnapshot>("recording:levels", (e) => {
      if (typeof e.payload?.mic_level === "number") setMic(e.payload.mic_level);
      if (typeof e.payload?.sys_level === "number") setSys(e.payload.sys_level);
    })
      .then((fn) => {
        if (cancelled) fn();
        else unsub = fn;
      })
      .catch(() => {});
    return () => {
      cancelled = true;
      unsub?.();
    };
  }, []);
  return (
    <div className="hidden shrink-0 cursor-default items-center gap-1 @[480px]:flex">
      <div className="h-1.5 w-5 overflow-hidden rounded-full bg-surface-tertiary">
        <div
          className="h-full rounded-full bg-emerald-500 transition-[width] duration-100"
          style={{ width: `${Math.min(100, Math.round(mic * 100))}%` }}
        />
      </div>
      <div className="h-1.5 w-5 overflow-hidden rounded-full bg-surface-tertiary">
        <div
          className="h-full rounded-full bg-accent transition-[width] duration-100"
          style={{ width: `${Math.min(100, Math.round(sys * 100))}%` }}
        />
      </div>
    </div>
  );
}

function loadFeedWidth(): number {
  try {
    const v = Number(localStorage.getItem(HUD_FEED_WIDTH_KEY));
    if (Number.isFinite(v) && v >= 200 && v <= 900) return v;
  } catch {
    // ignore
  }
  return 280;
}

function fileBasename(p: string): string {
  const parts = p.split(/[\\/]/);
  return parts[parts.length - 1] || p;
}

export function LiveHud() {
  const [settings, setSettings] = useState<Settings | null>(null);
  const [rec, setRec] = useState<RecordingSnapshot | null>(null);
  const [segments, setSegments] = useState<LiveSegment[]>([]);
  const [chat, setChat] = useState<ChatEntry[]>([]);
  const [mode, setMode] = useState<"pill" | "compact" | "chat" | "wide">(loadHudMode);
  const expandedModeRef = useRef<HudExpandedMode>(loadHudMode());
  const [tab, setTab] = useState<HudTab>("chat");
  const [wideRightTab, setWideRightTab] = useState<"chat" | "agenda">("chat");
  const [pinned, setPinned] = useState(true);
  const [protectedMode, setProtectedMode] = useState(true);
  const [singleMonitor, setSingleMonitor] = useState(false);
  const [dnd, setDnd] = useState(false);
  const [yolo, setYolo] = useState(false);
  const [yoloConfirmOpen, setYoloConfirmOpen] = useState(false);
  const [briefings, setBriefings] = useState<SpeakerBriefing[]>([]);
  const [agenda, setAgenda] = useState<AgendaItem[]>([]);
  const [capturingSlide, setCapturingSlide] = useState(false);
  const [prefsOpen, setPrefsOpen] = useState(false);
  const [input, setInput] = useState("");
  const [attachments, setAttachments] = useState<string[]>([]);
  const [harnessCommands, setHarnessCommands] = useState<HarnessCommand[]>(FALLBACK_MEET_COMMANDS);
  const [harnessProvider, setHarnessProvider] = useState<string>("");
  const [slashIdx, setSlashIdx] = useState(0);
  const inputRef = useRef<HTMLTextAreaElement>(null);
  const [thinking, setThinking] = useState(false);
  const [proactiveThinking, setProactiveThinking] = useState(false);
  const [pendingUserMsg, setPendingUserMsg] = useState<ChatEntry | null>(null);
  const [streamingText, setStreamingText] = useState("");
  const [liveTools, setLiveTools] = useState<LiveToolCall[]>([]);
  const [consents, setConsents] = useState<ConsentRequestPayload[]>([]);
  const [liveSummary, setLiveSummary] = useState<LiveSummaryState | null>(null);
  const [summaryBusy, setSummaryBusy] = useState(false);
  const [copiedId, setCopiedId] = useState<string | null>(null);
  const [copiedFeed, setCopiedFeed] = useState(false);
  const [discardOpen, setDiscardOpen] = useState(false);
  const [stopTempOpen, setStopTempOpen] = useState(false);
  const [clearChatOpen, setClearChatOpen] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const [feedWidth, setFeedWidth] = useState<number>(loadFeedWidth);
  const [resizingFeed, setResizingFeed] = useState(false);

  const feedWidthRef = useRef(feedWidth);
  feedWidthRef.current = feedWidth;
  const splitContainerRef = useRef<HTMLDivElement>(null);
  const chatScroll = useAutoScroll<HTMLDivElement>(
    [chat.length, pendingUserMsg, thinking, streamingText, liveTools.length, consents.length, mode, tab, wideRightTab],
    { instant: Boolean(streamingText), count: chat.length + (pendingUserMsg ? 1 : 0) },
  );
  const feedScroll = useAutoScroll<HTMLDivElement>(
    [segments.length, mode, tab],
    { count: segments.length },
  );

  useEffect(() => {
    const applyTheme = (s: Settings) => {
      const sysDark = window.matchMedia("(prefers-color-scheme: dark)").matches;
      const isDark = s.ui.theme === "dark" || (s.ui.theme === "system" && sysDark);
      document.documentElement.dataset.theme = isDark ? "dark" : "light";
      document.documentElement.classList.toggle("dark", isDark);
      document.documentElement.dataset.aurora = s.ui.aurora;
      document.documentElement.dataset.motion = s.ui.motion ? "on" : "off";
    };

    let latestSettings: Settings | null = null;
    const mq = window.matchMedia("(prefers-color-scheme: dark)");
    const onMqChange = () => {
      if (latestSettings) applyTheme(latestSettings);
    };
    mq.addEventListener?.("change", onMqChange);

    api.getSettings().then((s) => {
      latestSettings = s;
      setSettings(s);
      applyTheme(s);
    }).catch(() => {});
    api.getHudPinned().then(setPinned).catch(() => {});
    api.getHudProtected?.().then((v) => setProtectedMode(Boolean(v))).catch(() => {});
    api.getHudScreenInfo?.()
      .then((info) => {
        if (info) setSingleMonitor(Boolean(info.single_monitor));
      })
      .catch(() => {});
    api.getHudMode?.()
      .then((m) => {
        if (m === "compact" || m === "chat" || m === "wide") {
          expandedModeRef.current = m;
          setMode(m);
          saveHudMode(m);
        }
      })
      .catch(() => {});
    api.getRecordingStatus().then(setRec).catch(() => {});
    api.getLiveSegments().then(setSegments).catch(() => {});
    api.getLiveChat().then(setChat).catch(() => {});
    api.getLiveSummary().then(setLiveSummary).catch(() => {});
    api.getLiveYolo().then(setYolo).catch(() => {});
    api.getLiveDnd().then(setDnd).catch(() => {});
    api.getLiveBriefings().then(setBriefings).catch(() => {});
    api.getLiveAgenda().then(setAgenda).catch(() => {});
    api
      .listHarnessCommands(null)
      .then((res) => {
        if (res?.commands?.length) setHarnessCommands(res.commands);
        if (res?.provider) setHarnessProvider(res.provider);
      })
      .catch(() => {});

    const unsubs: (() => void)[] = [];
    let cancelled = false;
    (async () => {
      try {
        const u1 = await listen<RecordingSnapshot>("recording:state", (e) => setRec(e.payload));
        const u3 = await listen<LiveSegment>("live:segment", (e) => {
          setSegments((prev) =>
            prev.some((s) => s.id === e.payload.id) ? prev : [...prev, e.payload],
          );
        });
        const u3rel = await listen<{ from: string; to: string }>("live:relabel", (e) => {
          if (!e.payload?.from || !e.payload?.to) return;
          setSegments((prev) =>
            prev.map((s) =>
              s.speaker === e.payload.from ? { ...s, speaker: e.payload.to } : s,
            ),
          );
        });
        const u4 = await listen("live:reset", () => {
          setSegments([]);
          setChat([]);
          setLiveSummary(null);
          setStreamingText("");
          setPendingUserMsg(null);
          setLiveTools([]);
          setConsents([]);
          setProactiveThinking(false);
          setYolo(false);
          setBriefings([]);
          api.getLiveAgenda().then(setAgenda).catch(() => {});
        });
        const u4prot = await listen<boolean>("hud:protected_updated", (e) => {
          setProtectedMode(Boolean(e.payload));
        });
        const u4yolo = await listen<boolean>("live:yolo_updated", (e) => {
          setYolo(Boolean(e.payload));
        });
        const u4dnd = await listen<boolean>("live:dnd_updated", (e) => {
          setDnd(Boolean(e.payload));
        });
        const u4brief = await listen<SpeakerBriefing[]>("live:briefing_updated", (e) => {
          if (Array.isArray(e.payload)) setBriefings(e.payload);
        });
        const u4agenda = await listen<AgendaItem[]>("live:agenda_updated", (e) => {
          if (Array.isArray(e.payload)) setAgenda(e.payload);
        });
        const u5user = await listen<ChatEntry>("live:user_message", (e) => {
          const entry = e.payload;
          if (!entry?.id) return;
          setPendingUserMsg(null);
          setChat((prev) =>
            prev.some((m) => m.id === entry.id) ? prev : [...prev, entry],
          );
        });
        const u5 = await listen("live:chat_updated", () => {
          setStreamingText("");
          setPendingUserMsg(null);
          setLiveTools([]);
          api.getLiveChat().then(setChat).catch(() => {});
        });
        const u5sum = await listen<LiveSummaryState>("live:summary_updated", (e) => {
          if (e.payload) setLiveSummary(e.payload);
        });
        const u5pro = await listen<boolean>("live:proactive_thinking", (e) => {
          setProactiveThinking(Boolean(e.payload));
          setStreamingText("");
          setLiveTools([]);
        });
        const u6 = await listen<{ delta: string }>("live:chat_chunk", (e) => {
          if (e.payload?.delta) {
            setStreamingText((prev) => prev + e.payload.delta);
          }
        });
        const u6tool = await listen<ToolEventPayload>("live:tool", (e) => {
          const p = e.payload;
          if (!p) return;
          if (p.phase === "use") {
            setLiveTools((prev) => {
              const idx = prev.findIndex((t) => t.id === p.id);
              const nextItem: LiveToolCall = {
                id: p.id,
                name: p.name || "Инструмент",
                summary: p.summary,
                status: "running",
              };
              if (idx >= 0) {
                const copy = [...prev];
                copy[idx] = { ...copy[idx], ...nextItem };
                return copy;
              }
              return [...prev, nextItem];
            });
          } else if (p.phase === "result") {
            setLiveTools((prev) =>
              prev.map((t) =>
                t.id === p.id
                  ? {
                      ...t,
                      status: p.ok === false ? "error" : "ok",
                      preview: p.preview,
                    }
                  : t,
              ),
            );
          }
        });
        const u6consent = await listen<ConsentRequestPayload>(
          "live:consent_request",
          (e) => {
            const p = e.payload;
            if (!p) return;
            setConsents((prev) =>
              prev.some((c) => c.request_id === p.request_id) ? prev : [...prev, p],
            );
          },
        );
        const u7 = await listen<Settings>("settings:updated", (e) => {
          latestSettings = e.payload;
          setSettings(e.payload);
          applyTheme(e.payload);
          api
            .listHarnessCommands(null)
            .then((res) => {
              if (res?.commands?.length) setHarnessCommands(res.commands);
              if (res?.provider) setHarnessProvider(res.provider);
            })
            .catch(() => {});
        });
        if (cancelled) {
          u1(); u3(); u3rel(); u4(); u4prot(); u4yolo(); u4dnd(); u4brief(); u4agenda(); u5user(); u5(); u5sum(); u5pro(); u6(); u6tool(); u6consent(); u7();
        } else {
          unsubs.push(u1, u3, u3rel, u4, u4prot, u4yolo, u4dnd, u4brief, u4agenda, u5user, u5, u5sum, u5pro, u6, u6tool, u6consent, u7);
        }
      } catch {
        // вне Tauri
      }
    })();

    return () => {
      cancelled = true;
      mq.removeEventListener?.("change", onMqChange);
      unsubs.forEach((f) => f());
    };
  }, []);

  // Перетаскиваемый разделитель ширины колонки живой расшифровки в wide-режиме
  useEffect(() => {
    if (!resizingFeed) return;
    const onMove = (e: MouseEvent) => {
      const left = splitContainerRef.current?.getBoundingClientRect().left ?? 0;
      const total = splitContainerRef.current?.getBoundingClientRect().width ?? 800;
      const maxW = Math.max(280, Math.round(total * 0.72));
      const next = Math.min(maxW, Math.max(200, Math.round(e.clientX - left)));
      feedWidthRef.current = next;
      setFeedWidth(next);
    };
    const onUp = () => {
      setResizingFeed(false);
      try {
        localStorage.setItem(HUD_FEED_WIDTH_KEY, String(feedWidthRef.current));
      } catch {
        // ignore
      }
    };
    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", onUp);
    return () => {
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", onUp);
    };
  }, [resizingFeed]);

  const slashSuggestions = useMemo(
    () => matchSlashSuggestions(harnessCommands, input),
    [harnessCommands, input],
  );

  useEffect(() => {
    setSlashIdx(0);
  }, [slashSuggestions.length, input]);

  const applySlashSuggestion = (item: SlashSuggestion) => {
    if (item.rawName === "clear") {
      setInput("");
      setClearChatOpen(true);
      return;
    }
    if (item.sendOnSelect) {
      send(item.completionText);
    } else {
      setInput(item.completionText);
      requestAnimationFrame(() => inputRef.current?.focus());
    }
  };

  const switchMode = async (next: "pill" | "compact" | "chat" | "wide") => {
    setMode(next);
    if (next === "compact" || next === "chat" || next === "wide") {
      expandedModeRef.current = next;
      saveHudMode(next);
    }
    if (next === "wide" && tab === "transcript") {
      setTab("chat");
    }
    await api.setHudMode(next).catch(() => {});
  };

  const toggleProtected = async () => {
    const target = !protectedMode;
    setProtectedMode(target);
    const next = await api.setHudProtected(target).catch(() => protectedMode);
    setProtectedMode(next);
  };

  const togglePin = async () => {
    const next = await api.setHudPinned(!pinned).catch(() => pinned);
    setPinned(next);
  };

  const patchSettings = async (patch: Record<string, unknown>) => {
    const updated = await api.patchSettings(patch).catch(() => null);
    if (updated) setSettings(updated);
  };

  const attachFile = async () => {
    const picked = await api.pickChatAttachment().catch(() => null);
    if (picked && !attachments.includes(picked)) {
      setAttachments((prev) => [...prev, picked]);
    }
  };

  const handlePaste = (e: ClipboardEvent<HTMLTextAreaElement>) => {
    const items = e.clipboardData?.items;
    if (!items) return;
    for (const item of Array.from(items)) {
      if (item.type.startsWith("image/")) {
        const blob = item.getAsFile();
        if (!blob) continue;
        e.preventDefault();
        const ext = item.type.split("/")[1]?.replace("jpeg", "jpg") || "png";
        const reader = new FileReader();
        reader.onload = async () => {
          if (typeof reader.result !== "string") return;
          try {
            const saved = await api.savePastedImage(null, reader.result, ext);
            setAttachments((prev) => (prev.includes(saved) ? prev : [...prev, saved]));
          } catch (ex) {
            setErr(String(ex));
          }
        };
        reader.readAsDataURL(blob);
        break;
      }
    }
  };

  const startRec = async (title: string | null, temporary: boolean) => {
    setErr(null);
    try {
      const snap = await api.startRecording(title, temporary);
      if (snap) setRec(snap);
    } catch (e) {
      setErr(String(e));
    }
  };

  const stopRec = async (discard: boolean) => {
    setErr(null);
    try {
      await api.stopRecording(discard);
      const snap = await api.getRecordingStatus().catch(() => null);
      if (snap) setRec(snap);
    } catch (e) {
      setErr(String(e));
    }
  };

  const keepTemporary = async () => {
    setErr(null);
    try {
      const snap = await api.keepTemporaryRecording();
      if (snap) setRec(snap);
    } catch (e) {
      setErr(String(e));
    }
  };

  const handleRequestStop = () => {
    if (rec?.temporary) {
      setStopTempOpen(true);
    } else {
      stopRec(false);
    }
  };

  const copyLiveTranscript = () => {
    if (segments.length === 0) return;
    const text = segments
      .map((s) => `[${formatDuration(s.start)}] ${s.speaker}: ${s.text}`)
      .join("\n");
    navigator.clipboard?.writeText(text).catch(() => {});
    setCopiedFeed(true);
    setTimeout(() => setCopiedFeed(false), 1400);
  };

  const refreshLiveSummary = async () => {
    if (summaryBusy) return;
    setSummaryBusy(true);
    setErr(null);
    try {
      const next = await api.refreshLiveSummary();
      setLiveSummary(next);
    } catch (e) {
      setErr(String(e));
    } finally {
      setSummaryBusy(false);
    }
  };

  const toggleDnd = () => {
    setDnd((prev) => {
      const next = !prev;
      api.setLiveDnd(next).catch(() => {});
      return next;
    });
  };

  const clickAgentButton = async (label: string) => {
    if (thinking) return;
    setErr(null);
    setStreamingText("");
    setLiveTools([]);
    setConsents([]);
    setPendingUserMsg({
      id: `optimistic-btn-${Date.now()}`,
      kind: "user",
      text: label,
      at: Date.now() / 1000,
      seq: null,
      after_meeting: false,
    });
    setThinking(true);
    chatScroll.scrollToBottom();
    try {
      await api.clickLiveButton(label);
      const latest = await api.getLiveChat();
      setChat(latest);
    } catch (e) {
      setErr(String(e));
    } finally {
      setThinking(false);
      setPendingUserMsg(null);
      setStreamingText("");
      setLiveTools([]);
      setConsents([]);
    }
  };

  const reactToMessage = async (
    messageId: string,
    kind: "up" | "down" | "explain",
  ) => {
    setErr(null);
    if (kind === "explain") {
      setThinking(true);
      setStreamingText("");
    }
    try {
      await api.reactLiveMessage(messageId, kind);
      const latest = await api.getLiveChat();
      setChat(latest);
    } catch (e) {
      setErr(String(e));
    } finally {
      if (kind === "explain") {
        setThinking(false);
        setStreamingText("");
      }
    }
  };

  const send = async (override?: string) => {
    const raw = (override ?? input).trim();
    const activeAttachments = override ? [] : attachments;
    if ((!raw && activeAttachments.length === 0) || thinking) return;

    const lower = raw.toLowerCase();
    if (lower === "/clear") {
      setInput("");
      setClearChatOpen(true);
      return;
    }

    let prompt = raw || "Посмотри приложенные файлы в контексте звонка.";
    if (raw.startsWith("/")) {
      const cmd = raw.slice(1).split(/\s+/)[0]?.toLowerCase() ?? "";
      const rest = raw.slice(1 + cmd.length).trim();
      if (MEET_PROMPT_EXPANSIONS[cmd]) {
        prompt = rest
          ? `${MEET_PROMPT_EXPANSIONS[cmd]}\nДополнение пользователя: ${rest}`
          : MEET_PROMPT_EXPANSIONS[cmd];
      }
    }

    setInput("");
    if (!override) setAttachments([]);
    setErr(null);
    setStreamingText("");
    setLiveTools([]);
    setConsents([]);
    const displayMsg = raw || "Посмотри приложенные файлы в контексте звонка.";
    setPendingUserMsg({
      id: `optimistic-user-${Date.now()}`,
      kind: "user",
      text: displayMsg,
      at: Date.now() / 1000,
      seq: null,
      after_meeting: false,
    });
    setThinking(true);
    chatScroll.scrollToBottom();
    try {
      await api.askLiveAssistant(prompt, activeAttachments);
      const latest = await api.getLiveChat();
      setChat(latest);
    } catch (e) {
      setErr(String(e));
    } finally {
      setThinking(false);
      setPendingUserMsg(null);
      setStreamingText("");
      setLiveTools([]);
      setConsents([]);
    }
  };

  const handleConsent = (requestId: string, allow: boolean) => {
    setConsents((prev) => prev.filter((c) => c.request_id !== requestId));
    api.respondAssistantConsent(requestId, allow).catch(() => {});
  };

  const isRecording = Boolean(rec?.active);
  const lastSeg = segments[segments.length - 1];
  const lastAssistantMsg = useMemo(() => {
    for (let i = chat.length - 1; i >= 0; i--) {
      if (chat[i].kind === "assistant" && chat[i].text?.trim()) {
        return chat[i];
      }
    }
    return null;
  }, [chat]);

  const isCompact = mode === "compact";
  const borderAccentClass = protectedMode
    ? "border-emerald-500/45"
    : "border-amber-500/55";

  // Компактный режим пилюли (непрозрачная капсула с индикатором защиты экрана)
  if (mode === "pill") {
    return (
      <div className="h-full w-full p-1.5 select-none">
        <div
          data-tauri-drag-region
          className={`meet-hud-surface flex h-full w-full items-center justify-between gap-2 rounded-full border px-3 ${borderAccentClass}`}
        >
          <div className="flex min-w-0 flex-1 items-center gap-2">
            <MeetRingMark variant="ring" size={20} recording={isRecording} alt="Meet" />
            <span className="shrink-0 font-mono text-xs font-semibold tabular-nums">
              {isRecording ? (
                <HudRecordingElapsed initial={rec?.elapsed_s ?? 0} />
              ) : (
                "Meet HUD"
              )}
            </span>
            <button
              type="button"
              onClick={() => switchMode(expandedModeRef.current)}
              className="min-w-0 truncate text-left text-xs text-muted hover:text-foreground"
            >
              {thinking
                ? "Ассистент думает…"
                : !dnd && lastAssistantMsg?.text
                  ? lastAssistantMsg.text.split("\n")[0]
                  : lastSeg
                    ? lastSeg.text
                    : isRecording
                      ? "Слушает звонок…"
                      : "Готов к встрече"}
            </button>
          </div>
          <div className="flex shrink-0 items-center gap-1">
            <Tooltip>
              <TooltipTrigger asChild>
                <Button
                  size="icon-sm"
                  variant="ghost"
                  aria-label={
                    protectedMode
                      ? "Скрыт от экрана (нажмите, чтобы показать на шаринге)"
                      : "Виден на экране (нажмите, чтобы скрыть от шаринга)"
                  }
                  className={`h-7 w-7 rounded-full ${
                    protectedMode
                      ? "bg-emerald-500/14 text-emerald-600 hover:bg-emerald-500/22 dark:text-emerald-300"
                      : "bg-amber-500/16 text-amber-600 hover:bg-amber-500/24 dark:text-amber-300"
                  }`}
                  onClick={toggleProtected}
                >
                  {protectedMode ? (
                    <EyeOff className="h-3.5 w-3.5" />
                  ) : (
                    <Eye className="h-3.5 w-3.5" />
                  )}
                </Button>
              </TooltipTrigger>
              <TooltipContent side="bottom">
                {protectedMode
                  ? "Скрыт от демонстрации и записи экрана. Нажмите, чтобы сделать окно видимым."
                  : "Виден на демонстрации экрана! Нажмите, чтобы скрыть от захвата."}
              </TooltipContent>
            </Tooltip>
            <Tooltip>
              <TooltipTrigger asChild>
                <Button
                  size="icon-sm"
                  variant="ghost"
                  aria-label="Развернуть ассистента"
                  className="h-7 w-7 rounded-full"
                  onClick={() => switchMode(expandedModeRef.current)}
                >
                  <Maximize2 className="h-3.5 w-3.5" />
                </Button>
              </TooltipTrigger>
              <TooltipContent side="bottom">Развернуть ассистента</TooltipContent>
            </Tooltip>
            {isRecording && (
              <Tooltip>
                <TooltipTrigger asChild>
                  <Button
                    size="icon-sm"
                    variant="destructive"
                    aria-label="Остановить запись"
                    className="h-7 w-7 rounded-full"
                    onClick={handleRequestStop}
                  >
                    <Square className="h-3 w-3 fill-current" />
                  </Button>
                </TooltipTrigger>
                <TooltipContent side="bottom">Остановить запись</TooltipContent>
              </Tooltip>
            )}
          </div>
        </div>

        <ConfirmDialog
          open={stopTempOpen}
          onOpenChange={setStopTempOpen}
          title="Завершить временную встречу?"
          description="Аудио и живой чат временной встречи не сохраняются после остановки."
          confirmLabel="Завершить"
          destructive
          onConfirm={() => stopRec(false)}
        />
      </div>
    );
  }

  return (
    <div className="h-full w-full p-0.5">
      <div className={`meet-hud-surface flex h-full w-full flex-col overflow-hidden rounded-2xl border text-foreground ${borderAccentClass}`}>
        <div
          aria-hidden="true"
          className={`h-[2px] w-full shrink-0 transition-colors ${
            protectedMode ? "bg-emerald-500/80" : "bg-amber-500/85"
          }`}
        />
        {/* Шапка HUD (перетаскивание + двойной клик для разворота на весь экран) */}
        <header
          data-tauri-drag-region
          onDoubleClick={() => api.toggleHudMaximize().catch(() => {})}
          className={`@container flex shrink-0 items-center justify-between gap-1.5 border-b border-separator/70 bg-surface-secondary select-none ${
            isCompact ? "px-2 py-1.5" : "px-3 py-2"
          }`}
        >
          <div className="flex min-w-0 items-center gap-1.5 overflow-hidden">
            <MeetRingMark variant="ring" size={18} recording={isRecording} alt="Meet" />
            <span
              className={`whitespace-nowrap text-xs font-semibold ${
                isRecording ? "shrink-0 font-mono tabular-nums" : "truncate"
              }`}
            >
              {isRecording ? (
                <HudRecordingElapsed initial={rec?.elapsed_s ?? 0} />
              ) : (
                "Ассистент"
              )}
            </span>

            {isRecording && !isCompact && (
              <Tooltip>
                <TooltipTrigger asChild>
                  <span>
                    <HudLevelBars
                      initialMic={rec?.mic_level ?? 0}
                      initialSys={rec?.sys_level ?? 0}
                    />
                  </span>
                </TooltipTrigger>
                <TooltipContent side="bottom">
                  Уровни микрофона и собеседников
                </TooltipContent>
              </Tooltip>
            )}

            {!isCompact && (
              <span className="hidden shrink-0 whitespace-nowrap rounded-md bg-surface px-1.5 py-0.5 text-[10px] text-muted @[580px]:inline-flex">
                {thinking
                  ? "Отвечает…"
                  : proactiveThinking
                    ? "Анализирует…"
                    : isRecording
                      ? rec?.temporary
                        ? "Временная"
                        : "Слушает"
                      : "Готов"}
              </span>
            )}
          </div>

          <div className="flex shrink-0 items-center gap-0.5">
            {!isRecording ? (
              <Button
                size="sm"
                variant="default"
                aria-label="Начать запись"
                className="mr-0.5 h-6.5 gap-1 rounded-lg px-1.5 text-[11px] @[600px]:px-2"
                onClick={() => startRec(null, false)}
              >
                <Mic className="h-3 w-3" />
                <span className="hidden @[600px]:inline">Записать</span>
              </Button>
            ) : (
              <Button
                size="sm"
                variant="destructive"
                aria-label="Остановить запись"
                className="mr-0.5 h-6.5 gap-1 rounded-lg px-1.5 text-[11px] @[600px]:px-2"
                onClick={handleRequestStop}
              >
                <Square className="h-2.5 w-2.5 fill-current" />
                <span className="hidden @[600px]:inline">Стоп</span>
              </Button>
            )}

            <Tooltip>
              <TooltipTrigger asChild>
                <Button
                  size="sm"
                  variant="ghost"
                  aria-label={
                    protectedMode
                      ? "Скрыт от демонстрации экрана"
                      : "Виден на демонстрации экрана"
                  }
                  onClick={toggleProtected}
                  className={`h-6.5 gap-1 rounded-lg border px-1.5 text-[10.5px] font-medium transition-colors ${
                    protectedMode
                      ? "border-emerald-500/35 bg-emerald-500/14 text-emerald-700 hover:bg-emerald-500/22 dark:text-emerald-300"
                      : "border-amber-500/40 bg-amber-500/15 text-amber-700 hover:bg-amber-500/24 dark:text-amber-300"
                  }`}
                >
                  {protectedMode ? (
                    <EyeOff className="h-3 w-3" />
                  ) : (
                    <Eye className="h-3 w-3" />
                  )}
                  <span
                    className={
                      yolo || dnd ? "hidden @[360px]:inline" : "hidden @[310px]:inline"
                    }
                  >
                    {protectedMode ? "Скрыт" : "Виден"}
                  </span>
                </Button>
              </TooltipTrigger>
              <TooltipContent side="bottom" className="max-w-xs">
                {protectedMode
                  ? "Скрыт от демонстрации и записи экрана. Нажмите, чтобы сделать окно видимым."
                  : "Виден на демонстрации экрана! Нажмите, чтобы скрыть от захвата."}
              </TooltipContent>
            </Tooltip>

            <Tooltip>
              <TooltipTrigger asChild>
                <Button
                  size="icon-sm"
                  variant={pinned ? "secondary" : "ghost"}
                  aria-label={pinned ? "Открепить поверх окон" : "Закрепить поверх окон"}
                  onClick={togglePin}
                  className="hidden h-6.5 w-6.5 rounded-lg text-muted hover:text-foreground @[420px]:inline-flex"
                >
                  {pinned ? (
                    <Pin className="h-3.5 w-3.5 text-accent" />
                  ) : (
                    <PinOff className="h-3.5 w-3.5" />
                  )}
                </Button>
              </TooltipTrigger>
              <TooltipContent side="bottom">
                {pinned ? "Закреплено поверх всех окон" : "Закрепить поверх всех окон"}
              </TooltipContent>
            </Tooltip>

            <Tooltip>
              <TooltipTrigger asChild>
                <Button
                  size="sm"
                  variant={yolo ? "destructive" : "ghost"}
                  aria-label={yolo ? "Выключить режим YOLO" : "Включить режим YOLO"}
                  onClick={() => {
                    if (yolo) {
                      api.setLiveYolo(false).then(setYolo).catch(() => {});
                    } else {
                      setYoloConfirmOpen(true);
                    }
                  }}
                  className={`h-6.5 gap-1 rounded-lg px-1.5 text-[10.5px] font-medium ${
                    yolo
                      ? "inline-flex bg-rose-500/18 text-rose-600 ring-1 ring-rose-500/40 hover:bg-rose-500/25 dark:text-rose-300"
                      : "hidden text-muted hover:text-foreground @[540px]:inline-flex"
                  }`}
                >
                  <Zap className={`h-3 w-3 ${yolo ? "fill-current" : ""}`} />
                  <span>YOLO</span>
                </Button>
              </TooltipTrigger>
              <TooltipContent side="bottom" className="max-w-xs">
                {yolo
                  ? "YOLO включён до конца встречи (нажмите, чтобы выключить)"
                  : "Включить YOLO до конца встречи: правка файлов и команды без подтверждения"}
              </TooltipContent>
            </Tooltip>

            <Tooltip>
              <TooltipTrigger asChild>
                <Button
                  size="icon-sm"
                  variant={dnd ? "secondary" : "ghost"}
                  aria-label={dnd ? "Выключить режим «Не отвлекать»" : "Не отвлекать"}
                  onClick={toggleDnd}
                  className={`h-6.5 w-6.5 rounded-lg text-muted hover:text-foreground ${
                    dnd ? "inline-flex" : "hidden @[460px]:inline-flex"
                  }`}
                >
                  {dnd ? (
                    <BellOff className="h-3.5 w-3.5 text-amber-500" />
                  ) : (
                    <Bell className="h-3.5 w-3.5" />
                  )}
                </Button>
              </TooltipTrigger>
              <TooltipContent side="bottom">
                {dnd ? "Режим «Не отвлекать» включён" : "Не отвлекать"}
              </TooltipContent>
            </Tooltip>

            <Tooltip>
              <TooltipTrigger asChild>
                <Button
                  size="icon-sm"
                  variant={mode === "compact" ? "secondary" : "ghost"}
                  aria-label="Компактный режим HUD"
                  onClick={() => switchMode(mode === "compact" ? "chat" : "compact")}
                  className={`h-6.5 w-6.5 rounded-lg text-muted hover:text-foreground ${
                    isCompact ? "inline-flex" : "hidden @[390px]:inline-flex"
                  }`}
                >
                  <PanelRightClose className="h-3.5 w-3.5" />
                </Button>
              </TooltipTrigger>
              <TooltipContent side="bottom">
                {mode === "compact"
                  ? "Выйти из компактного режима"
                  : singleMonitor
                    ? "Компактный режим (рекомендуется для одного монитора)"
                    : "Компактный режим"}
              </TooltipContent>
            </Tooltip>

            <Tooltip>
              <TooltipTrigger asChild>
                <Button
                  size="icon-sm"
                  variant={mode === "wide" ? "secondary" : "ghost"}
                  aria-label="Две колонки (расшифровка и чат)"
                  onClick={() => switchMode(mode === "wide" ? "chat" : "wide")}
                  className="hidden h-6.5 w-6.5 rounded-lg text-muted hover:text-foreground @[440px]:inline-flex"
                >
                  <PanelLeft className="h-3.5 w-3.5" />
                </Button>
              </TooltipTrigger>
              <TooltipContent side="bottom">
                {mode === "wide"
                  ? "Вернуть одноколоночный вид"
                  : "Две колонки: расшифровка слева, чат справа"}
              </TooltipContent>
            </Tooltip>

            <Tooltip>
              <TooltipTrigger asChild>
                <Button
                  size="icon-sm"
                  variant={prefsOpen ? "secondary" : "ghost"}
                  aria-label="Параметры сессии"
                  onClick={() => setPrefsOpen((v) => !v)}
                  className="h-6.5 w-6.5 rounded-lg text-muted hover:text-foreground"
                >
                  <SlidersHorizontal className="h-3.5 w-3.5" />
                </Button>
              </TooltipTrigger>
              <TooltipContent side="bottom">Профиль, права и частота</TooltipContent>
            </Tooltip>

            <DropdownMenu>
              <DropdownMenuTrigger asChild>
                <Button
                  size="icon-sm"
                  variant="ghost"
                  aria-label="Ещё действия HUD"
                  className="h-6.5 w-6.5 rounded-lg text-muted hover:text-foreground"
                >
                  <MoreHorizontal className="h-3.5 w-3.5" />
                </Button>
              </DropdownMenuTrigger>
              <DropdownMenuContent align="end" className="w-56">
                {isRecording && rec?.temporary && (
                  <DropdownMenuItem onSelect={keepTemporary}>
                    <BookmarkCheck className="h-3.5 w-3.5 text-emerald-500" />
                    Сохранить встречу (перевести в обычную)
                  </DropdownMenuItem>
                )}
                {!isRecording && (
                  <DropdownMenuItem onSelect={() => startRec("Временная встреча", true)}>
                    <Clock className="h-3.5 w-3.5 text-muted" />
                    Временная запись (без сохранения)
                  </DropdownMenuItem>
                )}
                <DropdownMenuItem onSelect={togglePin}>
                  {pinned ? (
                    <PinOff className="h-3.5 w-3.5 text-muted" />
                  ) : (
                    <Pin className="h-3.5 w-3.5 text-accent" />
                  )}
                  {pinned ? "Открепить поверх окон" : "Закрепить поверх окон"}
                </DropdownMenuItem>
                <DropdownMenuItem onSelect={toggleDnd}>
                  {dnd ? (
                    <Bell className="h-3.5 w-3.5 text-muted" />
                  ) : (
                    <BellOff className="h-3.5 w-3.5 text-amber-500" />
                  )}
                  {dnd ? "Выключить «Не отвлекать»" : "Не отвлекать"}
                </DropdownMenuItem>
                <DropdownMenuItem
                  onSelect={() => {
                    if (yolo) {
                      api.setLiveYolo(false).then(setYolo).catch(() => {});
                    } else {
                      setYoloConfirmOpen(true);
                    }
                  }}
                >
                  <Zap
                    className={`h-3.5 w-3.5 ${
                      yolo ? "fill-current text-rose-500" : "text-muted"
                    }`}
                  />
                  {yolo ? "Выключить YOLO" : "Включить режим YOLO…"}
                </DropdownMenuItem>
                <DropdownMenuSeparator />
                <DropdownMenuItem onSelect={() => switchMode("compact")}>
                  <PanelRightClose className="h-3.5 w-3.5 text-muted" />
                  Компактный вид{singleMonitor ? " (1 экран)" : ""}
                </DropdownMenuItem>
                <DropdownMenuItem onSelect={() => switchMode("chat")}>
                  <Sparkles className="h-3.5 w-3.5 text-muted" />
                  Одна колонка
                </DropdownMenuItem>
                <DropdownMenuItem onSelect={() => switchMode("wide")}>
                  <PanelLeft className="h-3.5 w-3.5 text-muted" />
                  Две колонки (расшифровка и чат)
                </DropdownMenuItem>
                <DropdownMenuItem onSelect={() => switchMode("pill")}>
                  <Minimize2 className="h-3.5 w-3.5 text-muted" />
                  Свернуть в пилюлю
                </DropdownMenuItem>
                <DropdownMenuItem
                  onSelect={() => api.toggleHudMaximize().catch(() => {})}
                >
                  <Maximize2 className="h-3.5 w-3.5 text-muted" />
                  На весь экран / вернуть размер
                </DropdownMenuItem>
                <DropdownMenuItem onSelect={() => api.showMainWindow()}>
                  <ExternalLink className="h-3.5 w-3.5 text-muted" />
                  Открыть основное окно Meet
                </DropdownMenuItem>
                {isRecording && (
                  <>
                    <DropdownMenuSeparator />
                    <DropdownMenuItem
                      destructive
                      onSelect={() => setDiscardOpen(true)}
                    >
                      <Trash2 className="h-3.5 w-3.5" />
                      Остановить без сохранения…
                    </DropdownMenuItem>
                  </>
                )}
              </DropdownMenuContent>
            </DropdownMenu>

            <Tooltip>
              <TooltipTrigger asChild>
                <Button
                  size="icon-sm"
                  variant="ghost"
                  aria-label="Скрыть окно HUD"
                  onClick={() => api.closeLiveHud()}
                  className="h-6.5 w-6.5 rounded-lg text-muted hover:text-foreground"
                >
                  <X className="h-3.5 w-3.5" />
                </Button>
              </TooltipTrigger>
              <TooltipContent side="bottom">Скрыть окно (запись продолжится)</TooltipContent>
            </Tooltip>
          </div>
        </header>

        {/* Компактные вкладки (в одноколоночном режиме) */}
        {mode !== "wide" && (
          <div className="flex shrink-0 items-center justify-between gap-1.5 border-b border-separator/60 bg-surface/50 px-3 py-1.5">
            <div className="inline-flex min-w-0 items-center gap-0.5 rounded-lg bg-surface-secondary/70 p-0.5 text-[11px]">
              {(
                [
                  ["chat", "Чат", chat.length],
                  ["transcript", "Расшифровка", segments.length],
                  ["agenda", "Повестка", agenda.length],
                ] as const
              ).map(([id, label, count]) => (
                <button
                  key={id}
                  type="button"
                  onClick={() => setTab(id)}
                  className={`flex items-center gap-1 whitespace-nowrap rounded-md py-1 font-medium transition-colors ${
                    isCompact ? "px-2" : "px-2.5"
                  } ${
                    tab === id
                      ? "bg-surface text-foreground shadow-2xs"
                      : "text-muted hover:text-foreground"
                  }`}
                >
                  {label}
                  {count > 0 && (
                    <span className="text-[10px] tabular-nums text-muted">
                      {count}
                    </span>
                  )}
                </button>
              ))}
            </div>
            {tab === "transcript" && segments.length > 0 && (
              <Button
                size="sm"
                variant="ghost"
                aria-label="Копировать расшифровку"
                onClick={copyLiveTranscript}
                className="h-6 shrink-0 gap-1 rounded-md px-2 text-[11px] text-muted hover:text-foreground"
              >
                {copiedFeed ? (
                  <>
                    <Check className="h-3 w-3 text-emerald-500" />
                    <span className={isCompact ? "hidden" : ""}>Скопировано</span>
                  </>
                ) : (
                  <>
                    <Copy className="h-3 w-3" />
                    <span className={isCompact ? "hidden" : ""}>Копировать</span>
                  </>
                )}
              </Button>
            )}
          </div>
        )}

        {/* Выдвижная панель параметров сессии */}
        {prefsOpen && settings && (
          <div className="meet-popover flex flex-wrap items-center justify-between gap-2 border-b border-separator/70 bg-surface px-3.5 py-2 text-xs">
            <div className="flex items-center gap-1">
              <span className="text-[11px] text-muted">Профиль:</span>
              {(
                [
                  ["work", "Рабочая"],
                  ["personal", "Личная"],
                ] as const
              ).map(([id, label]) => (
                <button
                  key={id}
                  type="button"
                  onClick={() => patchSettings({ assist: { profile: id } })}
                  className={`rounded-md px-2 py-0.5 text-[11px] ${
                    settings.assist.profile === id
                      ? "bg-accent font-medium text-accent-foreground"
                      : "bg-surface-secondary text-muted hover:text-foreground"
                  }`}
                >
                  {label}
                </button>
              ))}
            </div>
            <div className="flex items-center gap-1">
              <span className="text-[11px] text-muted">Права:</span>
              {(
                [
                  ["readonly", "Чтение"],
                  ["confirm", "Запрос"],
                  ["auto", "Авто"],
                ] as const
              ).map(([id, label]) => (
                <button
                  key={id}
                  type="button"
                  onClick={() => patchSettings({ assist: { autonomy: id } })}
                  className={`rounded-md px-2 py-0.5 text-[11px] ${
                    settings.assist.autonomy === id
                      ? "bg-accent font-medium text-accent-foreground"
                      : "bg-surface-secondary text-muted hover:text-foreground"
                  }`}
                >
                  {label}
                </button>
              ))}
            </div>
            <div className="flex items-center gap-1">
              <span className="text-[11px] text-muted">Частота:</span>
              {(
                [
                  ["less", "Реже"],
                  ["normal", "Обычно"],
                  ["more", "Чаще"],
                ] as const
              ).map(([id, label]) => (
                <button
                  key={id}
                  type="button"
                  onClick={() => patchSettings({ assist: { frequency: id } })}
                  className={`rounded-md px-2 py-0.5 text-[11px] ${
                    settings.assist.frequency === id
                      ? "bg-accent font-medium text-accent-foreground"
                      : "bg-surface-secondary text-muted hover:text-foreground"
                  }`}
                >
                  {label}
                </button>
              ))}
            </div>
          </div>
        )}

        {/* Живая строка последних реплик в компактном режиме / одноколоночном чате */}
        {mode !== "wide" && tab === "chat" && isRecording && segments.length > 0 && (
          <button
            type="button"
            onClick={() => setTab("transcript")}
            className={`flex shrink-0 flex-col gap-0.5 border-b border-separator/60 bg-surface-secondary text-left text-[11px] text-muted transition-colors hover:bg-surface-hover hover:text-foreground ${
              isCompact ? "px-2.5 py-1.5" : "px-3.5 py-1.5"
            }`}
          >
            {(isCompact ? segments.slice(-2) : segments.slice(-1)).map((seg) => (
              <div key={seg.id} className="flex min-w-0 w-full items-center gap-1.5">
                <span className="h-1.5 w-1.5 shrink-0 rounded-full bg-accent" />
                <span className="shrink-0 font-medium text-foreground/85">
                  {seg.speaker}:
                </span>
                <span className="min-w-0 flex-1 truncate">{seg.text}</span>
              </div>
            ))}
            {isCompact && (
              <span className="text-[9.5px] font-medium text-accent">
                Вся расшифровка ({segments.length})
              </span>
            )}
          </button>
        )}

        {/* Брифинг по голосу */}
        {briefings.length > 0 && (
          <div className="shrink-0 border-b border-separator/50 px-2.5 py-1.5">
            <LiveBriefingStrip
              briefings={briefings}
              compact
              onAskAboutSpeaker={(prompt) => {
                setTab("chat");
                setWideRightTab("chat");
                send(prompt).catch(() => {});
              }}
            />
          </div>
        )}

        {/* Основная область */}
        <div
          ref={splitContainerRef}
          className="@container flex min-h-0 flex-1 overflow-hidden"
        >
          <div className="flex h-full min-h-0 w-full flex-col overflow-hidden @[540px]:flex-row">
          {/* Вкладка «Повестка» (в одноколоночном режиме) */}
          {mode !== "wide" && tab === "agenda" && (
            <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
              <LiveAgendaPanel
                items={agenda}
                compact
                onSaveItems={(next) => {
                  setAgenda(next);
                  api.setLiveAgenda(next).then(setAgenda).catch(() => {});
                }}
                onToggleItem={(id, done) => {
                  setAgenda((prev) => prev.map((it) => (it.id === id ? { ...it, done } : it)));
                  api.toggleLiveAgendaItem(id, done).then(setAgenda).catch(() => {});
                }}
              />
            </div>
          )}

          {/* Вкладка «Расшифровка» (в одноколоночном режиме) */}
          {mode !== "wide" && tab === "transcript" && (
            <div className="relative flex min-h-0 flex-1 flex-col overflow-hidden">
              <div
                ref={feedScroll.containerRef}
                onScroll={feedScroll.onScroll}
                className="meet-panel-enter flex-1 space-y-0.5 overflow-y-auto px-2.5 py-2"
              >
                {segments.length === 0 ? (
                  <p className="py-12 text-center text-xs text-muted">
                    {isRecording
                      ? "Реплики появятся через несколько секунд после начала речи…"
                      : "Начните запись, чтобы видеть живую расшифровку в реальном времени"}
                  </p>
                ) : (
                  segments.map((s) => (
                    <div
                      key={s.id}
                      className="group rounded-lg px-2 py-1.5 text-[11.5px] transition-colors hover:bg-surface-secondary/60"
                    >
                      <div className="flex items-center justify-between gap-1.5">
                        <div className="flex min-w-0 items-center gap-1.5">
                          <span
                            className={`truncate rounded px-1.5 py-px text-[10px] font-medium ${speakerBadgeClass(
                              s.speaker,
                            )}`}
                          >
                            {s.speaker}
                          </span>
                          <span className="shrink-0 font-mono text-[10px] tabular-nums text-muted">
                            {formatDuration(s.start)}
                          </span>
                        </div>
                        <button
                          type="button"
                          onClick={() => {
                            setInput(`По реплике «${s.text}»: `);
                            setTab("chat");
                          }}
                          className="shrink-0 rounded px-1.5 py-0.5 text-[10px] text-accent opacity-0 transition-opacity hover:bg-accent/10 group-hover:opacity-100"
                        >
                          Спросить
                        </button>
                      </div>
                      <p className="mt-0.5 leading-snug text-foreground/95">{s.text}</p>
                    </div>
                  ))
                )}
              </div>
              <ScrollToBottomButton
                visible={!feedScroll.isAtBottom}
                unreadCount={feedScroll.unreadCount}
                onClick={() => feedScroll.scrollToBottom()}
              />
            </div>
          )}

          {/* Левая колонка живой расшифровки в широком режиме (всегда СЛЕВА; на узком <540px — компактная верхняя полоса) */}
          {mode === "wide" && (
            <>
              <aside
                style={{ ["--hud-feed-w" as string]: `${feedWidth}px` }}
                className="relative flex h-[32%] shrink-0 flex-col border-b border-separator/70 bg-surface-secondary @[540px]:h-full @[540px]:w-[var(--hud-feed-w)] @[540px]:border-b-0 @[540px]:border-r"
              >
                <div className="flex items-center justify-between gap-2 border-b border-separator/60 px-3 py-2 text-[11px] font-semibold text-muted">
                  <div className="flex items-center gap-1.5">
                    <span>Живая расшифровка</span>
                    <span className="font-mono text-[10px] font-normal tabular-nums">
                      {segments.length}
                    </span>
                  </div>
                  {segments.length > 0 && (
                    <Tooltip>
                      <TooltipTrigger asChild>
                        <button
                          type="button"
                          aria-label="Копировать живую расшифровку"
                          onClick={copyLiveTranscript}
                          className="rounded-md p-1 text-muted transition-colors hover:bg-surface-secondary hover:text-foreground"
                        >
                          {copiedFeed ? (
                            <Check className="h-3 w-3 text-emerald-500" />
                          ) : (
                            <Copy className="h-3 w-3" />
                          )}
                        </button>
                      </TooltipTrigger>
                      <TooltipContent side="bottom">Копировать расшифровку</TooltipContent>
                    </Tooltip>
                  )}
                </div>
                <div className="relative flex min-h-0 flex-1 flex-col overflow-hidden">
                  <div
                    ref={feedScroll.containerRef}
                    onScroll={feedScroll.onScroll}
                    className="flex-1 space-y-0.5 overflow-y-auto px-2 py-2"
                  >
                    {segments.length === 0 ? (
                      <p className="py-10 text-center text-[11px] text-muted">
                        {isRecording
                          ? "Реплики появятся через несколько секунд после начала речи…"
                          : "Начните запись, чтобы видеть речь в реальном времени"}
                      </p>
                    ) : (
                      segments.map((s) => (
                        <div
                          key={s.id}
                          className="group rounded-lg px-2 py-1.5 text-[11.5px] transition-colors hover:bg-surface/80"
                        >
                          <div className="flex items-center justify-between gap-1.5">
                            <div className="flex min-w-0 items-center gap-1.5">
                              <span
                                className={`truncate rounded px-1.5 py-px text-[10px] font-medium ${speakerBadgeClass(
                                  s.speaker,
                                )}`}
                              >
                                {s.speaker}
                              </span>
                              <span className="shrink-0 font-mono text-[10px] tabular-nums text-muted">
                                {formatDuration(s.start)}
                              </span>
                            </div>
                            <button
                              type="button"
                              onClick={() => {
                                setWideRightTab("chat");
                                setInput(`По реплике «${s.text}»: `);
                              }}
                              className="shrink-0 rounded px-1.5 py-0.5 text-[10px] text-accent opacity-0 transition-opacity hover:bg-accent/10 group-hover:opacity-100"
                            >
                              Спросить
                            </button>
                          </div>
                          <p className="mt-0.5 leading-snug text-foreground/95">{s.text}</p>
                        </div>
                      ))
                    )}
                  </div>
                  <ScrollToBottomButton
                    visible={!feedScroll.isAtBottom}
                    unreadCount={feedScroll.unreadCount}
                    onClick={() => feedScroll.scrollToBottom()}
                  />
                </div>

                {/* Разделитель ширины колонок (только при >=540px) */}
                <div
                  role="separator"
                  aria-orientation="vertical"
                  aria-label="Изменить ширину живой расшифровки"
                  onMouseDown={(e) => {
                    e.preventDefault();
                    setResizingFeed(true);
                  }}
                  className={`absolute right-0 top-0 z-10 hidden h-full w-1.5 cursor-col-resize transition-colors @[540px]:block ${
                    resizingFeed ? "bg-accent/60" : "hover:bg-accent/35"
                  }`}
                />
              </aside>
            </>
          )}

          {/* Правая колонка: Чат или Сводка (в wide) / Чат (в chat) */}
          {(mode === "wide" || tab === "chat") && (
            <div className="flex min-h-0 min-w-0 flex-1 flex-col">
              {mode === "wide" && (
                <div className="flex shrink-0 items-center justify-between border-b border-separator/60 bg-surface px-3 py-1.5">
                  <div className="inline-flex items-center gap-0.5 rounded-lg bg-surface-secondary/70 p-0.5 text-[11px]">
                    {(
                      [
                        ["chat", "Чат", chat.length],
                        ["agenda", "Повестка", agenda.length],
                      ] as const
                    ).map(([id, label, count]) => (
                      <button
                        key={id}
                        type="button"
                        onClick={() => setWideRightTab(id)}
                        className={`flex items-center gap-1 rounded-md px-2.5 py-0.5 font-medium transition-colors ${
                          wideRightTab === id
                            ? "bg-surface text-foreground shadow-2xs"
                            : "text-muted hover:text-foreground"
                        }`}
                      >
                        {label}
                        {count > 0 && (
                          <span className="text-[10px] tabular-nums text-muted">
                            {count}
                          </span>
                        )}
                      </button>
                    ))}
                  </div>
                </div>
              )}

              {mode === "wide" && wideRightTab === "agenda" ? (
                <LiveAgendaPanel
                  items={agenda}
                  compact
                  onSaveItems={(next) => {
                    setAgenda(next);
                    api.setLiveAgenda(next).then(setAgenda).catch(() => {});
                  }}
                  onToggleItem={(id, done) => {
                    setAgenda((prev) => prev.map((it) => (it.id === id ? { ...it, done } : it)));
                    api.toggleLiveAgendaItem(id, done).then(setAgenda).catch(() => {});
                  }}
                />
              ) : (
                <>
                  <LiveSummaryBanner
                    key={isCompact ? "compact" : "regular"}
                    summary={liveSummary}
                    busy={summaryBusy}
                    hasSegments={segments.length > 0}
                    dnd={dnd}
                    compact
                    defaultExpanded={!isCompact}
                    storageKey={
                      isCompact
                        ? "meet.hud.compact.summary.expanded"
                        : "meet.hud.summary.expanded"
                    }
                    onRefresh={refreshLiveSummary}
                  />
                  <div className="relative flex min-h-0 flex-1 flex-col overflow-hidden">
                    <div
                      ref={chatScroll.containerRef}
                      onScroll={chatScroll.onScroll}
                      className={`flex-1 space-y-2.5 overflow-y-auto ${
                        isCompact ? "px-2.5 py-2" : "px-3.5 py-3"
                      }`}
                    >
                    {chat.length === 0 && !pendingUserMsg && !thinking && (
                      <div className="py-8 text-center">
                        <div className="mx-auto mb-2.5 flex h-9 w-9 items-center justify-center rounded-xl bg-accent/15 text-accent">
                          <Sparkles className="h-4 w-4" />
                        </div>
                        <p className="text-xs font-medium">
                          Спросите ассистента прямо по ходу звонка
                        </p>
                        <p className="mt-1 text-[11px] text-muted">
                          Наберите «/» для быстрых команд или выберите подсказку
                        </p>
                        <div className="mt-4 flex flex-wrap justify-center gap-1.5">
                          {QUICK_CHIPS.map((c) => (
                            <button
                              key={c.label}
                              type="button"
                              onClick={() => send(c.prompt)}
                              className="rounded-lg border border-border/70 bg-surface px-2.5 py-1 text-[11px] text-foreground/90 transition-colors hover:bg-surface-secondary"
                            >
                              {c.label}
                            </button>
                          ))}
                        </div>
                      </div>
                    )}

                    {chat
                      .filter((m) => m.kind === "tool" || (m.text && m.text.trim()))
                      .map((m) => {
                        if (m.kind === "tool") {
                          return <StoredToolEntry key={m.id} entry={m} compact />;
                        }
                        if (m.kind === "system") {
                          return (
                            <div
                              key={m.id}
                              className="rounded-xl border border-border/55 bg-surface-secondary/50 px-2.5 py-1.5 text-[11px] leading-snug text-muted"
                            >
                              {m.text}
                            </div>
                          );
                        }
                        const isUser = m.kind === "user";
                        if (isUser) {
                          return (
                            <div key={m.id} className="flex justify-end">
                              <div className="max-w-[85%] rounded-2xl border border-border/60 bg-surface-secondary/85 px-3 py-2 text-xs leading-relaxed text-foreground">
                                {m.via === "voice" && (
                                  <div className="mb-1 inline-flex items-center gap-1 rounded-md bg-accent/12 px-1.5 py-0.5 text-[10px] font-medium text-accent">
                                    <Mic className="h-2.5 w-2.5" />
                                    Голосом
                                  </div>
                                )}
                                <p className="whitespace-pre-wrap">{m.text}</p>
                              </div>
                            </div>
                          );
                        }
                        const msgButtons = Array.isArray(m.buttons) ? m.buttons : [];
                        const isPinnedMsg = Boolean(m.pin);
                        return (
                          <div
                            key={m.id}
                            className={`group space-y-1.5 ${
                              isPinnedMsg
                                ? "rounded-xl border border-accent/40 bg-accent/8 px-3 py-2"
                                : ""
                            }`}
                          >
                            {isPinnedMsg && (
                              <div className="flex items-center gap-1 text-[10px] font-medium text-accent">
                                <Pin className="h-3 w-3" />
                                <span>Вопрос к вам</span>
                              </div>
                            )}
                            <div className="text-xs leading-relaxed text-foreground/95">
                              <MarkdownView content={m.text ?? ""} />
                            </div>
                            {msgButtons.length > 0 && (
                              <div className="flex flex-wrap gap-1.5 pt-0.5">
                                {msgButtons.map((btn) => (
                                  <button
                                    key={btn}
                                    type="button"
                                    disabled={thinking}
                                    onClick={() => clickAgentButton(btn)}
                                    className="rounded-lg border border-border/75 bg-surface px-2.5 py-1 text-[11px] font-medium text-foreground/90 transition-colors hover:border-accent/50 hover:bg-surface-secondary disabled:opacity-50"
                                  >
                                    {btn}
                                  </button>
                                ))}
                              </div>
                            )}
                            <div className="flex items-center gap-0.5 opacity-0 transition-opacity group-hover:opacity-100 focus-within:opacity-100">
                              <Tooltip>
                                <TooltipTrigger asChild>
                                  <button
                                    type="button"
                                    aria-label="Полезно"
                                    onClick={() => reactToMessage(m.id, "up")}
                                    className={`inline-flex items-center rounded-md p-1 transition-colors ${
                                      m.reaction === "up"
                                        ? "bg-emerald-500/15 text-emerald-500"
                                        : "text-muted hover:bg-surface-secondary hover:text-foreground"
                                    }`}
                                  >
                                    <ThumbsUp className="h-3 w-3" />
                                  </button>
                                </TooltipTrigger>
                                <TooltipContent side="bottom">Полезно</TooltipContent>
                              </Tooltip>
                              <Tooltip>
                                <TooltipTrigger asChild>
                                  <button
                                    type="button"
                                    aria-label="Не по теме"
                                    onClick={() => reactToMessage(m.id, "down")}
                                    className={`inline-flex items-center rounded-md p-1 transition-colors ${
                                      m.reaction === "down"
                                        ? "bg-rose-500/15 text-rose-500"
                                        : "text-muted hover:bg-surface-secondary hover:text-foreground"
                                    }`}
                                  >
                                    <ThumbsDown className="h-3 w-3" />
                                  </button>
                                </TooltipTrigger>
                                <TooltipContent side="bottom">Не по теме</TooltipContent>
                              </Tooltip>
                              <Tooltip>
                                <TooltipTrigger asChild>
                                  <button
                                    type="button"
                                    aria-label="Поясни"
                                    disabled={thinking}
                                    onClick={() => reactToMessage(m.id, "explain")}
                                    className={`inline-flex items-center rounded-md p-1 transition-colors ${
                                      m.reaction === "explain"
                                        ? "bg-accent/15 text-accent"
                                        : "text-muted hover:bg-surface-secondary hover:text-foreground"
                                    }`}
                                  >
                                    <HelpCircle className="h-3 w-3" />
                                  </button>
                                </TooltipTrigger>
                                <TooltipContent side="bottom">Поясни, на что опирался</TooltipContent>
                              </Tooltip>
                              <button
                                type="button"
                                onClick={() => {
                                  navigator.clipboard
                                    ?.writeText(m.text ?? "")
                                    .catch(() => {});
                                  setCopiedId(m.id);
                                  setTimeout(
                                    () =>
                                      setCopiedId((cur) =>
                                        cur === m.id ? null : cur,
                                      ),
                                    1200,
                                  );
                                }}
                                className="ml-1 inline-flex items-center gap-1 rounded-md px-1.5 py-0.5 text-[10px] text-muted hover:bg-surface-secondary hover:text-foreground"
                              >
                                {copiedId === m.id ? (
                                  <>
                                    <Check className="h-3 w-3 text-emerald-500" />
                                    Скопировано
                                  </>
                                ) : (
                                  <>
                                    <Copy className="h-3 w-3" />
                                    Копировать
                                  </>
                                )}
                              </button>
                            </div>
                          </div>
                        );
                      })}

                    {pendingUserMsg &&
                      !chat.some(
                        (m) =>
                          m.kind === "user" &&
                          m.text === pendingUserMsg.text &&
                          m.id !== pendingUserMsg.id &&
                          (m.at ?? 0) >= (pendingUserMsg.at ?? 0) - 5,
                      ) && (
                        <div className="flex justify-end">
                          <div className="max-w-[85%] rounded-2xl border border-border/60 bg-surface-secondary/85 px-3 py-2 text-xs leading-relaxed text-foreground">
                            <p className="whitespace-pre-wrap">{pendingUserMsg.text}</p>
                          </div>
                        </div>
                      )}

                    {thinking && liveTools.length > 0 && (
                      <LiveToolsList tools={liveTools} compact />
                    )}

                    {consents.map((c) => (
                      <ConsentCard
                        key={c.request_id}
                        request={c}
                        onRespond={handleConsent}
                        compact
                      />
                    ))}

                    {thinking && streamingText ? (
                      <div className="space-y-1">
                        <div className="text-xs leading-relaxed text-foreground/95">
                          <MarkdownView content={streamingText} />
                        </div>
                        <div className="flex items-center gap-1.5 text-[10px] text-muted">
                          <Spinner size="sm" />
                          <span>Дописываю…</span>
                        </div>
                      </div>
                    ) : thinking ? (
                      <div className="flex items-center gap-2 text-xs text-muted">
                        <Spinner size="sm" />
                        Готовлю ответ по ходу встречи…
                      </div>
                    ) : null}

                    {err && (
                      <div className="rounded-xl border border-danger/30 bg-danger/10 px-3 py-2 text-[11px] text-danger">
                        {err}
                      </div>
                    )}
                    </div>
                    <ScrollToBottomButton
                      visible={!chatScroll.isAtBottom}
                      unreadCount={chatScroll.unreadCount}
                      onClick={() => chatScroll.scrollToBottom()}
                    />
                  </div>

                  {/* Композер с вложениями и интерактивным слэш-меню */}
                  <div
                    className={`relative border-t border-separator/70 bg-surface ${
                      isCompact ? "px-2 py-2" : "px-3 py-2.5"
                    }`}
                  >
                    {slashSuggestions.length > 0 && (
                      <div className="meet-popover absolute bottom-full left-3 right-3 z-20 mb-1.5 overflow-hidden rounded-xl border border-border/80 bg-surface/98 shadow-xl backdrop-blur-md">
                        <div className="flex items-center justify-between border-b border-separator/60 px-2.5 py-1 text-[10px] text-muted">
                          <span>
                            Команды и навыки{harnessProvider ? ` (${harnessProvider})` : ""}
                          </span>
                          <span className="tabular-nums">{slashSuggestions.length}</span>
                        </div>
                        <div className="max-h-60 overflow-y-auto p-1">
                          {slashSuggestions.map((cmd, i) => (
                            <button
                              key={cmd.key}
                              type="button"
                              onMouseDown={(e) => {
                                e.preventDefault();
                                applySlashSuggestion(cmd);
                              }}
                              className={`flex w-full flex-col gap-0.5 rounded-lg px-2.5 py-1.5 text-left text-xs transition-colors ${
                                i === slashIdx
                                  ? "bg-surface-secondary text-foreground"
                                  : "text-foreground/85 hover:bg-surface-secondary/70"
                              }`}
                            >
                              <div className="flex min-w-0 items-center justify-between gap-2">
                                <div className="flex min-w-0 items-center gap-1.5">
                                  <span className="shrink-0 font-mono font-medium text-accent">
                                    {cmd.name}
                                  </span>
                                  {cmd.hint && (
                                    <span className="truncate font-mono text-[10px] text-muted">
                                      {cmd.hint}
                                    </span>
                                  )}
                                </div>
                                {cmd.tag && (
                                  <span className="shrink-0 rounded bg-surface-tertiary/80 px-1.5 py-px text-[9.5px] text-muted">
                                    {cmd.tag}
                                  </span>
                                )}
                              </div>
                              <span className="truncate text-[11px] leading-snug text-muted">
                                {cmd.description}
                              </span>
                            </button>
                          ))}
                        </div>
                      </div>
                    )}

                    {attachments.length > 0 && (
                      <div className="mb-2 flex flex-wrap gap-1">
                        {attachments.map((p) => (
                          <span
                            key={p}
                            className="inline-flex items-center gap-1 rounded-lg border border-border/60 bg-surface-secondary px-2 py-0.5 text-[11px]"
                          >
                            <FileText className="h-3 w-3 text-muted" />
                            <span className="max-w-[160px] truncate">
                              {fileBasename(p)}
                            </span>
                            <button
                              type="button"
                              aria-label={`Удалить вложение ${fileBasename(p)}`}
                              onClick={() =>
                                setAttachments((prev) => prev.filter((x) => x !== p))
                              }
                              className="text-muted hover:text-danger"
                            >
                              <X className="h-3 w-3" />
                            </button>
                          </span>
                        ))}
                      </div>
                    )}

                    <div className="flex items-end gap-1.5">
                      <Tooltip>
                        <TooltipTrigger asChild>
                          <Button
                            size="icon"
                            variant="ghost"
                            aria-label="Приложить файл"
                            onClick={attachFile}
                            className={`shrink-0 rounded-xl text-muted hover:text-foreground ${
                              isCompact ? "h-7 w-7" : "h-8 w-8"
                            }`}
                          >
                            <Paperclip className="h-3.5 w-3.5" />
                          </Button>
                        </TooltipTrigger>
                        <TooltipContent side="top">Приложить файл к вопросу</TooltipContent>
                      </Tooltip>
                      <Tooltip>
                        <TooltipTrigger asChild>
                          <Button
                            size="icon"
                            variant="ghost"
                            disabled={capturingSlide}
                            aria-label="Снять экран для ассистента"
                            onClick={async () => {
                              if (capturingSlide) return;
                              setCapturingSlide(true);
                              setErr(null);
                              try {
                                const res = await api.captureLiveSlide(null);
                                if (res.path) {
                                  setAttachments((prev) =>
                                    prev.includes(res.path) ? prev : [...prev, res.path],
                                  );
                                }
                                inputRef.current?.focus();
                              } catch (e) {
                                setErr(String(e));
                              } finally {
                                setCapturingSlide(false);
                              }
                            }}
                            className={`shrink-0 rounded-xl text-muted hover:text-accent ${
                              isCompact ? "h-7 w-7" : "h-8 w-8"
                            }`}
                          >
                            <Camera
                              className={`h-3.5 w-3.5 ${capturingSlide ? "animate-pulse text-accent" : ""}`}
                            />
                          </Button>
                        </TooltipTrigger>
                        <TooltipContent side="top">
                          Снять экран и прикрепить к вопросу
                        </TooltipContent>
                      </Tooltip>
                      <textarea
                        ref={inputRef}
                        rows={1}
                        value={input}
                        onChange={(e) => setInput(e.target.value)}
                        onPaste={handlePaste}
                        onKeyDown={(e) => {
                          if (slashSuggestions.length > 0) {
                            if (e.key === "ArrowDown") {
                              e.preventDefault();
                              setSlashIdx((i) => (i + 1) % slashSuggestions.length);
                              return;
                            }
                            if (e.key === "ArrowUp") {
                              e.preventDefault();
                              setSlashIdx(
                                (i) =>
                                  (i - 1 + slashSuggestions.length) %
                                  slashSuggestions.length,
                              );
                              return;
                            }
                            if (e.key === "Tab") {
                              e.preventDefault();
                              setInput(slashSuggestions[slashIdx].completionText);
                              return;
                            }
                            if (e.key === "Escape") {
                              e.preventDefault();
                              setInput("");
                              return;
                            }
                            if (e.key === "Enter" && !e.shiftKey) {
                              e.preventDefault();
                              applySlashSuggestion(slashSuggestions[slashIdx]);
                              return;
                            }
                          }
                          if (e.key === "Enter" && !e.shiftKey) {
                            e.preventDefault();
                            send();
                          }
                        }}
                        placeholder="Спросить (/ — команды и навыки)"
                        className="max-h-24 min-h-[34px] min-w-0 flex-1 resize-none rounded-xl border border-border/60 bg-surface-secondary/70 px-3 py-2 text-xs leading-4 outline-none placeholder:truncate placeholder:text-muted focus:border-accent/60 focus:ring-2 focus:ring-accent/25"
                      />
                      {chat.length > 0 && (
                        <Tooltip>
                          <TooltipTrigger asChild>
                            <Button
                              size="icon"
                              variant="ghost"
                              aria-label="Очистить чат"
                              onClick={() => setClearChatOpen(true)}
                              className={`shrink-0 rounded-xl text-muted hover:text-danger ${
                                isCompact ? "h-7 w-7" : "h-8 w-8"
                              }`}
                            >
                              <Trash2 className="h-3.5 w-3.5" />
                            </Button>
                          </TooltipTrigger>
                          <TooltipContent side="top">Очистить живой чат</TooltipContent>
                        </Tooltip>
                      )}
                      <Tooltip>
                        <TooltipTrigger asChild>
                          <Button
                            size="icon"
                            variant="default"
                            aria-label="Отправить"
                            disabled={(!input.trim() && attachments.length === 0) || thinking}
                            onClick={() => send()}
                            className={`shrink-0 rounded-xl ${
                              isCompact ? "h-7 w-7" : "h-8 w-8"
                            }`}
                          >
                            <Send className="h-3.5 w-3.5" />
                          </Button>
                        </TooltipTrigger>
                        <TooltipContent side="top">Отправить (Enter)</TooltipContent>
                      </Tooltip>
                    </div>
                  </div>
                </>
              )}
            </div>
          )}
          </div>
        </div>
      </div>

      <ConfirmDialog
        open={discardOpen}
        onOpenChange={setDiscardOpen}
        title="Остановить запись без сохранения?"
        description="Аудио и живой чат этой встречи будут удалены без сохранения."
        confirmLabel="Удалить запись"
        destructive
        onConfirm={() => stopRec(true)}
      />

      <ConfirmDialog
        open={stopTempOpen}
        onOpenChange={setStopTempOpen}
        title="Завершить временную встречу?"
        description="Аудиодорожки и живой чат временной встречи не сохраняются на диск после остановки."
        confirmLabel="Завершить"
        destructive
        onConfirm={() => stopRec(false)}
      />

      <ConfirmDialog
        open={clearChatOpen}
        onOpenChange={setClearChatOpen}
        title="Очистить живой чат?"
        description="Вся переписка текущей сессии с ассистентом будет удалена."
        confirmLabel="Очистить"
        destructive
        onConfirm={() => {
          api.clearLiveChat().then(() => setChat([])).catch(() => {});
        }}
      />

      <ConfirmDialog
        open={yoloConfirmOpen}
        onOpenChange={setYoloConfirmOpen}
        title="Включить YOLO до конца встречи?"
        description="По вашим просьбам в чате или голосом ассистент сможет редактировать файлы, править прототипы, запускать команды и использовать MCP без карточек подтверждения. Чужие реплики и закрытые папки останутся под защитой."
        confirmLabel="Включить YOLO"
        destructive
        onConfirm={async () => {
          setYoloConfirmOpen(false);
          const next = await api.setLiveYolo(true).catch(() => false);
          setYolo(next);
        }}
      />
    </div>
  );
}
