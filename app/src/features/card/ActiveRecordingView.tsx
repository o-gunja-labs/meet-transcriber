import { useEffect, useMemo, useRef, useState, type ClipboardEvent } from "react";
import { listen } from "@tauri-apps/api/event";
import {
  AlertTriangle,
  Bell,
  BellOff,
  BookmarkCheck,
  Camera,
  Check,
  Copy,
  ExternalLink,
  HelpCircle,
  Mic,
  Monitor,
  Paperclip,
  Pin,
  Send,
  SlidersHorizontal,
  Sparkles,
  Square,
  ThumbsDown,
  ThumbsUp,
  Trash2,
  Volume2,
  X,
  Zap,
} from "lucide-react";
import { ConsentCard, LiveToolsList, StoredToolEntry } from "../../components/ChatToolBlocks";
import { MarkdownView } from "../../components/MarkdownView";
import { MeetRingMark } from "../../components/MeetRingMark";
import { ScrollToBottomButton } from "../../components/ScrollToBottomButton";
import { useAutoScroll } from "../../hooks/useAutoScroll";
import {
  AutoStopSilenceBanner,
  LiveTrackMeter,
  RecordingElapsed,
} from "../../components/RecordingLiveTelemetry";
import { Button } from "../../components/ui/button";
import { ConfirmDialog } from "../../components/ui/confirm-dialog";
import { Spinner } from "../../components/ui/spinner";
import { Tooltip, TooltipContent, TooltipTrigger } from "../../components/ui/tooltip";
import { formatDuration, speakerBadgeClass } from "../../lib/format";
import { api } from "../../lib/ipc";
import { useRecordingStore } from "../../lib/recordingStore";
import {
  FALLBACK_MEET_COMMANDS,
  MEET_PROMPT_EXPANSIONS,
  matchSlashSuggestions,
  type SlashSuggestion,
} from "../../lib/slash";
import type {
  AgendaItem,
  ChatEntry,
  ConsentRequestPayload,
  HarnessCommand,
  LiveSegment,
  LiveSummaryState,
  LiveToolCall,
  Settings,
  SlideCapture,
  SpeakerBriefing,
  ToolEventPayload,
} from "../../lib/types";
import { LiveAgendaPanel } from "./LiveAgendaPanel";
import { LiveBriefingStrip } from "./LiveBriefingStrip";
import { LiveSummaryBanner } from "./LiveSummaryBanner";
import { SlidesStrip } from "./SlidesStrip";

interface Props {
  mediaPort: number;
  mediaToken: string;
  autoStopMinutes: number;
  onStopped: (recordingId: string | null) => void;
}

const QUICK_CHIPS = [
  { label: "Суть сейчас", prompt: MEET_PROMPT_EXPANSIONS.summary },
  { label: "Задачи", prompt: MEET_PROMPT_EXPANSIONS.tasks },
  { label: "Решения", prompt: MEET_PROMPT_EXPANSIONS.decisions },
  { label: "Что уточнить?", prompt: "Какой важный вопрос стоит задать прямо сейчас?" },
];

function fileBasename(p: string): string {
  const parts = p.split(/[\\/]/);
  return parts[parts.length - 1] || p;
}

function useIsDesktop(): boolean {
  const [desktop, setDesktop] = useState(() => {
    if (typeof window === "undefined" || typeof window.matchMedia !== "function") {
      return true;
    }
    const mq = window.matchMedia("(min-width: 1024px)");
    return mq ? mq.matches : true;
  });

  useEffect(() => {
    if (typeof window === "undefined" || typeof window.matchMedia !== "function") {
      return;
    }
    const mq = window.matchMedia("(min-width: 1024px)");
    if (!mq || typeof mq.addEventListener !== "function") return;
    const onChange = (e: MediaQueryListEvent) => setDesktop(e.matches);
    setDesktop(mq.matches);
    mq.addEventListener("change", onChange);
    return () => mq.removeEventListener("change", onChange);
  }, []);

  return desktop;
}

