import { useEffect, useRef, useState } from "react";
import { Button } from "../../components/ui/button";
import { ConfirmDialog } from "../../components/ui/confirm-dialog";
import { Spinner } from "../../components/ui/spinner";
import { Tooltip, TooltipContent, TooltipTrigger } from "../../components/ui/tooltip";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { Bot, Send, Sparkles, Trash2, X } from "lucide-react";
import { MarkdownView } from "../../components/MarkdownView";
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
  const bottomRef = useRef<HTMLDivElement>(null);

  const visibleMessages = chat.filter((m) => m.text && m.text.trim().length > 0);

  const askMut = useMutation({
    mutationFn: (payload: { message: string; quote: string | null }) =>
      api.askAssistant(recordingId, payload.message, payload.quote),
    onSuccess: () => {
      setErrorText(null);
      setInput("");
      onClearQuote();
      qc.invalidateQueries({ queryKey: ["recording-detail", recordingId] });
      qc.invalidateQueries({ queryKey: ["recordings"] });
    },
    onError: (err) => {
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
    bottomRef.current?.scrollIntoView({ behavior: "smooth" });
  }, [visibleMessages.length, askMut.isPending]);

  const send = (textOverride?: string) => {
    const text = (textOverride ?? input).trim();
    if (!text || askMut.isPending) return;
    askMut.mutate({ message: text, quote });
  };

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <div className="flex-1 overflow-y-auto px-6 py-5">
        <div className="mx-auto flex max-w-3xl flex-col gap-3">
          {visibleMessages.length === 0 && !askMut.isPending && (
            <div className="py-10 text-center">
              <div className="mx-auto mb-3 flex h-11 w-11 items-center justify-center rounded-2xl bg-accent/12 text-accent">
                <Sparkles className="h-5 w-5" />
              </div>
              <h3 className="text-sm font-semibold">Ассистент по встрече</h3>
              <p className="mt-1 text-xs text-muted">
                Задайте любой вопрос по расшифровке, итогам или выделенной реплике
              </p>

              <div className="mt-5 flex flex-wrap justify-center gap-2">
                {QUICK_PROMPTS.map((prompt) => (
                  <button
                    key={prompt}
                    type="button"
                    onClick={() => send(prompt)}
                    className="rounded-xl border border-border/60 bg-surface-secondary/50 px-3 py-1.5 text-left text-xs text-foreground/90 transition-colors hover:bg-surface-secondary"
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

            return (
              <div
                key={m.id}
                className={`flex gap-2.5 ${isUser ? "justify-end" : "justify-start"}`}
              >
                {!isUser && (
                  <div className="mt-0.5 flex h-7 w-7 shrink-0 items-center justify-center rounded-xl bg-accent/15 text-accent">
                    <Bot className="h-4 w-4" />
                  </div>
                )}
                <div
                  className={`max-w-[82%] rounded-2xl px-4 py-2.5 text-sm leading-relaxed ${
                    isUser
                      ? "bg-accent text-accent-foreground"
                      : "bg-surface-secondary text-foreground"
                  }`}
                >
                  {msgQuote && (
                    <blockquote className="mb-2 border-l-2 border-current/40 pl-2.5 text-xs opacity-80">
                      {msgQuote}
                    </blockquote>
                  )}
                  {isUser ? (
                    <p className="whitespace-pre-wrap">{m.text}</p>
                  ) : (
                    <MarkdownView content={m.text ?? ""} />
                  )}
                  {!isUser && provider && (
                    <div className="mt-1.5 text-[10px] text-muted">
                      Ответ через {provider}
                    </div>
                  )}
                </div>
              </div>
            );
          })}

          {askMut.isPending && (
            <div className="flex items-center gap-2.5">
              <div className="flex h-7 w-7 shrink-0 items-center justify-center rounded-xl bg-accent/15 text-accent">
                <Bot className="h-4 w-4" />
              </div>
              <div className="flex items-center gap-2 rounded-2xl bg-surface-secondary px-4 py-2.5 text-xs text-muted">
                <Spinner size="sm" />
                Ассистент анализирует встречу…
              </div>
            </div>
          )}

          {errorText && (
            <div className="rounded-xl border border-rose-500/30 bg-rose-500/10 px-3.5 py-2.5 text-xs text-rose-600 dark:text-rose-300">
              {errorText}
            </div>
          )}

          <div ref={bottomRef} />
        </div>
      </div>

      {/* Панель ввода */}
      <div className="border-t border-separator/70 bg-background px-6 py-3">
        <div className="mx-auto max-w-3xl space-y-2">
          {quote && (
            <div className="flex items-start justify-between gap-2 rounded-xl bg-accent/10 px-3 py-2 text-xs">
              <div className="min-w-0 flex-1">
                <span className="font-medium text-accent">Контекст реплики: </span>
                <span className="line-clamp-2 text-foreground/85">{quote}</span>
              </div>
              <button
                type="button"
                onClick={onClearQuote}
                aria-label="Убрать цитату"
                className="rounded-md p-0.5 text-muted hover:text-foreground"
              >
                <X className="h-3.5 w-3.5" />
              </button>
            </div>
          )}

          <div className="flex items-end gap-2">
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
              placeholder="Спросите ассистента о встрече… (Enter — отправить)"
              className="min-h-[44px] flex-1 resize-none rounded-xl bg-surface-secondary px-3.5 py-2.5 text-sm text-foreground outline-none ring-1 ring-border/50 placeholder:text-muted focus:ring-2 focus:ring-accent/60"
            />
            <div className="flex items-center gap-1.5 pb-0.5">
              {visibleMessages.length > 0 && (
                <Tooltip>
                  <TooltipTrigger asChild>
                    <Button
                      size="icon"
                      variant="ghost"
                      aria-label="Очистить историю чата"
                      disabled={clearMut.isPending || askMut.isPending}
                      onClick={() => setClearConfirmOpen(true)}
                      className="h-9 w-9 rounded-xl text-muted hover:text-rose-500"
                    >
                      <Trash2 className="h-4 w-4" />
                    </Button>
                  </TooltipTrigger>
                  <TooltipContent side="top">Очистить историю чата</TooltipContent>
                </Tooltip>
              )}
              <Tooltip>
                <TooltipTrigger asChild>
                  <Button
                    size="icon"
                    variant="default"
                    aria-label="Отправить"
                    disabled={!input.trim() || askMut.isPending}
                    onClick={() => send()}
                    className="h-9 w-9 rounded-xl"
                  >
                    <Send className="h-4 w-4" />
                  </Button>
                </TooltipTrigger>
                <TooltipContent side="top">Отправить (Enter)</TooltipContent>
              </Tooltip>
            </div>
          </div>
        </div>
      </div>

      <ConfirmDialog
        open={clearConfirmOpen}
        onOpenChange={setClearConfirmOpen}
        title="Очистить историю чата?"
        description="Все сообщения ассистента по этой встрече будут удалены без возможности восстановления."
        confirmLabel="Очистить чат"
        destructive
        pending={clearMut.isPending}
        onConfirm={() => clearMut.mutate()}
      />
    </div>
  );
}
