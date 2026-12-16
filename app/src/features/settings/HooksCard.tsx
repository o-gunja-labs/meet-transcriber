import { useEffect, useState } from "react";
import { useMutation, useQuery } from "@tanstack/react-query";
import { CheckCircle2, Clock, Play, Terminal, XCircle } from "lucide-react";
import { Button } from "../../components/ui/button";
import { InfoTip } from "../../components/ui/info-tip";
import { Spinner } from "../../components/ui/spinner";
import { Switch } from "../../components/ui/switch";
import { api } from "../../lib/ipc";
import type { HookRunReport, Settings } from "../../lib/types";

interface Props {
  settings: Settings;
  onPatch: (patch: Record<string, unknown>) => void;
}

function formatArgv(argv: string[]): string {
  return argv
    .map((a) => (/[\s"']/.test(a) ? `"${a.replace(/"/g, '\\"')}"` : a))
    .join(" ");
}

function parseArgv(raw: string): string[] {
  const out: string[] = [];
  let cur = "";
  let inSingle = false;
  let inDouble = false;
  for (let i = 0; i < raw.length; i += 1) {
    const ch = raw[i];
    if (ch === "'" && !inDouble) {
      inSingle = !inSingle;
    } else if (ch === '"' && !inSingle) {
      inDouble = !inDouble;
    } else if (ch === "\\" && inDouble && i + 1 < raw.length) {
      const nxt = raw[i + 1];
      if (nxt === '"' || nxt === "\\") {
        cur += nxt;
        i += 1;
      } else {
        cur += ch;
      }
    } else if (/\s/.test(ch) && !inSingle && !inDouble) {
      if (cur.length > 0) {
        out.push(cur);
        cur = "";
      }
    } else {
      cur += ch;
    }
  }
  if (cur.length > 0) out.push(cur);
  return out;
}

export function HooksCard({ settings, onPatch }: Props) {
  const hooks = settings.hooks ?? {
    post_record: false,
    post_transcribe: false,
    post_summary: false,
    command: [],
    post_transcribe_command: [],
    post_summary_command: [],
    prompt: "",
    recurring_window: null,
    recurring_prompt: "",
  };

  const [cmdDraft, setCmdDraft] = useState(() => formatArgv(hooks.command ?? []));
  const [promptDraft, setPromptDraft] = useState(() => hooks.prompt ?? "");
  const [winFrom, setWinFrom] = useState(() => hooks.recurring_window?.[0] ?? "");
  const [winTo, setWinTo] = useState(() => hooks.recurring_window?.[1] ?? "");
  const [recPromptDraft, setRecPromptDraft] = useState(() => hooks.recurring_prompt ?? "");
  const [lastTest, setLastTest] = useState<HookRunReport | null>(null);

  useEffect(() => {
    setCmdDraft(formatArgv(hooks.command ?? []));
  }, [hooks.command]);

  useEffect(() => {
    setPromptDraft(hooks.prompt ?? "");
  }, [hooks.prompt]);

  useEffect(() => {
    setWinFrom(hooks.recurring_window?.[0] ?? "");
    setWinTo(hooks.recurring_window?.[1] ?? "");
  }, [hooks.recurring_window]);

  useEffect(() => {
    setRecPromptDraft(hooks.recurring_prompt ?? "");
  }, [hooks.recurring_prompt]);

  const historyQ = useQuery({
    queryKey: ["hook-history"],
    queryFn: api.getHookHistory,
    staleTime: 10_000,
  });

  const testMut = useMutation({
    mutationFn: async () => {
      const a = winFrom.trim();
      const b = winTo.trim();
      await api.patchSettings({
        hooks: {
          command: parseArgv(cmdDraft),
          prompt: promptDraft,
          recurring_window: a && b ? [a, b] : null,
          recurring_prompt: recPromptDraft,
        },
      });
      return api.testHook("post_record");
    },
    onSuccess: (rep) => {
      setLastTest(rep);
      historyQ.refetch();
    },
    onError: (err) =>
      setLastTest({
        event: "post_record",
        recording_id: "",
        launched: false,
        command: [],
        message: String(err),
        at: Date.now() / 1000,
      }),
  });

  const saveWindow = (lo: string, hi: string) => {
    const a = lo.trim();
    const b = hi.trim();
    onPatch({
      hooks: {
        recurring_window: a && b ? [a, b] : null,
      },
    });
  };

  const anyEnabled = hooks.post_record || hooks.post_transcribe || hooks.post_summary;

  return (
    <section className="overflow-hidden rounded-2xl border border-border/70 bg-surface-secondary/35">
      <div className="flex items-center justify-between gap-2 border-b border-separator/60 px-4 py-2.5">
        <div className="flex items-center gap-1.5 text-xs font-semibold text-foreground/90">
          <Terminal className="h-3.5 w-3.5 text-muted" />
          <span>Хуки и автоматизация</span>
          <InfoTip text="Запускает вашу команду или агента (например Claude Code, agy или скрипт) при завершении записи, расшифровки или итогов. Поддерживаются плейсхолдеры {folder}, {project}, {date}, {prompt}, {id}, {title}, {event} и переменные среды MEET_EVENT, MEET_RECORDING_FOLDER, MEET_API_URL, MEET_API_TOKEN_FILE." />
        </div>
        <Button
          size="sm"
          variant="secondary"
          disabled={testMut.isPending || cmdDraft.trim().length === 0}
          onClick={() => testMut.mutate()}
          className="h-7 gap-1.5 rounded-lg px-2.5 text-xs"
        >
          {testMut.isPending ? (
            <Spinner size="sm" className="h-3 w-3" />
          ) : (
            <Play className="h-3 w-3" />
          )}
          Проверить хук
        </Button>
      </div>

      <div className="divide-y divide-separator/50 px-4">
        <div className="flex items-center justify-between gap-4 py-3">
          <div>
            <div className="text-xs font-medium text-foreground">
              Запускать после окончания записи
            </div>
            <div className="text-[11px] text-muted">
              Срабатывает сразу после сохранения аудио (совместимо с 0.6.8)
            </div>
          </div>
          <Switch
            checked={hooks.post_record}
            onCheckedChange={(v) => onPatch({ hooks: { post_record: v } })}
          />
        </div>

        <div className="flex items-center justify-between gap-4 py-3">
          <div>
            <div className="text-xs font-medium text-foreground">
              Запускать после расшифровки
            </div>
            <div className="text-[11px] text-muted">
              Срабатывает, когда готовы transcript.json и *_transcript.md
            </div>
          </div>
          <Switch
            checked={hooks.post_transcribe}
            onCheckedChange={(v) => onPatch({ hooks: { post_transcribe: v } })}
          />
        </div>

        <div className="flex items-center justify-between gap-4 py-3">
          <div>
            <div className="text-xs font-medium text-foreground">
              Запускать после создания итогов
            </div>
            <div className="text-[11px] text-muted">
              Срабатывает после записи summary.md (автоматически или вручную)
            </div>
          </div>
          <Switch
            checked={hooks.post_summary}
            onCheckedChange={(v) => onPatch({ hooks: { post_summary: v } })}
          />
        </div>

        <div className="space-y-3 py-3.5">
          <div className="space-y-1.5">
            <div className="flex items-center justify-between gap-2">
              <span className="text-xs font-medium text-foreground">Команда запуска</span>
              <span className="font-mono text-[10.5px] text-muted">
                {"{folder} {project} {date} {prompt}"}
              </span>
            </div>
            <input
              value={cmdDraft}
              onChange={(e) => setCmdDraft(e.target.value)}
              onBlur={() => onPatch({ hooks: { command: parseArgv(cmdDraft) } })}
              placeholder={`wt -d {project} powershell -NoExit -Command "claude --permission-mode auto '{prompt}'"`}
              className="w-full rounded-xl bg-surface px-3 py-2 font-mono text-xs outline-none ring-1 ring-border/50 focus:ring-2 focus:ring-accent/50"
            />
          </div>

          <div className="space-y-1.5">
            <div className="text-xs font-medium text-foreground">
              Текст промпта (подставляется в {"{prompt}"})
            </div>
            <textarea
              rows={2}
              value={promptDraft}
              onChange={(e) => setPromptDraft(e.target.value)}
              onBlur={() => onPatch({ hooks: { prompt: promptDraft } })}
              placeholder="Завершилась запись встречи, папка: {folder}. Предложи её транскрибировать."
              className="w-full rounded-xl bg-surface p-2.5 text-xs outline-none ring-1 ring-border/50 focus:ring-2 focus:ring-accent/50"
            />
          </div>

          {anyEnabled && (
            <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2">
              <div className="space-y-1">
                <div className="text-[11px] font-medium text-muted">
                  Окно регулярных встреч (ЧЧ:ММ)
                </div>
                <div className="flex items-center gap-2">
                  <input
                    value={winFrom}
                    onChange={(e) => setWinFrom(e.target.value)}
                    onBlur={() => saveWindow(winFrom, winTo)}
                    placeholder="11:00"
                    className="w-24 rounded-xl bg-surface px-2.5 py-1.5 font-mono text-xs outline-none ring-1 ring-border/50 focus:ring-2 focus:ring-accent/50"
                  />
                  <span className="text-xs text-muted">—</span>
                  <input
                    value={winTo}
                    onChange={(e) => setWinTo(e.target.value)}
                    onBlur={() => saveWindow(winFrom, winTo)}
                    placeholder="12:00"
                    className="w-24 rounded-xl bg-surface px-2.5 py-1.5 font-mono text-xs outline-none ring-1 ring-border/50 focus:ring-2 focus:ring-accent/50"
                  />
                </div>
              </div>
              <div className="space-y-1">
                <div className="text-[11px] font-medium text-muted">
                  Добавка к промпту в этом окне
                </div>
                <input
                  value={recPromptDraft}
                  onChange={(e) => setRecPromptDraft(e.target.value)}
                  onBlur={() => onPatch({ hooks: { recurring_prompt: recPromptDraft } })}
                  placeholder="Это регулярный дейлик команды."
                  className="w-full rounded-xl bg-surface px-2.5 py-1.5 text-xs outline-none ring-1 ring-border/50 focus:ring-2 focus:ring-accent/50"
                />
              </div>
            </div>
          )}

          {lastTest && (
            <div
              className={`flex items-start gap-2 rounded-xl px-3 py-2 text-xs ${
                lastTest.launched
                  ? "bg-emerald-500/10 text-emerald-700 dark:text-emerald-400"
                  : "bg-danger/10 text-danger"
              }`}
            >
              {lastTest.launched ? (
                <CheckCircle2 className="mt-0.5 h-3.5 w-3.5 shrink-0" />
              ) : (
                <XCircle className="mt-0.5 h-3.5 w-3.5 shrink-0" />
              )}
              <div className="min-w-0">
                <div className="font-medium">{lastTest.message}</div>
                {lastTest.command.length > 0 && (
                  <div className="mt-0.5 truncate font-mono text-[10.5px] opacity-80">
                    {lastTest.command.join(" ")}
                  </div>
                )}
              </div>
            </div>
          )}

          {historyQ.data && historyQ.data.length > 0 && (
            <div className="space-y-1.5 pt-1">
              <div className="flex items-center gap-1.5 text-[11px] font-medium text-muted">
                <Clock className="h-3 w-3" />
                <span>Последние запуски хуков</span>
              </div>
              <div className="divide-y divide-separator/50 overflow-hidden rounded-xl border border-border/60 bg-surface">
                {historyQ.data.slice(0, 5).map((item, idx) => (
                  <div
                    key={`${item.at}-${idx}`}
                    className="flex items-center justify-between gap-2 px-3 py-1.5 text-[11px]"
                  >
                    <div className="flex min-w-0 items-center gap-1.5">
                      {item.launched ? (
                        <CheckCircle2 className="h-3 w-3 shrink-0 text-emerald-500" />
                      ) : (
                        <XCircle className="h-3 w-3 shrink-0 text-danger" />
                      )}
                      <span className="font-mono text-[10.5px] text-muted">
                        {item.event}
                      </span>
                      <span className="truncate text-foreground/90">
                        {item.message}
                      </span>
                    </div>
                    <span className="shrink-0 font-mono text-[10px] text-muted">
                      {new Date(item.at * 1000).toLocaleTimeString("ru-RU", {
                        hour: "2-digit",
                        minute: "2-digit",
                        second: "2-digit",
                      })}
                    </span>
                  </div>
                ))}
              </div>
            </div>
          )}
        </div>
      </div>
    </section>
  );
}