export function ActiveRecordingView({
  mediaPort,
  mediaToken,
  autoStopMinutes,
  onStopped,
}: Props) {
  const rec = useRecordingStore((s) => s.recording);

  const [title, setTitle] = useState(rec.title ?? "");
  const [busyStop, setBusyStop] = useState(false);
  const [discardOpen, setDiscardOpen] = useState(false);
  const [stopTempOpen, setStopTempOpen] = useState(false);
  const [clearChatOpen, setClearChatOpen] = useState(false);
  const [yolo, setYolo] = useState(false);
  const [yoloConfirmOpen, setYoloConfirmOpen] = useState(false);

  const [segments, setSegments] = useState<LiveSegment[]>([]);
  const [chat, setChat] = useState<ChatEntry[]>([]);
  const [liveSummary, setLiveSummary] = useState<LiveSummaryState | null>(null);
  const [slides, setSlides] = useState<SlideCapture[]>([]);
  const [autoSlides, setAutoSlides] = useState(false);
  const [capturingSlide, setCapturingSlide] = useState(false);
  const [briefings, setBriefings] = useState<SpeakerBriefing[]>([]);
  const [agenda, setAgenda] = useState<AgendaItem[]>([]);
  const [rightTab, setRightTab] = useState<"chat" | "agenda">("chat");
  const [mobileTab, setMobileTab] = useState<"transcript" | "chat" | "agenda">(
    "transcript",
  );
  const [dnd, setDnd] = useState(false);
  const [settings, setSettings] = useState<Settings | null>(null);
  const [prefsOpen, setPrefsOpen] = useState(false);
  const isDesktop = useIsDesktop();

  const [input, setInput] = useState("");
  const [attachments, setAttachments] = useState<string[]>([]);
  const [harnessCommands, setHarnessCommands] = useState<HarnessCommand[]>(FALLBACK_MEET_COMMANDS);
  const [slashIdx, setSlashIdx] = useState(0);
  const [thinking, setThinking] = useState(false);
  const [proactiveThinking, setProactiveThinking] = useState(false);
  const [pendingUserMsg, setPendingUserMsg] = useState<ChatEntry | null>(null);
  const [streamingText, setStreamingText] = useState("");
  const [liveTools, setLiveTools] = useState<LiveToolCall[]>([]);
  const [consents, setConsents] = useState<ConsentRequestPayload[]>([]);
  const [summaryBusy, setSummaryBusy] = useState(false);
  const [copiedFeed, setCopiedFeed] = useState(false);
  const [copiedMsgId, setCopiedMsgId] = useState<string | null>(null);
  const [err, setErr] = useState<string | null>(null);

  const inputRef = useRef<HTMLTextAreaElement>(null);
  const feedScroll = useAutoScroll<HTMLDivElement>(
    [segments.length, isDesktop, mobileTab],
    { count: segments.length },
  );
  const chatScroll = useAutoScroll<HTMLDivElement>(
    [chat.length, pendingUserMsg, streamingText, liveTools.length, consents.length, isDesktop, mobileTab, rightTab],
    { instant: Boolean(streamingText), count: chat.length + (pendingUserMsg ? 1 : 0) },
  );

  useEffect(() => {
    setTitle(rec.title ?? "");
  }, [rec.id, rec.title]);

  useEffect(() => {
    api.getLiveSegments().then(setSegments).catch(() => {});
    api.getLiveChat().then(setChat).catch(() => {});
    api.getLiveSummary().then(setLiveSummary).catch(() => {});
    api.getLiveYolo().then(setYolo).catch(() => {});
    api.getLiveDnd().then(setDnd).catch(() => {});
    api.getLiveSlides().then(setSlides).catch(() => {});
    api.getLiveAutoSlides().then(setAutoSlides).catch(() => {});
    api.getLiveBriefings().then(setBriefings).catch(() => {});
    api.getLiveAgenda().then(setAgenda).catch(() => {});
    api.getSettings?.().then(setSettings).catch(() => {});
    api
      .listHarnessCommands(null)
      .then((res) => {
        if (res?.commands?.length) setHarnessCommands(res.commands);
      })
      .catch(() => {});

    const unsubs: (() => void)[] = [];
    let cancelled = false;
    (async () => {
      try {
        const uSeg = await listen<LiveSegment>("live:segment", (e) => {
          setSegments((prev) =>
            prev.some((s) => s.id === e.payload.id) ? prev : [...prev, e.payload],
          );
        });
        const uRel = await listen<{ from: string; to: string }>("live:relabel", (e) => {
          if (!e.payload?.from || !e.payload?.to) return;
          setSegments((prev) =>
            prev.map((s) =>
              s.speaker === e.payload.from ? { ...s, speaker: e.payload.to } : s,
            ),
          );
        });
        const uReset = await listen("live:reset", () => {
          setSegments([]);
          setChat([]);
          setLiveSummary(null);
          setSlides([]);
          setBriefings([]);
          setStreamingText("");
          setPendingUserMsg(null);
          setLiveTools([]);
          setConsents([]);
          setProactiveThinking(false);
          setYolo(false);
          api.getLiveAgenda().then(setAgenda).catch(() => {});
        });
        const uYolo = await listen<boolean>("live:yolo_updated", (e) => {
          setYolo(Boolean(e.payload));
        });
        const uDnd = await listen<boolean>("live:dnd_updated", (e) => {
          setDnd(Boolean(e.payload));
        });
        const uSlide = await listen<SlideCapture>("live:slide_captured", (e) => {
          if (!e.payload) return;
          setSlides((prev) =>
            prev.some((s) => s.id === e.payload.id) ? prev : [...prev, e.payload],
          );
        });
        const uAutoSlides = await listen<boolean>("live:auto_slides_updated", (e) => {
          setAutoSlides(Boolean(e.payload));
        });
        const uBrief = await listen<SpeakerBriefing[]>("live:briefing_updated", (e) => {
          if (Array.isArray(e.payload)) setBriefings(e.payload);
        });
        const uAgenda = await listen<AgendaItem[]>("live:agenda_updated", (e) => {
          if (Array.isArray(e.payload)) setAgenda(e.payload);
        });
        const uUser = await listen<ChatEntry>("live:user_message", (e) => {
          const entry = e.payload;
          if (!entry?.id) return;
          setPendingUserMsg(null);
          setChat((prev) =>
            prev.some((m) => m.id === entry.id) ? prev : [...prev, entry],
          );
        });
        const uChat = await listen("live:chat_updated", () => {
          setStreamingText("");
          setPendingUserMsg(null);
          setLiveTools([]);
          api.getLiveChat().then(setChat).catch(() => {});
        });
        const uSummary = await listen<LiveSummaryState>("live:summary_updated", (e) => {
          if (e.payload) setLiveSummary(e.payload);
        });
        const uPro = await listen<boolean>("live:proactive_thinking", (e) => {
          const active = Boolean(e.payload);
          setProactiveThinking(active);
          // Сбрасываем временный стриминг и тулы в начале и по завершении фонового/голосового хода,
          // чтобы ответ не дублировался и не склеивался между ходами.
          setStreamingText("");
          setLiveTools([]);
        });
        const uChunk = await listen<{ delta: string }>("live:chat_chunk", (e) => {
          if (e.payload?.delta) {
            setStreamingText((prev) => prev + e.payload.delta);
          }
        });
        const uTool = await listen<ToolEventPayload>("live:tool", (e) => {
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
        const uConsent = await listen<ConsentRequestPayload>("live:consent_request", (e) => {
          const p = e.payload;
          if (!p) return;
          setConsents((prev) =>
            prev.some((c) => c.request_id === p.request_id) ? prev : [...prev, p],
          );
        });
        const uSettings = await listen<Settings>("settings:updated", (e) => {
          if (e.payload) setSettings(e.payload);
        });
        const list = [
          uSeg,
          uRel,
          uReset,
          uYolo,
          uDnd,
          uSlide,
          uAutoSlides,
          uBrief,
          uAgenda,
          uUser,
          uChat,
          uSummary,
          uPro,
          uChunk,
          uTool,
          uConsent,
          uSettings,
        ];
        if (cancelled) {
          list.forEach((fn) => fn());
        } else {
          unsubs.push(...list);
        }
      } catch {
        // В браузерном preview вне Tauri событий нет
      }
    })();

    return () => {
      cancelled = true;
      unsubs.forEach((fn) => fn());
    };
  }, []);

  const patchSettings = async (patch: Record<string, unknown>) => {
    const updated = await api.patchSettings(patch).catch(() => null);
    if (updated) setSettings(updated);
  };

  const slashSuggestions: SlashSuggestion[] = useMemo(
    () => matchSlashSuggestions(harnessCommands, input),
    [harnessCommands, input],
  );

  useEffect(() => {
    setSlashIdx(0);
  }, [slashSuggestions.length, input]);

  const handleStop = async (discard: boolean) => {
    if (busyStop) return;
    setBusyStop(true);
    try {
      if (!discard) {
        const trimmed = title.trim() || null;
        if (trimmed !== (rec.title ?? null)) {
          await api.setRecordingTitle(trimmed).catch(() => {});
        }
      }
      const finished = await api.stopRecording(discard);
      const snap = await api.getRecordingStatus().catch(() => null);
      if (snap) useRecordingStore.getState().setRecording(snap);
      onStopped(finished.discarded ? null : finished.id);
    } catch (e) {
      setErr(String(e));
    } finally {
      setBusyStop(false);
    }
  };

  const sendMessage = async (rawText: string) => {
    const trimmed = rawText.trim();
    if ((!trimmed && attachments.length === 0) || thinking) return;
    setErr(null);
    setInput("");
    const filesToSend = [...attachments];
    setAttachments([]);

    if (trimmed === "/clear") {
      setClearChatOpen(true);
      return;
    }

    let finalPrompt = trimmed;
    if (trimmed.startsWith("/")) {
      const cmd = trimmed.slice(1).split(/\s+/)[0]?.toLowerCase() ?? "";
      const rest = trimmed.slice(1 + cmd.length).trim();
      if (MEET_PROMPT_EXPANSIONS[cmd]) {
        finalPrompt = rest
          ? `${MEET_PROMPT_EXPANSIONS[cmd]}\nДополнение пользователя: ${rest}`
          : MEET_PROMPT_EXPANSIONS[cmd];
      }
    }

    setPendingUserMsg({
      id: `optimistic-user-${Date.now()}`,
      kind: "user",
      text: trimmed || "Посмотри приложенные файлы в контексте звонка.",
      at: Date.now() / 1000,
      seq: null,
      after_meeting: false,
    });
    setThinking(true);
    setStreamingText("");
    setLiveTools([]);
    chatScroll.scrollToBottom();
    try {
      await api.askLiveAssistant(finalPrompt, filesToSend);
      const fresh = await api.getLiveChat().catch(() => null);
      if (fresh) setChat(fresh);
    } catch (e) {
      setErr(String(e));
    } finally {
      setThinking(false);
      setPendingUserMsg(null);
      setStreamingText("");
      setLiveTools([]);
    }
  };

  const handleClickButton = async (label: string) => {
    if (thinking) return;
    setErr(null);
    setPendingUserMsg({
      id: `optimistic-btn-${Date.now()}`,
      kind: "user",
      text: label,
      at: Date.now() / 1000,
      seq: null,
      after_meeting: false,
    });
    setThinking(true);
    setStreamingText("");
    setLiveTools([]);
    try {
      await api.clickLiveButton(label);
      const fresh = await api.getLiveChat().catch(() => null);
      if (fresh) setChat(fresh);
    } catch (e) {
      setErr(String(e));
    } finally {
      setThinking(false);
      setPendingUserMsg(null);
      setStreamingText("");
      setLiveTools([]);
    }
  };

  const handleReact = async (id: string, kind: "up" | "down" | "explain") => {
    setErr(null);
    if (kind === "explain") {
      setThinking(true);
      setStreamingText("");
    }
    try {
      await api.reactLiveMessage(id, kind);
      const fresh = await api.getLiveChat().catch(() => null);
      if (fresh) setChat(fresh);
    } catch (e) {
      setErr(String(e));
    } finally {
      if (kind === "explain") {
        setThinking(false);
        setStreamingText("");
      }
    }
  };

  const handleToggleDnd = async () => {
    const next = !dnd;
    setDnd(next);
    await api.setLiveDnd(next).catch(() => {});
  };

  const handleRefreshSummary = async () => {
    if (summaryBusy) return;
    setSummaryBusy(true);
    try {
      const st = await api.refreshLiveSummary();
      setLiveSummary(st);
    } catch (e) {
      setErr(String(e));
    } finally {
      setSummaryBusy(false);
    }
  };

  const handlePickAttachment = async () => {
    const path = await api.pickChatAttachment().catch(() => null);
    if (path && !attachments.includes(path)) {
      setAttachments((prev) => [...prev, path]);
    }
  };

  const handleCaptureScreen = async () => {
    if (capturingSlide) return;
    setCapturingSlide(true);
    setErr(null);
    try {
      const res = await api.captureLiveSlide(null);
      setSlides((prev) =>
        prev.some((s) => s.id === res.slide.id) ? prev : [...prev, res.slide],
      );
      if (res.path && !attachments.includes(res.path)) {
        setAttachments((prev) => [...prev, res.path]);
      }
      setRightTab("chat");
      setMobileTab("chat");
      setTimeout(() => inputRef.current?.focus(), 40);
    } catch (e) {
      setErr(String(e));
    } finally {
      setCapturingSlide(false);
    }
  };

  const handleToggleAutoSlides = async () => {
    const next = !autoSlides;
    setAutoSlides(next);
    await api.setLiveAutoSlides(next).catch(() => {});
  };

  const handleSaveAgenda = (items: AgendaItem[]) => {
    setAgenda(items);
    api.setLiveAgenda(items).then(setAgenda).catch(() => {});
  };

  const handleToggleAgenda = (id: string, done: boolean) => {
    setAgenda((prev) => prev.map((it) => (it.id === id ? { ...it, done } : it)));
    api.toggleLiveAgendaItem(id, done).then(setAgenda).catch(() => {});
  };

  const handlePaste = async (e: ClipboardEvent<HTMLTextAreaElement>) => {
    const items = e.clipboardData?.items;
    if (!items) return;
    for (const item of Array.from(items)) {
      if (item.type.startsWith("image/")) {
        e.preventDefault();
        const file = item.getAsFile();
        if (!file) continue;
        const reader = new FileReader();
        reader.onload = async () => {
          const result = typeof reader.result === "string" ? reader.result : "";
          const base64 = result.includes(",") ? result.split(",")[1] : result;
          if (!base64) return;
          const ext = item.type.split("/")[1]?.split(";")[0] || "png";
          const saved = await api.savePastedImage(rec.id, base64, ext).catch(() => null);
          if (saved) setAttachments((prev) => [...prev, saved]);
        };
        reader.readAsDataURL(file);
        return;
      }
    }
  };

  const applySlashSuggestion = (sug: SlashSuggestion) => {
    if (sug.sendOnSelect) {
      sendMessage(sug.completionText).catch(() => {});
    } else {
      setInput(sug.completionText);
      inputRef.current?.focus();
    }
  };

  const handleCopyTranscript = () => {
    if (segments.length === 0) return;
    const text = segments
      .map((s) => `[${formatDuration(s.start)}] ${s.speaker}: ${s.text}`)
      .join("\n");
    navigator.clipboard.writeText(text).catch(() => {});
    setCopiedFeed(true);
    setTimeout(() => setCopiedFeed(false), 1600);
  };

  const handleAskSegment = (seg: LiveSegment) => {
    setRightTab("chat");
    setMobileTab("chat");
    setInput(`По реплике [${formatDuration(seg.start)}] ${seg.speaker} («${seg.text}»): `);
    setTimeout(() => inputRef.current?.focus(), 40);
  };

  const respondConsent = async (requestId: string, allow: boolean) => {
    setConsents((prev) => prev.filter((c) => c.request_id !== requestId));
    await api.respondAssistantConsent(requestId, allow).catch(() => {});
  };

  const transcriptPane = (
    <section className="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden rounded-2xl border border-border/70 bg-surface/65">
      <div className="flex shrink-0 items-center justify-between border-b border-separator/60 px-3.5 py-2.5">
        <div className="flex items-center gap-2">
          <span className="text-xs font-semibold text-foreground">Живая расшифровка</span>
          {segments.length > 0 && (
            <span className="rounded-md bg-surface-secondary px-1.5 py-0.5 font-mono text-[10.5px] tabular-nums text-muted">
              {segments.length}
            </span>
          )}
        </div>
        {segments.length > 0 && (
          <Tooltip>
            <TooltipTrigger asChild>
              <Button
                size="icon-sm"
                variant="ghost"
                aria-label="Скопировать расшифровку"
                onClick={handleCopyTranscript}
                className="h-7 w-7 rounded-lg text-muted hover:text-foreground"
              >
                {copiedFeed ? (
                  <Check className="h-3.5 w-3.5 text-emerald-500" />
                ) : (
                  <Copy className="h-3.5 w-3.5" />
                )}
              </Button>
            </TooltipTrigger>
            <TooltipContent side="bottom">Скопировать живую расшифровку</TooltipContent>
          </Tooltip>
        )}
      </div>

      <div className="relative flex min-h-0 flex-1 flex-col overflow-hidden">
        <div
          ref={feedScroll.containerRef}
          onScroll={feedScroll.onScroll}
          className="min-h-0 flex-1 space-y-1.5 overflow-y-auto px-3 py-3"
        >
        {segments.length === 0 ? (
          <div className="flex h-full flex-col items-center justify-center px-6 text-center">
            <MeetRingMark variant="ring" size={44} recording glow className="mb-3 opacity-85" />
            <div className="text-xs font-medium text-foreground">Слушаю встречу</div>
            <p className="mt-1 max-w-xs text-[11.5px] leading-relaxed text-muted">
              {dnd
                ? "Запись идёт без ассистента и живой расшифровки для экономии батареи. Аудио сохраняется — полная расшифровка запустится после остановки (или включите ассистента сверху)."
                : "Реплики появятся через пару секунд после начала речи. Вы можете обратиться к ассистенту голосом прямо во время встречи («Ассистент, …» или «Мит, …»)."}
            </p>
          </div>
        ) : (
          segments.map((seg) => (
            <div
              key={seg.id}
              className="group rounded-xl border border-transparent px-2.5 py-1.5 transition-colors hover:border-border/50 hover:bg-surface-secondary/45"
            >
              <div className="flex items-center justify-between gap-2">
                <div className="flex items-center gap-1.5">
                  <span
                    className={`rounded-md px-1.5 py-0.5 text-[10.5px] font-medium ${speakerBadgeClass(
                      seg.speaker,
                    )}`}
                  >
                    {seg.speaker}
                  </span>
                  <span className="font-mono text-[10.5px] tabular-nums text-muted">
                    {formatDuration(seg.start)}
                  </span>
                </div>
                <button
                  type="button"
                  onClick={() => handleAskSegment(seg)}
                  className="rounded-md px-1.5 py-0.5 text-[10.5px] font-medium text-accent opacity-0 transition-opacity hover:bg-accent/10 group-hover:opacity-100"
                >
                  Спросить
                </button>
              </div>
              <p className="mt-1 text-[12.5px] leading-relaxed text-foreground/95">
                {seg.text}
              </p>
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
    </section>
  );

  const chatPane = (
    <div className="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden">
      <LiveSummaryBanner
        summary={liveSummary}
        busy={summaryBusy}
        hasSegments={segments.length > 0}
        dnd={dnd}
        storageKey="meet.active.summary.expanded"
        onRefresh={handleRefreshSummary}
      />
      <div className="relative flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden">
        <div
          ref={chatScroll.containerRef}
          onScroll={chatScroll.onScroll}
          className="min-h-0 min-w-0 flex-1 space-y-2.5 overflow-x-hidden overflow-y-auto px-3.5 py-3"
        >
        {chat.length === 0 && !pendingUserMsg && !streamingText && !thinking && (
          <div className="space-y-3 py-4">
            <div className="rounded-xl bg-surface-secondary/45 px-3.5 py-3 text-xs leading-relaxed text-muted">
              {dnd ? (
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <span>
                    Запись идёт без фонового ассистента — ИИ-запросы не отправляются. Вы всё равно
                    можете задать вопрос вручную или включить ассистента.
                  </span>
                  <Button
                    size="sm"
                    variant="secondary"
                    onClick={handleToggleDnd}
                    className="h-7 rounded-lg px-2.5 text-[11px]"
                  >
                    Включить ассистента
                  </Button>
                </div>
              ) : (
                "Ассистент слушает встречу вместе с вами, подсказывает по ходу и отвечает на голосовые обращения («Ассистент, …», «Мит, …») или вопросы в этом чате."
              )}
            </div>
            <div className="flex flex-wrap gap-1.5">
              {QUICK_CHIPS.map((chip) => (
                <button
                  key={chip.label}
                  type="button"
                  onClick={() => sendMessage(chip.prompt)}
                  className="rounded-lg border border-border/70 bg-surface px-2.5 py-1 text-[11.5px] font-medium text-foreground/85 transition-colors hover:border-accent/50 hover:bg-surface-secondary"
                >
                  {chip.label}
                </button>
              ))}
            </div>
          </div>
        )}

        {chat.map((entry) => {
          if (entry.kind === "tool") {
            return <StoredToolEntry key={entry.id} entry={entry} />;
          }
          if (entry.kind === "system") {
            return (
              <div
                key={entry.id}
                className="rounded-xl border border-amber-500/30 bg-amber-500/10 px-3 py-2 text-[11.5px] text-amber-800 dark:text-amber-200"
              >
                {entry.text}
              </div>
            );
          }

          const isUser = entry.kind === "user";
          const via = typeof entry.via === "string" ? entry.via : null;
          const isPinned = Boolean(entry.pin);
          const buttons = Array.isArray(entry.buttons)
            ? entry.buttons.filter((b): b is string => typeof b === "string")
            : [];
          const reaction = typeof entry.reaction === "string" ? entry.reaction : null;

          if (isUser) {
            return (
              <div key={entry.id} className="flex justify-end">
                <div className="max-w-[85%] rounded-2xl rounded-br-md bg-accent/14 px-3 py-2 text-xs text-foreground ring-1 ring-accent/25">
                  {(via === "voice" || via === "voice_button") && (
                    <div className="mb-1 flex items-center gap-1 text-[10px] font-medium text-accent">
                      <Mic className="h-2.5 w-2.5" />
                      {via === "voice_button" ? "Кнопка голосом" : "Голосом"}
                    </div>
                  )}
                  <div className="whitespace-pre-wrap leading-relaxed">{entry.text}</div>
                </div>
              </div>
            );
          }

          return (
            <div
              key={entry.id}
              className={`group rounded-2xl border px-3.5 py-2.5 text-xs ${
                isPinned
                  ? "border-accent/45 bg-accent/[0.06]"
                  : "border-border/65 bg-surface-secondary/35"
              }`}
            >
              {isPinned && (
                <div className="mb-1 flex items-center gap-1 text-[10.5px] font-medium text-accent">
                  <Pin className="h-3 w-3" />
                  Важный вопрос к вам
                </div>
              )}
              <MarkdownView content={entry.text ?? ""} className="text-xs leading-relaxed" />

              {buttons.length > 0 && (
                <div className="mt-2 flex flex-wrap gap-1.5">
                  {buttons.map((btn) => (
                    <Button
                      key={btn}
                      size="sm"
                      variant="secondary"
                      disabled={thinking}
                      onClick={() => handleClickButton(btn)}
                      className="h-7 rounded-lg px-2.5 text-[11.5px]"
                    >
                      {btn}
                    </Button>
                  ))}
                </div>
              )}

              <div className="mt-1.5 flex items-center justify-end gap-1 opacity-0 transition-opacity group-hover:opacity-100">
                <button
                  type="button"
                  onClick={() => handleReact(entry.id, "up")}
                  aria-label="Полезно"
                  className={`rounded-md p-1 transition-colors hover:bg-surface ${
                    reaction === "up" ? "text-emerald-500 opacity-100" : "text-muted"
                  }`}
                >
                  <ThumbsUp className="h-3 w-3" />
                </button>
                <button
                  type="button"
                  onClick={() => handleReact(entry.id, "down")}
                  aria-label="Не по теме"
                  className={`rounded-md p-1 transition-colors hover:bg-surface ${
                    reaction === "down" ? "text-rose-500 opacity-100" : "text-muted"
                  }`}
                >
                  <ThumbsDown className="h-3 w-3" />
                </button>
                <button
                  type="button"
                  onClick={() => handleReact(entry.id, "explain")}
                  aria-label="Поясни"
                  className={`rounded-md p-1 transition-colors hover:bg-surface ${
                    reaction === "explain" ? "text-accent opacity-100" : "text-muted"
                  }`}
                >
                  <HelpCircle className="h-3 w-3" />
                </button>
                <button
                  type="button"
                  onClick={() => {
                    navigator.clipboard.writeText(entry.text ?? "").catch(() => {});
                    setCopiedMsgId(entry.id);
                    setTimeout(() => setCopiedMsgId(null), 1400);
                  }}
                  aria-label="Скопировать ответ"
                  className="rounded-md p-1 text-muted transition-colors hover:bg-surface hover:text-foreground"
                >
                  {copiedMsgId === entry.id ? (
                    <Check className="h-3 w-3 text-emerald-500" />
                  ) : (
                    <Copy className="h-3 w-3" />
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
              <div className="max-w-[85%] rounded-2xl bg-accent px-3.5 py-2 text-xs leading-relaxed text-accent-foreground">
                <p className="whitespace-pre-wrap">{pendingUserMsg.text}</p>
              </div>
            </div>
          )}

        {liveTools.length > 0 && <LiveToolsList tools={liveTools} />}

        {consents.map((c) => (
          <ConsentCard
            key={c.request_id}
            request={c}
            onRespond={(reqId, allow) => respondConsent(reqId, allow)}
          />
        ))}

        {streamingText && (
          <div className="rounded-2xl border border-accent/30 bg-surface-secondary/45 px-3.5 py-2.5 text-xs">
            <MarkdownView content={streamingText} className="text-xs leading-relaxed" />
          </div>
        )}

        {(thinking || proactiveThinking) && !streamingText && (
          <div className="flex items-center gap-2 px-1 text-[11.5px] text-muted">
            <Spinner size="sm" />
            <span>{thinking ? "Готовлю ответ…" : "Анализирую реплики…"}</span>
          </div>
        )}

        {err && (
          <div className="rounded-xl border border-danger/35 bg-danger/10 px-3 py-2 text-[11.5px] text-danger">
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

      {/* Ввод сообщения с / командами и вложениями */}
      <div className="relative shrink-0 border-t border-separator/60 bg-surface/75 p-2.5">
        {slashSuggestions.length > 0 && (
          <div className="absolute inset-x-2.5 bottom-full mb-1.5 max-h-52 overflow-y-auto rounded-xl border border-border/80 bg-surface p-1 shadow-xl">
            {slashSuggestions.map((sug, i) => (
              <button
                key={sug.key}
                type="button"
                onMouseDown={(e) => {
                  e.preventDefault();
                  applySlashSuggestion(sug);
                }}
                className={`flex w-full items-center justify-between gap-2 rounded-lg px-2.5 py-1.5 text-left text-xs transition-colors ${
                  i === slashIdx
                    ? "bg-accent/15 text-foreground"
                    : "text-muted hover:bg-surface-secondary hover:text-foreground"
                }`}
              >
                <div className="min-w-0">
                  <span className="font-mono font-medium text-foreground">{sug.name}</span>
                  {sug.hint && (
                    <span className="ml-1.5 text-[11px] text-muted">{sug.hint}</span>
                  )}
                  <div className="truncate text-[11px] text-muted">{sug.description}</div>
                </div>
                {sug.tag && (
                  <span className="shrink-0 rounded-md bg-surface-secondary px-1.5 py-0.5 text-[10px] text-muted">
                    {sug.tag}
                  </span>
                )}
              </button>
            ))}
          </div>
        )}

        {attachments.length > 0 && (
          <div className="mb-1.5 flex flex-wrap gap-1.5">
            {attachments.map((p) => (
              <span
                key={p}
                className="inline-flex items-center gap-1 rounded-lg bg-surface-secondary px-2 py-0.5 text-[11px] text-foreground"
              >
                <span className="max-w-[160px] truncate">{fileBasename(p)}</span>
                <button
                  type="button"
                  onClick={() => setAttachments((prev) => prev.filter((x) => x !== p))}
                  aria-label="Убрать вложение"
                  className="text-muted hover:text-danger"
                >
                  <X className="h-3 w-3" />
                </button>
              </span>
            ))}
          </div>
        )}

        <div className="flex items-end gap-1.5 rounded-xl border border-border/70 bg-surface px-2.5 py-1.5 focus-within:border-accent/60 focus-within:ring-2 focus-within:ring-accent/20">
          <Tooltip>
            <TooltipTrigger asChild>
              <button
                type="button"
                onClick={handlePickAttachment}
                aria-label="Прикрепить файл"
                className="mb-0.5 shrink-0 rounded-lg p-1 text-muted transition-colors hover:bg-surface-secondary hover:text-foreground"
              >
                <Paperclip className="h-3.5 w-3.5" />
              </button>
            </TooltipTrigger>
            <TooltipContent side="top">Прикрепить файл или вставьте скриншот</TooltipContent>
          </Tooltip>

          <Tooltip>
            <TooltipTrigger asChild>
              <button
                type="button"
                disabled={capturingSlide}
                onClick={handleCaptureScreen}
                aria-label="Снять экран для ассистента"
                className="mb-0.5 shrink-0 rounded-lg p-1 text-muted transition-colors hover:bg-surface-secondary hover:text-accent disabled:opacity-50"
              >
                <Camera className={`h-3.5 w-3.5 ${capturingSlide ? "animate-pulse text-accent" : ""}`} />
              </button>
            </TooltipTrigger>
            <TooltipContent side="top">
              Снять экран и прикрепить к вопросу ассистенту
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
                  setSlashIdx((i) => (i - 1 + slashSuggestions.length) % slashSuggestions.length);
                  return;
                }
                if (e.key === "Tab" || (e.key === "Enter" && !e.shiftKey)) {
                  e.preventDefault();
                  applySlashSuggestion(slashSuggestions[slashIdx] ?? slashSuggestions[0]);
                  return;
                }
              }
              if (e.key === "Enter" && !e.shiftKey) {
                e.preventDefault();
                sendMessage(input).catch(() => {});
              }
            }}
            placeholder="Спросите ассистента или введите / для команд…"
            className="max-h-28 min-h-[26px] flex-1 resize-none bg-transparent py-0.5 text-xs text-foreground outline-none placeholder:text-muted"
          />

          <Button
            size="icon-sm"
            disabled={thinking || (!input.trim() && attachments.length === 0)}
            onClick={() => sendMessage(input)}
            aria-label="Отправить сообщение"
            className="h-7 w-7 shrink-0 rounded-lg"
          >
            <Send className="h-3.5 w-3.5" />
          </Button>
        </div>
      </div>
    </div>
  );

  const assistantCard = (
    <section className="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden rounded-2xl border border-border/70 bg-surface/65">
      <div className="flex shrink-0 items-center justify-between gap-2 border-b border-separator/60 px-3 py-2">
        <div className="inline-flex rounded-lg bg-surface-secondary/75 p-0.5 text-xs">
          <button
            type="button"
            onClick={() => setRightTab("chat")}
            className={`rounded-md px-2.5 py-1 text-[11.5px] font-medium transition-colors ${
              rightTab === "chat"
                ? "bg-surface text-foreground shadow-2xs"
                : "text-muted hover:text-foreground"
            }`}
          >
            Чат
          </button>
          <button
            type="button"
            onClick={() => setRightTab("agenda")}
            className={`inline-flex items-center gap-1 rounded-md px-2.5 py-1 text-[11.5px] font-medium transition-colors ${
              rightTab === "agenda"
                ? "bg-surface text-foreground shadow-2xs"
                : "text-muted hover:text-foreground"
            }`}
          >
            <span>Повестка</span>
            {agenda.length > 0 && (
              <span className="rounded bg-accent/15 px-1 font-mono text-[10px] tabular-nums text-accent">
                {agenda.filter((a) => a.done).length}/{agenda.length}
              </span>
            )}
          </button>
        </div>

        <div className="flex flex-wrap items-center gap-1.5">
          {settings && (
            <div
              role="group"
              aria-label="Частота ответов ассистента"
              className="inline-flex rounded-lg bg-surface-secondary/75 p-0.5 text-[10.5px]"
            >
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
                  className={`rounded-md px-2 py-0.5 font-medium transition-colors ${
                    settings.assist.frequency === id
                      ? "bg-accent text-accent-foreground shadow-2xs"
                      : "text-muted hover:text-foreground"
                  }`}
                >
                  {label}
                </button>
              ))}
            </div>
          )}

          {settings && !yolo && settings.assist.autonomy === "readonly" && (
            <span className="rounded-md border border-amber-500/35 bg-amber-500/12 px-1.5 py-0.5 text-[10.5px] font-medium text-amber-700 dark:text-amber-300">
              Чтение
            </span>
          )}

          {settings && (
            <Tooltip>
              <TooltipTrigger asChild>
                <Button
                  size="icon-sm"
                  variant={prefsOpen ? "secondary" : "ghost"}
                  aria-label="Параметры сессии: профиль и права"
                  onClick={() => setPrefsOpen((v) => !v)}
                  className="h-7 w-7 rounded-lg text-muted hover:text-foreground"
                >
                  <SlidersHorizontal className="h-3.5 w-3.5" />
                </Button>
              </TooltipTrigger>
              <TooltipContent side="bottom">Профиль и права ассистента</TooltipContent>
            </Tooltip>
          )}

          <Tooltip>
            <TooltipTrigger asChild>
              <Button
                size="sm"
                variant={yolo ? "destructive" : "ghost"}
                onClick={() => {
                  if (yolo) {
                    api.setLiveYolo(false).then(setYolo).catch(() => {});
                  } else {
                    setYoloConfirmOpen(true);
                  }
                }}
                className={`h-7 gap-1 rounded-lg px-2 text-[11px] font-medium ${
                  yolo
                    ? "bg-rose-500/18 text-rose-600 ring-1 ring-rose-500/40 hover:bg-rose-500/25 dark:text-rose-300"
                    : "text-muted hover:text-foreground"
                }`}
              >
                <Zap className={`h-3.5 w-3.5 ${yolo ? "fill-current" : ""}`} />
                <span>YOLO</span>
              </Button>
            </TooltipTrigger>
            <TooltipContent side="bottom" className="max-w-xs">
              {yolo
                ? "Режим YOLO включён до конца встречи: правка файлов и команды по вашим просьбам без подтверждения. Нажмите, чтобы выключить."
                : "Включить режим YOLO до конца встречи (правка файлов и прототипов без карточек подтверждения)"}
            </TooltipContent>
          </Tooltip>

          <Tooltip>
            <TooltipTrigger asChild>
              <Button
                size="sm"
                variant={dnd ? "secondary" : "ghost"}
                onClick={handleToggleDnd}
                className="h-7 gap-1 rounded-lg px-2 text-[11px]"
              >
                {dnd ? (
                  <BellOff className="h-3.5 w-3.5 text-amber-500" />
                ) : (
                  <Bell className="h-3.5 w-3.5 text-muted" />
                )}
                <span className="hidden sm:inline">{dnd ? "Тишина" : "Подсказки"}</span>
              </Button>
            </TooltipTrigger>
            <TooltipContent side="bottom">
              {dnd
                ? "Ассистент молчит во время встречи (нажмите, чтобы включить)"
                : "Выключить автоподсказки ассистента на этой встрече"}
            </TooltipContent>
          </Tooltip>

          {chat.length > 0 && (
            <Tooltip>
              <TooltipTrigger asChild>
                <Button
                  size="icon-sm"
                  variant="ghost"
                  aria-label="Очистить живой чат"
                  onClick={() => setClearChatOpen(true)}
                  className="h-7 w-7 rounded-lg text-muted hover:text-foreground"
                >
                  <Trash2 className="h-3.5 w-3.5" />
                </Button>
              </TooltipTrigger>
              <TooltipContent side="bottom">Очистить чат этой встречи</TooltipContent>
            </Tooltip>
          )}
        </div>
      </div>

      {prefsOpen && settings && (
        <div className="flex flex-wrap items-center justify-between gap-2 border-b border-separator/60 bg-surface-secondary/50 px-3 py-2 text-xs">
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
                className={`rounded-md px-2 py-0.5 text-[11px] font-medium transition-colors ${
                  settings.assist.profile === id
                    ? "bg-accent text-accent-foreground"
                    : "bg-surface text-muted hover:text-foreground"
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
                className={`rounded-md px-2 py-0.5 text-[11px] font-medium transition-colors ${
                  settings.assist.autonomy === id
                    ? "bg-accent text-accent-foreground"
                    : "bg-surface text-muted hover:text-foreground"
                }`}
              >
                {label}
              </button>
            ))}
          </div>
        </div>
      )}

      {rightTab === "chat" ? (
        chatPane
      ) : (
        <LiveAgendaPanel
          items={agenda}
          onSaveItems={handleSaveAgenda}
          onToggleItem={handleToggleAgenda}
        />
      )}
    </section>
  );

  return (
    <div className="flex h-full min-w-0 flex-1 flex-col overflow-hidden bg-background">
      {/* Стеклянная шапка текущей записи */}
      <header className="meet-glass-panel shrink-0 border-b border-border/70 px-5 py-3.5">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="flex min-w-0 flex-1 items-center gap-3">
            <MeetRingMark variant="ring" size={34} recording glow alt="Идёт запись" />
            <div className="min-w-0 flex-1">
              <input
                value={title}
                onChange={(e) => setTitle(e.target.value)}
                onBlur={() => api.setRecordingTitle(title.trim() || null)}
                onKeyDown={(e) => {
                  if (e.key === "Enter") (e.currentTarget as HTMLInputElement).blur();
                }}
                aria-label="Название текущей встречи"
                placeholder={
                  rec.call_app ? `Звонок (${rec.call_app})` : "Текущая встреча — введите название…"
                }
                className="w-full max-w-md rounded-lg bg-transparent px-1.5 py-0.5 text-[15px] font-semibold tracking-tight text-foreground outline-none transition-colors hover:bg-surface/70 focus:bg-surface focus:ring-2 focus:ring-accent/45"
              />
              <div className="mt-1 flex flex-wrap items-center gap-3 px-1.5 text-[11.5px] text-muted">
                <span className="inline-flex items-center gap-1.5 font-mono font-semibold tabular-nums text-rose-600 dark:text-rose-400">
                  <span className="h-1.5 w-1.5 animate-pulse rounded-full bg-rose-500" />
                  <RecordingElapsed />
                </span>

                <LiveTrackMeter
                  kind="mic"
                  icon={<Mic className="h-3 w-3" />}
                  label="Вы"
                  ok={rec.mic_ok}
                  barWidthClass="w-14"
                />
                <LiveTrackMeter
                  kind="sys"
                  icon={<Volume2 className="h-3 w-3" />}
                  label="Собеседники"
                  ok={rec.sys_ok}
                  barWidthClass="w-14"
                />

                {dnd && (
                  <div className="flex items-center gap-1.5">
                    <span className="inline-flex items-center gap-1 rounded-full bg-surface px-2 py-0.5 text-[11px] font-medium text-muted ring-1 ring-border/60">
                      <BellOff className="h-3 w-3" />
                      Без ассистента
                    </span>
                    <Button
                      size="sm"
                      variant="secondary"
                      onClick={handleToggleDnd}
                      className="h-6 rounded-lg px-2 text-[11px]"
                    >
                      Включить
                    </Button>
                  </div>
                )}

                {rec.auto_started && rec.call_app && (
                  <span className="rounded-full bg-surface px-2 py-0.5 text-[11px] text-muted ring-1 ring-border/50">
                    Автозапись: {rec.call_app}
                  </span>
                )}

                {rec.temporary && (
                  <div className="flex items-center gap-1.5">
                    <span className="rounded-full bg-amber-500/15 px-2 py-0.5 text-[11px] font-medium text-amber-700 dark:text-amber-300">
                      Временная
                    </span>
                    <Button
                      size="sm"
                      variant="secondary"
                      disabled={busyStop}
                      onClick={async () => {
                        const snap = await api.keepTemporaryRecording().catch(() => null);
                        if (snap) useRecordingStore.getState().setRecording(snap);
                      }}
                      className="h-6 gap-1 rounded-lg px-2 text-[11px]"
                    >
                      <BookmarkCheck className="h-3 w-3 text-emerald-500" />
                      Сохранить в библиотеку
                    </Button>
                  </div>
                )}
              </div>
            </div>
          </div>

          <div className="flex shrink-0 items-center gap-2">
            <Tooltip>
              <TooltipTrigger asChild>
                <Button
                  size="sm"
                  variant={autoSlides ? "secondary" : "ghost"}
                  onClick={handleToggleAutoSlides}
                  className={`h-8 gap-1.5 rounded-xl px-2.5 text-xs ${
                    autoSlides
                      ? "border border-accent/35 bg-accent/12 text-accent hover:bg-accent/20"
                      : "text-muted hover:text-foreground"
                  }`}
                >
                  <Monitor className="h-3.5 w-3.5" />
                  <span className="hidden xl:inline">Автослайды</span>
                </Button>
              </TooltipTrigger>
              <TooltipContent side="bottom" className="max-w-xs">
                {autoSlides
                  ? "Автозахват слайдов включён: Meet сохраняет экран при заметном изменении картинки"
                  : "Включить автозахват слайдов экрана (сохраняет кадры при смене слайдов)"}
              </TooltipContent>
            </Tooltip>

            <Tooltip>
              <TooltipTrigger asChild>
                <Button
                  size="sm"
                  variant="secondary"
                  onClick={() => api.openLiveHud().catch(() => {})}
                  className="h-8 gap-1.5 rounded-xl px-3 text-xs"
                >
                  <Sparkles className="h-3.5 w-3.5 text-accent" />
                  <span>Плавающий HUD</span>
                  <ExternalLink className="h-3 w-3 text-muted" />
                </Button>
              </TooltipTrigger>
              <TooltipContent side="bottom">
                Открыть компактное окно живого ассистента поверх звонка
              </TooltipContent>
            </Tooltip>

            <Button
              size="sm"
              variant="destructive"
              disabled={busyStop}
              onClick={() => {
                if (rec.temporary) setStopTempOpen(true);
                else handleStop(false);
              }}
              className="h-8 gap-1.5 rounded-xl px-3.5 text-xs font-medium"
            >
              <Square className="h-3 w-3 fill-current" />
              Остановить
            </Button>

            <Tooltip>
              <TooltipTrigger asChild>
                <Button
                  size="icon-sm"
                  variant="ghost"
                  disabled={busyStop}
                  aria-label="Удалить без сохранения"
                  onClick={() => setDiscardOpen(true)}
                  className="h-8 w-8 rounded-xl text-muted hover:text-rose-500"
                >
                  <Trash2 className="h-4 w-4" />
                </Button>
              </TooltipTrigger>
              <TooltipContent side="bottom">
                Остановить и удалить запись без сохранения
              </TooltipContent>
            </Tooltip>
          </div>
        </div>

        {/* Предупреждения дорожек */}
        {rec.warnings.length > 0 && (
          <div className="mt-2.5 flex items-center gap-2 rounded-xl bg-amber-500/12 px-3 py-1.5 text-[11.5px] text-amber-800 dark:text-amber-200">
            <AlertTriangle className="h-3.5 w-3.5 shrink-0" />
            <span>{rec.warnings.join(". ")}</span>
          </div>
        )}

        {/* Баннер автозавершения по тишине (изолированный 1 Гц компонент) */}
        <AutoStopSilenceBanner autoStopMinutes={autoStopMinutes} />
        {/* Брифинг по голосу и лента слайдов */}
        {(briefings.length > 0 || slides.length > 0) && (
          <div className="mt-2.5 space-y-2">
            {briefings.length > 0 && (
              <LiveBriefingStrip
                briefings={briefings}
                onAskAboutSpeaker={(prompt) => {
                  setRightTab("chat");
                  setMobileTab("chat");
                  sendMessage(prompt).catch(() => {});
                }}
              />
            )}
            {slides.length > 0 && (
              <SlidesStrip
                slides={slides}
                recordingId="live"
                mediaPort={mediaPort}
                mediaToken={mediaToken}
                compact
                onAskAboutSlide={(slide) => {
                  setRightTab("chat");
                  setMobileTab("chat");
                  if (rec.folder) {
                    const sep = rec.folder.includes("\\") ? "\\" : "/";
                    const slidePath = `${rec.folder}${sep}slides${sep}${slide.filename}`;
                    setAttachments((prev) =>
                      prev.includes(slidePath) ? prev : [...prev, slidePath],
                    );
                  }
                  setInput(
                    `Посмотри на приложенный слайд (${formatDuration(slide.at_s)}) и поясни главное: `,
                  );
                  setTimeout(() => inputRef.current?.focus(), 40);
                }}
              />
            )}
          </div>
        )}
      </header>

      {/* Переключатель вкладок на узких окнах */}
      <div className="flex shrink-0 items-center gap-1 border-b border-separator/50 px-4 py-2 lg:hidden">
        {(
          [
            ["transcript", `Расшифровка (${segments.length})`],
            ["chat", "Ассистент"],
            [
              "agenda",
              agenda.length > 0
                ? `Повестка (${agenda.filter((a) => a.done).length}/${agenda.length})`
                : "Повестка",
            ],
          ] as const
        ).map(([id, label]) => (
          <button
            key={id}
            type="button"
            onClick={() => setMobileTab(id)}
            className={`rounded-lg px-2.5 py-1 text-xs font-medium transition-colors ${
              mobileTab === id
                ? "bg-accent text-accent-foreground"
                : "bg-surface-secondary/70 text-muted hover:text-foreground"
            }`}
          >
            {label}
          </button>
        ))}
      </div>

      {/* Рабочая область: на широких экранах две колонки, на узких одна — в DOM всегда ровно один экземпляр лент */}
      {isDesktop ? (
        <div className="grid min-h-0 flex-1 grid-cols-[minmax(280px,44%)_1fr] gap-3 overflow-hidden p-4">
          {transcriptPane}
          {assistantCard}
        </div>
      ) : (
        <div className="flex min-h-0 flex-1 flex-col overflow-hidden p-3">
          {mobileTab === "transcript" && transcriptPane}
          {mobileTab === "chat" && (
            <section className="flex min-h-0 flex-1 flex-col overflow-hidden rounded-2xl border border-border/70 bg-surface/65">
              {chatPane}
            </section>
          )}
          {mobileTab === "agenda" && (
            <section className="flex min-h-0 flex-1 flex-col overflow-hidden rounded-2xl border border-border/70 bg-surface/65">
              <LiveAgendaPanel
                items={agenda}
                onSaveItems={handleSaveAgenda}
                onToggleItem={handleToggleAgenda}
              />
            </section>
          )}
        </div>
      )}

      <ConfirmDialog
        open={discardOpen}
        onOpenChange={setDiscardOpen}
        title="Остановить запись без сохранения?"
        description="Текущая запись остановится и удалится без сохранения."
        confirmLabel="Удалить запись"
        destructive
        pending={busyStop}
        onConfirm={() => handleStop(true)}
      />

      <ConfirmDialog
        open={clearChatOpen}
        onOpenChange={setClearChatOpen}
        title="Очистить живой чат?"
        description="История сообщений ассистента в этой встрече будет удалена."
        confirmLabel="Очистить"
        destructive
        onConfirm={async () => {
          setClearChatOpen(false);
          await api.clearLiveChat().catch(() => {});
          setChat([]);
        }}
      />

      <ConfirmDialog
        open={stopTempOpen}
        onOpenChange={setStopTempOpen}
        title="Завершить временную встречу?"
        description="Временная встреча не сохраняется в библиотеке. Вы можете удалить её или сначала нажать «Сохранить в библиотеку»."
        confirmLabel="Завершить без сохранения"
        destructive
        pending={busyStop}
        onConfirm={() => {
          setStopTempOpen(false);
          handleStop(false);
        }}
      />

      <ConfirmDialog
        open={yoloConfirmOpen}
        onOpenChange={setYoloConfirmOpen}
        title="Включить YOLO до конца встречи?"
        description="По вашим просьбам в чате или голосом ассистент сможет редактировать файлы, править прототипы, запускать команды и использовать MCP без карточек подтверждения. Чужие реплики и закрытые папки останутся под защитой. После окончания встречи режим выключится автоматически."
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
