import { useEffect, useMemo, useRef, useState, type ClipboardEvent } from "react";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { listen } from "@tauri-apps/api/event";
import { ArrowUp, Check, Copy, FileText, Paperclip, Quote, Trash2, X } from "lucide-react";
import { ConsentCard, LiveToolsList, StoredToolEntry } from "../../components/ChatToolBlocks";
import { MarkdownView } from "../../components/MarkdownView";
import { ScrollToBottomButton } from "../../components/ScrollToBottomButton";
import { useAutoScroll } from "../../hooks/useAutoScroll";
import { Button } from "../../components/ui/button";
import { ConfirmDialog } from "../../components/ui/confirm-dialog";
import { Spinner } from "../../components/ui/spinner";
import { Tooltip, TooltipContent, TooltipTrigger } from "../../components/ui/tooltip";
import { api } from "../../lib/ipc";
import {
  FALLBACK_MEET_COMMANDS,
  MEET_PROMPT_EXPANSIONS,
  matchSlashSuggestions,
  type SlashSuggestion,
} from "../../lib/slash";
import { useUiStore } from "../../lib/store";
import type {
  ChatEntry,
  ConsentRequestPayload,
  HarnessCommand,
  LiveToolCall,
  ToolEventPayload,
} from "../../lib/types";

interface Props {
  recordingId: string;
  chat: ChatEntry[];
  quote: string | null;
  onClearQuote: () => void;
}

const QUICK_PROMPTS = [
  "Выпиши главные решения и договорённости",
  "Составь список задач с ответственными и сроками",
  "Подготовь короткое письмо коллегам по итогам встречи",
  "Какие риски и открытые вопросы остались без ответа?",
];

function fileBasename(p: string): string {
  const parts = p.split(/[\\/]/);
  return parts[parts.length - 1] || p;
}

