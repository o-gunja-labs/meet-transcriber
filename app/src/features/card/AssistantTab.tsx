import { useEffect, useRef, useState } from "react";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { listen } from "@tauri-apps/api/event";
import { ArrowUp, Check, Copy, Quote, Trash2, X } from "lucide-react";
import { MarkdownView } from "../../components/MarkdownView";
import { Button } from "../../components/ui/button";
import { ConfirmDialog } from "../../components/ui/confirm-dialog";
import { Spinner } from "../../components/ui/spinner";
import { Tooltip, TooltipContent, TooltipTrigger } from "../../components/ui/tooltip";
import { api } from "../../lib/ipc";
import { useUiStore } from "../../lib/store";
import type { ChatEntry } from "../../lib/types";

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

export function AssistantTab({ recordingId, chat, quote, onClearQuote }: Props) {
  const qc = useQueryClient();
  const showToast = useUiStore((s) => s.showToast);
  const [input, setInput] = useState("");
  const [errorText, setErrorText] = useState<string | null>(null);
  const [clearConfirmOpen, setClearConfirmOpen] = useState(false);
  const [copiedId, setCopiedId] = useState<string | null>(null);
  const [pendingMsg, setPendingMsg] = useState<{
    text: string;
    quote: string | null;
  } | null>(null);
  const [streamingText, setStreamingText] = useState("");
  const bottomRef = useRef<HTMLDivElement>(null);

  const visibleMessages = chat.filter((m) => m.text && m.text.trim().length > 0);

  // Живой стриминг ответа ассистента из бэкенда (`assistant:chunk`)
  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let cancelled = false;
    listen<{ recording_id: string; delta: string }>("assistant:chunk", (ev) => {
      if (ev.payload?.recording_id !== recordingId) return;
      if (!ev.payload?.delta) return;
      setStreamingText((prev) => prev + ev.payload.delta);
    })
      .then((fn) => {
        if (cancelled) fn();
        else unlisten = fn;
      })
      .catch(() => {});
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, [recordingId]);

  const askMut = useMutation({
    mutationFn: (payload: { message: string; quote: string | null }) =>
      api.askAssistant(recordingId, payload.message, payload.quote),
    onSuccess: async () => {
      setErrorText(null);
      await qc.invalidateQueries({ queryKey: ["recording-detail", recordingId] });
      qc.invalidateQueries({ queryKey: ["recordings"] });
      setPendingMsg(null);
      setStreamingText("");
    },
    onError: (err, vars) => {
      setPendingMsg(null);
      setStreamingText("");
      setInput((cur) => (cur.trim() ? cur : vars.message));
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
    setErrorText(null);
  }, [recordingId]);

  useEffect(() => {
    bottomRef.current?.scrollIntoView({ behavior: "smooth" });
  }, [visibleMessages.length, pendingMsg, streamingText, askMut.isPending]);

  const send = (textOverride?: string) => {
    const text = (textOverride ?? input).trim();
    if (!text || askMut.isPending) return;
    const activeQuote = quote;
    setErrorText(null);
    setInput("");
    onClearQuote();
    setStreamingText("");
    setPendingMsg({ text, quote: activeQuote });
    askMut.mutate({ message: text, quote: activeQuote });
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
      <div className="flex-1 overflow-y-auto px-6 py-6">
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
            const isUser = m.kind === "user";
            const msgQuote =
              typeof (m as unknown as Record<string, unknown>).quote === "string"
                ? ((m as unknown as Record<string, unknown>).quote as string)
                : null;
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
                <p className="whitespace-pre-wrap">{pendingMsg.text}</p>
              </div>
            </div>
          )}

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

          <div ref={bottomRef} />
        </div>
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

          <div className="rounded-2xl border border-border/80 bg-surface shadow-2xs transition-colors focus-within:border-accent/55 focus-within:ring-2 focus-within:ring-accent/15">
            <textarea
              rows={2}
              value={input}
              onChange={(e) => setInput(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && !e.shiftKey) {
                  e.preventDefault();
                  send();
                }
              }}
              placeholder="Спросите о встрече…"
              className="block max-h-40 min-h-[52px] w-full resize-none bg-transparent px-4 pt-3 text-[13.5px] leading-relaxed text-foreground outline-none placeholder:text-muted/75"
            />
            <div className="flex items-center justify-between gap-2 px-2.5 pb-2 pt-1">
              <div className="flex items-center gap-1">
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
                      variant={input.trim() ? "default" : "secondary"}
                      aria-label="Отправить"
                      disabled={!input.trim() || askMut.isPending}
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
