import { useState } from "react";
import {
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  ShieldAlert,
  Wrench,
  XCircle,
} from "lucide-react";
import { Button } from "./ui/button";
import { Spinner } from "./ui/spinner";
import type { ChatEntry, ConsentRequestPayload, LiveToolCall } from "../lib/types";

export function ToolCallPill({
  name,
  summary,
  status,
  preview,
  compact = false,
}: {
  name: string;
  summary?: string;
  status: "running" | "ok" | "error";
  preview?: string;
  compact?: boolean;
}) {
  const [open, setOpen] = useState(false);
  const cleanPreview = preview?.trim() ?? "";
  const fullCommandDetail = !cleanPreview && name.length > 64 ? name : "";
  const detailText = cleanPreview || fullCommandDetail;
  const hasDetail = Boolean(detailText);

  return (
    <div
      className={`min-w-0 max-w-full overflow-hidden rounded-xl border border-border/60 bg-surface-secondary/50 ${
        compact ? "px-2.5 py-1.5 text-[11px]" : "px-3 py-2 text-xs"
      }`}
    >
      <button
        type="button"
        onClick={() => hasDetail && setOpen((v) => !v)}
        disabled={!hasDetail}
        title={summary ? `${name}: ${summary}` : name}
        className={`flex w-full min-w-0 items-center gap-2 overflow-hidden text-left ${
          hasDetail ? "cursor-pointer" : "cursor-default"
        }`}
      >
        {status === "running" ? (
          <Spinner size="sm" />
        ) : status === "ok" ? (
          <CheckCircle2 className="h-3.5 w-3.5 shrink-0 text-emerald-500" />
        ) : (
          <XCircle className="h-3.5 w-3.5 shrink-0 text-danger" />
        )}
        <Wrench className="h-3 w-3 shrink-0 text-muted" />
        <span
          className={
            summary
              ? "max-w-[45%] shrink-0 truncate font-medium text-foreground/90"
              : "min-w-0 flex-1 truncate font-medium text-foreground/90"
          }
        >
          {name}
        </span>
        {summary && (
          <span className="min-w-0 flex-1 truncate font-mono text-[10.5px] text-muted">
            {summary}
          </span>
        )}
        {hasDetail && (
          <span className="shrink-0 text-muted">
            {open ? (
              <ChevronDown className="h-3.5 w-3.5" />
            ) : (
              <ChevronRight className="h-3.5 w-3.5" />
            )}
          </span>
        )}
      </button>
      {open && detailText && (
        <pre className="mt-1.5 max-h-36 max-w-full overflow-auto whitespace-pre-wrap break-all rounded-lg border border-border/40 bg-surface/80 px-2.5 py-1.5 font-mono text-[10.5px] leading-relaxed text-muted">
          {detailText}
        </pre>
      )}
    </div>
  );
}

export function StoredToolEntry({
  entry,
  compact = false,
}: {
  entry: ChatEntry;
  compact?: boolean;
}) {
  const raw = entry as unknown as Record<string, unknown>;
  const name =
    typeof raw.tool_name === "string" && raw.tool_name
      ? raw.tool_name
      : entry.text || "Инструмент";
  const summary =
    typeof raw.summary === "string"
      ? raw.summary
      : typeof raw.tool_name === "string"
        ? undefined
        : undefined;
  const ok = typeof raw.ok === "boolean" ? raw.ok : true;
  const preview = typeof raw.preview === "string" ? raw.preview : undefined;
  return (
    <ToolCallPill
      name={name}
      summary={summary}
      status={ok ? "ok" : "error"}
      preview={preview}
      compact={compact}
    />
  );
}

export function LiveToolsList({
  tools,
  compact = false,
}: {
  tools: LiveToolCall[];
  compact?: boolean;
}) {
  if (tools.length === 0) return null;
  return (
    <div className="min-w-0 max-w-full space-y-1.5 overflow-hidden">
      {tools.map((t) => (
        <ToolCallPill
          key={t.id}
          name={t.name}
          summary={t.summary}
          status={t.status}
          preview={t.preview}
          compact={compact}
        />
      ))}
    </div>
  );
}

export function ConsentCard({
  request,
  onRespond,
  compact = false,
}: {
  request: ConsentRequestPayload;
  onRespond: (requestId: string, allow: boolean) => void;
  compact?: boolean;
}) {
  const [busy, setBusy] = useState(false);

  const decide = (allow: boolean) => {
    if (busy) return;
    setBusy(true);
    onRespond(request.request_id, allow);
  };

  return (
    <div
      className={`meet-msg-in min-w-0 max-w-full overflow-hidden rounded-xl border border-amber-500/40 bg-amber-500/8 ${
        compact ? "p-2.5 text-[11px]" : "p-3.5 text-xs"
      }`}
    >
      <div className="flex min-w-0 items-start gap-2">
        <ShieldAlert className="mt-0.5 h-4 w-4 shrink-0 text-amber-500" />
        <div className="min-w-0 flex-1 space-y-1">
          <div className="break-words font-medium text-foreground">
            Ассистент запрашивает разрешение ({request.tool})
          </div>
          {request.target && (
            <div className="break-words text-foreground/90">{request.target}</div>
          )}
          {request.detail && (
            <pre className="max-h-24 overflow-auto whitespace-pre-wrap break-all rounded-lg border border-border/50 bg-surface/85 px-2 py-1 font-mono text-[10.5px] text-muted">
              {request.detail}
            </pre>
          )}
          <div className="flex items-center gap-2 pt-1.5">
            <Button
              size="sm"
              variant="default"
              disabled={busy}
              className="h-7 rounded-lg px-3 text-[11px]"
              onClick={() => decide(true)}
            >
              Разрешить
            </Button>
            <Button
              size="sm"
              variant="outline"
              disabled={busy}
              className="h-7 rounded-lg px-3 text-[11px]"
              onClick={() => decide(false)}
            >
              Отклонить
            </Button>
          </div>
        </div>
      </div>
    </div>
  );
}