export function AssistantTab({ recordingId, chat, quote, onClearQuote }: Props) {
  const qc = useQueryClient();
  const showToast = useUiStore((s) => s.showToast);
  const pendingAssistantPrompt = useUiStore((s) => s.pendingAssistantPrompt);
  const setPendingAssistantPrompt = useUiStore((s) => s.setPendingAssistantPrompt);
  const [input, setInput] = useState("");
  const [attachments, setAttachments] = useState<string[]>([]);
  const [harnessCommands, setHarnessCommands] = useState<HarnessCommand[]>(FALLBACK_MEET_COMMANDS);
  const [harnessProvider, setHarnessProvider] = useState<string>("");
  const [slashIdx, setSlashIdx] = useState(0);
  const inputRef = useRef<HTMLTextAreaElement>(null);
  const [errorText, setErrorText] = useState<string | null>(null);
  const [clearConfirmOpen, setClearConfirmOpen] = useState(false);
  const [copiedId, setCopiedId] = useState<string | null>(null);
  const [pendingMsg, setPendingMsg] = useState<{
    text: string;
    quote: string | null;
    attachments: string[];
  } | null>(null);
  const [streamingText, setStreamingText] = useState("");
  const [liveTools, setLiveTools] = useState<LiveToolCall[]>([]);
  const [consents, setConsents] = useState<ConsentRequestPayload[]>([]);

  const visibleMessages = chat.filter(
    (m) => m.kind === "tool" || (m.text && m.text.trim().length > 0),
  );

  useEffect(() => {
    if (!pendingAssistantPrompt) return;
    setInput(pendingAssistantPrompt);
    setPendingAssistantPrompt(null);
    requestAnimationFrame(() => inputRef.current?.focus());
  }, [pendingAssistantPrompt, setPendingAssistantPrompt]);

  useEffect(() => {
    let cancelled = false;
    api
      .listHarnessCommands(recordingId)
      .then((res) => {
        if (cancelled) return;
        if (res?.commands?.length) setHarnessCommands(res.commands);
        if (res?.provider) setHarnessProvider(res.provider);
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [recordingId]);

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
      setClearConfirmOpen(true);
      return;
    }
    if (item.sendOnSelect) {
      send(item.completionText);
    } else {
      setInput(item.completionText);
      requestAnimationFrame(() => inputRef.current?.focus());
    }
  };

  // Живой стриминг ответа, событий инструментов и запросов подтверждения
  useEffect(() => {
    const unsubs: (() => void)[] = [];
    let cancelled = false;
    (async () => {
      try {
        const uChunk = await listen<{ recording_id: string; delta: string }>(
          "assistant:chunk",
          (ev) => {
            if (ev.payload?.recording_id !== recordingId) return;
            if (!ev.payload?.delta) return;
            setStreamingText((prev) => prev + ev.payload.delta);
          },
        );
        const uTool = await listen<ToolEventPayload>("assistant:tool", (ev) => {
          const p = ev.payload;
          if (!p || p.recording_id !== recordingId) return;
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
        const uConsent = await listen<ConsentRequestPayload>(
          "assistant:consent_request",
          (ev) => {
            const p = ev.payload;
            if (!p || p.recording_id !== recordingId) return;
            setConsents((prev) =>
              prev.some((c) => c.request_id === p.request_id) ? prev : [...prev, p],
            );
          },
        );
        if (cancelled) {
          uChunk();
          uTool();
          uConsent();
        } else {
          unsubs.push(uChunk, uTool, uConsent);
        }
      } catch {
        // вне Tauri
      }
    })();
    return () => {
      cancelled = true;
      unsubs.forEach((f) => f());
    };
  }, [recordingId]);

  const askMut = useMutation({
    mutationFn: (payload: {
      message: string;
      quote: string | null;
      attachments: string[];
    }) =>
      api.askAssistant(
        recordingId,
        payload.message,
        payload.quote,
        payload.attachments,
      ),
    onSuccess: async () => {
      setErrorText(null);
      await qc.invalidateQueries({ queryKey: ["recording-detail", recordingId] });
      qc.invalidateQueries({ queryKey: ["recordings"] });
      setPendingMsg(null);
      setStreamingText("");
      setLiveTools([]);
      setConsents([]);
    },
    onError: (err, vars) => {
      setPendingMsg(null);
      setStreamingText("");
      setLiveTools([]);
      setConsents([]);
      setInput((cur) => (cur.trim() ? cur : vars.message));
      if (vars.attachments.length > 0) {
        setAttachments((cur) => (cur.length > 0 ? cur : vars.attachments));
      }
      setErrorText(String(err));
    },
  });

  const clearMut = useMutation({
    mutationFn: () => api.clearAssistantChat(recordingId),
    onSuccess: () => {
      qc.invalidateQueries({ queryKey: ["recording-detail", recordingId] });
      qc.invalidateQueries({ queryKey: ["recordings"] });
      showToast("История чата очищена", "success");
    },
    onError: (err) => {
      setErrorText(String(err));
    },
  });

  useEffect(() => {
    setPendingMsg(null);
    setStreamingText("");
    setLiveTools([]);
    setConsents([]);
    setAttachments([]);
    setErrorText(null);
  }, [recordingId]);

  const chatScroll = useAutoScroll<HTMLDivElement>(
    [
      visibleMessages.length,
      pendingMsg,
      streamingText,
      liveTools.length,
      consents.length,
      askMut.isPending,
      recordingId,
    ],
    {
      instant: Boolean(streamingText),
      count: visibleMessages.length + (pendingMsg ? 1 : 0),
    },
  );

  const handleConsent = (requestId: string, allow: boolean) => {
    setConsents((prev) => prev.filter((c) => c.request_id !== requestId));
    api.respondAssistantConsent(requestId, allow).catch(() => {});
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
            const saved = await api.savePastedImage(recordingId, reader.result, ext);
            setAttachments((prev) => (prev.includes(saved) ? prev : [...prev, saved]));
            showToast("Скриншот прикреплён к сообщению", "success");
          } catch (err) {
            setErrorText(String(err));
          }
        };
        reader.readAsDataURL(blob);
        break;
      }
    }
  };

  const send = (textOverride?: string) => {
    const raw = (textOverride ?? input).trim();
    const activeAttachments = textOverride ? [] : attachments;
    if ((!raw && activeAttachments.length === 0) || askMut.isPending) return;
    const lower = raw.toLowerCase();
    if (lower === "/clear") {
      setInput("");
      setClearConfirmOpen(true);
      return;
    }
    const expanded = lower.startsWith("/")
      ? MEET_PROMPT_EXPANSIONS[lower.slice(1)]
      : undefined;
    const messageText = expanded ?? (raw || "Разбери приложенные файлы в контексте встречи.");
    const activeQuote = quote;
    setErrorText(null);
    setInput("");
    if (!textOverride) setAttachments([]);
    onClearQuote();
    setStreamingText("");
    setLiveTools([]);
    chatScroll.scrollToBottom();
    setConsents([]);
    setPendingMsg({ text: messageText, quote: activeQuote, attachments: activeAttachments });
    askMut.mutate({
      message: messageText,
      quote: activeQuote,
      attachments: activeAttachments,
    });
  };

  const copyReply = (id: string, text: string) => {
    navigator.clipboard?.writeText(text).catch(() => {});
    setCopiedId(id);
    setTimeout(() => {
      setCopiedId((cur) => (cur === id ? null : cur));
    }, 1400);
  };

  return (
    <div className="flex min-h-0 flex-1 flex-col bg-background">
      <div className="relative flex min-h-0 flex-1 flex-col overflow-hidden">
        <div
          ref={chatScroll.containerRef}
          onScroll={chatScroll.onScroll}
          className="flex-1 overflow-y-auto px-6 py-6"
        >
        <div className="mx-auto flex max-w-[700px] flex-col gap-5 pb-4">
          {visibleMessages.length === 0 && !askMut.isPending && (
            <div className="py-12">
              <div className="space-y-1.5 text-center">
                <h3 className="text-[15px] font-semibold tracking-tight text-foreground">
                  Вопросы по встрече
                </h3>
                <p className="text-xs text-muted">
                  Ассистент знает всю расшифровку и итоги — спросите что угодно или выберите подсказку
                </p>
              </div>

              <div className="mt-6 grid grid-cols-1 gap-2 sm:grid-cols-2">
                {QUICK_PROMPTS.map((prompt, idx) => (
                  <button
                    key={prompt}
                    type="button"
                    style={{ animationDelay: `${idx * 45}ms` }}
                    onClick={() => send(prompt)}
                    className="meet-stagger rounded-xl border border-border/65 bg-surface px-3.5 py-2.5 text-left text-xs leading-snug text-foreground/85 shadow-2xs transition-all duration-150 hover:-translate-y-0.5 hover:border-border hover:bg-surface-secondary/60 hover:text-foreground active:scale-[0.985]"
                  >
                    {prompt}
                  </button>
                ))}
              </div>
            </div>
          )}

          {visibleMessages.map((m) => {
            if (m.kind === "tool") {
              return <StoredToolEntry key={m.id} entry={m} />;
            }
            const isUser = m.kind === "user";
            const msgQuote =
              typeof (m as unknown as Record<string, unknown>).quote === "string"
                ? ((m as unknown as Record<string, unknown>).quote as string)
                : null;
            const rawAtts = (m as unknown as Record<string, unknown>).attachments;
            const msgAttachments = Array.isArray(rawAtts)
              ? rawAtts.filter((x): x is string => typeof x === "string" && x.length > 0)
              : [];
            const provider =
              typeof (m as unknown as Record<string, unknown>).provider === "string"
                ? ((m as unknown as Record<string, unknown>).provider as string)
                : null;

            if (isUser) {
              return (
                <div key={m.id} className="meet-msg-in flex justify-end">
                  <div className="max-w-[82%] space-y-1.5 rounded-2xl border border-border/60 bg-surface-secondary/80 px-4 py-2.5 text-[13.5px] leading-relaxed text-foreground">
                    {msgQuote && (
                      <div className="flex items-start gap-1.5 rounded-lg bg-surface/80 px-2.5 py-1.5 text-[11.5px] leading-snug text-muted">
                        <Quote className="mt-0.5 h-3 w-3 shrink-0 opacity-65" />
                        <span className="line-clamp-2">{msgQuote}</span>
                      </div>
                    )}
                    {msgAttachments.length > 0 && (
                      <div className="flex flex-wrap gap-1">
                        {msgAttachments.map((att) => (
                          <span
                            key={att}
                            className="inline-flex items-center gap-1 rounded-md bg-surface/90 px-2 py-0.5 text-[11px] text-muted"
                          >
                            <FileText className="h-3 w-3 shrink-0" />
                            <span className="max-w-[180px] truncate">{fileBasename(att)}</span>
                          </span>
                        ))}
                      </div>
                    )}
                    <p className="whitespace-pre-wrap">{m.text}</p>
                  </div>
                </div>
              );
            }

            return (
              <div key={m.id} className="meet-msg-in group/msg space-y-1.5">
                <div className="text-[14px] leading-[1.68] text-foreground/95">
                  <MarkdownView content={m.text ?? ""} />
                </div>
                <div className="flex items-center gap-2 pt-0.5 opacity-0 transition-opacity group-hover/msg:opacity-100 focus-within:opacity-100">
                  <Tooltip>
                    <TooltipTrigger asChild>
                      <button
                        type="button"
                        onClick={() => copyReply(m.id, m.text ?? "")}
                        className="inline-flex items-center gap-1 rounded-md px-1.5 py-0.5 text-[11px] text-muted transition-colors hover:bg-surface-secondary hover:text-foreground"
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
                    </TooltipTrigger>
                    <TooltipContent side="bottom">Скопировать ответ</TooltipContent>
                  </Tooltip>
                  {provider && (
                    <span className="text-[10.5px] text-muted/60">{provider}</span>
                  )}
                </div>
              </div>
            );
          })}

          {pendingMsg && (
            <div className="meet-msg-in flex justify-end">
              <div className="max-w-[82%] space-y-1.5 rounded-2xl border border-border/60 bg-surface-secondary/80 px-4 py-2.5 text-[13.5px] leading-relaxed text-foreground">
                {pendingMsg.quote && (
                  <div className="flex items-start gap-1.5 rounded-lg bg-surface/80 px-2.5 py-1.5 text-[11.5px] leading-snug text-muted">
                    <Quote className="mt-0.5 h-3 w-3 shrink-0 opacity-65" />
                    <span className="line-clamp-2">{pendingMsg.quote}</span>
                  </div>
                )}
                {pendingMsg.attachments.length > 0 && (
                  <div className="flex flex-wrap gap-1">
                    {pendingMsg.attachments.map((att) => (
                      <span
                        key={att}
                        className="inline-flex items-center gap-1 rounded-md bg-surface/90 px-2 py-0.5 text-[11px] text-muted"
                      >
                        <FileText className="h-3 w-3 shrink-0" />
                        <span className="max-w-[180px] truncate">{fileBasename(att)}</span>
                      </span>
                    ))}
                  </div>
                )}
                <p className="whitespace-pre-wrap">{pendingMsg.text}</p>
              </div>
            </div>
          )}

          {askMut.isPending && liveTools.length > 0 && (
            <LiveToolsList tools={liveTools} />
          )}

          {consents.map((c) => (
            <ConsentCard key={c.request_id} request={c} onRespond={handleConsent} />
          ))}

          {askMut.isPending && streamingText ? (
            <div className="meet-msg-in space-y-1.5">
              <div className="text-[14px] leading-[1.68] text-foreground/95">
                <MarkdownView content={streamingText} />
              </div>
              <div className="flex items-center gap-1.5 text-[11px] text-muted">
                <Spinner size="sm" />
                <span>Дописываю…</span>
              </div>
            </div>
          ) : askMut.isPending ? (
            <div className="meet-msg-in flex items-center gap-2 py-1 text-xs text-muted">
              <Spinner size="sm" />
              <span>Готовлю ответ…</span>
            </div>
          ) : null}

          {errorText && (
            <div className="rounded-xl border border-danger/30 bg-danger/10 px-3.5 py-2.5 text-xs text-danger">
              {errorText}
            </div>
          )}

        </div>
        </div>
        <ScrollToBottomButton
          visible={!chatScroll.isAtBottom}
          unreadCount={chatScroll.unreadCount}
          onClick={() => chatScroll.scrollToBottom()}
        />
      </div>

      {/* Спокойная панель ввода в единой карточке */}
      <div className="px-6 pb-4 pt-2">
        <div className="mx-auto max-w-[700px] space-y-2">
          {quote && (
            <div className="flex items-start justify-between gap-2 rounded-xl border border-border/65 bg-surface-secondary/55 px-3 py-2 text-xs">
              <div className="flex min-w-0 flex-1 items-start gap-2">
                <Quote className="mt-0.5 h-3.5 w-3.5 shrink-0 text-muted" />
                <span className="line-clamp-2 text-foreground/85">{quote}</span>
              </div>
              <Tooltip>
                <TooltipTrigger asChild>
                  <button
                    type="button"
                    onClick={onClearQuote}
                    aria-label="Убрать цитату"
                    className="rounded-md p-0.5 text-muted hover:bg-surface hover:text-foreground"
                  >
                    <X className="h-3.5 w-3.5" />
                  </button>
                </TooltipTrigger>
                <TooltipContent side="top">Убрать привязанную реплику</TooltipContent>
              </Tooltip>
            </div>
          )}

          {attachments.length > 0 && (
            <div className="flex flex-wrap gap-1.5">
              {attachments.map((p) => (
                <span
                  key={p}
                  className="inline-flex items-center gap-1.5 rounded-lg border border-border/70 bg-surface-secondary/70 px-2.5 py-1 text-[11px] text-foreground"
                >
                  <FileText className="h-3 w-3 shrink-0 text-muted" />
                  <span className="max-w-[200px] truncate">{fileBasename(p)}</span>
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

          <div className="relative rounded-2xl border border-border/80 bg-surface shadow-2xs transition-colors focus-within:border-accent/55 focus-within:ring-2 focus-within:ring-accent/15">
            {slashSuggestions.length > 0 && (
              <div className="meet-popover absolute bottom-full left-0 right-0 z-20 mb-1.5 overflow-hidden rounded-xl border border-border/80 bg-surface/98 shadow-xl backdrop-blur-md">
                <div className="flex items-center justify-between border-b border-separator/60 px-3 py-1 text-[10px] text-muted">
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
                      className={`flex w-full items-center justify-between gap-2 rounded-lg px-2.5 py-1.5 text-left text-xs transition-colors ${
                        i === slashIdx
                          ? "bg-surface-secondary text-foreground"
                          : "text-foreground/85 hover:bg-surface-secondary/70"
                      }`}
                    >
                      <div className="flex min-w-0 items-center gap-1.5">
                        <span className="shrink-0 font-mono font-medium text-accent">
                          {cmd.name}
                        </span>
                        {cmd.hint && (
                          <span className="shrink-0 font-mono text-[10px] text-muted">
                            {cmd.hint}
                          </span>
                        )}
                        {cmd.tag && (
                          <span className="shrink-0 rounded bg-surface-tertiary/80 px-1.5 py-px text-[9.5px] text-muted">
                            {cmd.tag}
                          </span>
                        )}
                      </div>
                      <span className="truncate text-[11px] text-muted">
                        {cmd.description}
                      </span>
                    </button>
                  ))}
                </div>
              </div>
            )}
            <textarea
              ref={inputRef}
              rows={2}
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
              placeholder={`Спросите о встрече (/ — команды и навыки) или вставьте скриншот (${typeof navigator !== "undefined" && /mac/i.test(navigator.platform) ? "Cmd+V" : "Ctrl+V"})…`}
              className="block max-h-40 min-h-[52px] w-full resize-none bg-transparent px-4 pt-3 text-[13.5px] leading-relaxed text-foreground outline-none placeholder:text-muted/75"
            />
            <div className="flex items-center justify-between gap-2 px-2.5 pb-2 pt-1">
              <div className="flex items-center gap-1">
                <Tooltip>
                  <TooltipTrigger asChild>
                    <Button
                      size="icon-sm"
                      variant="ghost"
                      aria-label="Приложить файл"
                      disabled={askMut.isPending}
                      onClick={attachFile}
                      className="h-7 w-7 rounded-lg text-muted hover:text-foreground"
                    >
                      <Paperclip className="h-3.5 w-3.5" />
                    </Button>
                  </TooltipTrigger>
                  <TooltipContent side="top">Приложить файл или скриншот</TooltipContent>
                </Tooltip>
                {visibleMessages.length > 0 && (
                  <Tooltip>
                    <TooltipTrigger asChild>
                      <Button
                        size="icon-sm"
                        variant="ghost"
                        aria-label="Очистить историю чата"
                        disabled={clearMut.isPending || askMut.isPending}
                        onClick={() => setClearConfirmOpen(true)}
                        className="h-7 w-7 rounded-lg text-muted hover:text-danger"
                      >
                        <Trash2 className="h-3.5 w-3.5" />
                      </Button>
                    </TooltipTrigger>
                    <TooltipContent side="top">Очистить историю чата</TooltipContent>
                  </Tooltip>
                )}
              </div>
              <div className="flex items-center gap-2">
                <span className="hidden text-[11px] text-muted/65 sm:inline">
                  Enter — отправить
                </span>
                <Tooltip>
                  <TooltipTrigger asChild>
                    <Button
                      size="icon-sm"
                      variant={
                        input.trim() || attachments.length > 0
                          ? "default"
                          : "secondary"
                      }
                      aria-label="Отправить"
                      disabled={
                        (!input.trim() && attachments.length === 0) ||
                        askMut.isPending
                      }
                      onClick={() => send()}
                      className="h-7 w-7 rounded-lg"
                    >
                      <ArrowUp className="h-4 w-4" />
                    </Button>
                  </TooltipTrigger>
                  <TooltipContent side="top">Отправить (Enter)</TooltipContent>
                </Tooltip>
              </div>
            </div>
          </div>
        </div>
      </div>

      <ConfirmDialog
        open={clearConfirmOpen}
        onOpenChange={setClearConfirmOpen}
        title="Очистить историю чата?"
        description="Все сообщения по этой встрече будут удалены навсегда."
        confirmLabel="Очистить"
        destructive
        pending={clearMut.isPending}
        onConfirm={() => clearMut.mutate()}
      />
    </div>
  );
}
