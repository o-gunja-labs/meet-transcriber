import { useMemo, useState } from "react";
import { Button } from "../../components/ui/button";
import { ConfirmDialog } from "../../components/ui/confirm-dialog";
import { Spinner } from "../../components/ui/spinner";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Check, Mic, Pencil, Search, Trash2, Users } from "lucide-react";
import { speakerBadgeClass } from "../../lib/format";
import { api } from "../../lib/ipc";

interface Props {
  isMac: boolean;
}

export function VoicesView({ isMac }: Props) {
  const qc = useQueryClient();
  const { data: voices = [], isLoading } = useQuery({
    queryKey: ["voices"],
    queryFn: api.listVoices,
  });
  const ownerQ = useQuery({
    queryKey: ["owner-voice"],
    queryFn: api.getOwnerVoice,
  });
  const [ownerErr, setOwnerErr] = useState<string | null>(null);
  const enrollOwnerMut = useMutation({
    mutationFn: () => api.enrollOwnerVoice(5),
    onSuccess: () => {
      setOwnerErr(null);
      qc.invalidateQueries({ queryKey: ["owner-voice"] });
      qc.invalidateQueries({ queryKey: ["voices"] });
    },
    onError: (err) => setOwnerErr(String(err)),
  });
  const deleteOwnerMut = useMutation({
    mutationFn: () => api.deleteOwnerVoice(),
    onSuccess: () => {
      setOwnerErr(null);
      qc.invalidateQueries({ queryKey: ["owner-voice"] });
      qc.invalidateQueries({ queryKey: ["voices"] });
    },
    onError: (err) => setOwnerErr(String(err)),
  });

  const [editingName, setEditingName] = useState<string | null>(null);
  const [nameDraft, setNameDraft] = useState("");
  const [filter, setFilter] = useState("");
  const [deleteTarget, setDeleteTarget] = useState<string | null>(null);

  const visibleVoices = useMemo(() => {
    const q = filter.trim().toLowerCase();
    if (!q) return voices;
    return voices.filter(
      (v) =>
        v.name.toLowerCase().includes(q) ||
        (v.role ?? "").toLowerCase().includes(q),
    );
  }, [filter, voices]);

  const roleMut = useMutation({
    mutationFn: ({ name, role }: { name: string; role: string }) =>
      api.setVoiceRole(name, role.trim() || null),
    onSuccess: () => qc.invalidateQueries({ queryKey: ["voices"] }),
  });

  const renameMut = useMutation({
    mutationFn: ({ oldName, newName }: { oldName: string; newName: string }) =>
      api.renameVoice(oldName, newName),
    onSuccess: () => {
      setEditingName(null);
      qc.invalidateQueries({ queryKey: ["voices"] });
    },
  });

  const deleteMut = useMutation({
    mutationFn: (name: string) => api.deleteVoice(name),
    onSuccess: () => qc.invalidateQueries({ queryKey: ["voices"] }),
  });

  return (
    <main className="flex h-full flex-1 flex-col overflow-hidden bg-background">
      <header
        data-tauri-drag-region
        className={`border-b border-separator/70 px-8 pb-4 ${isMac ? "pt-9" : "pt-5"}`}
      >
        <div className="flex items-center justify-between">
          <div>
            <h1 className="text-lg font-semibold tracking-tight">База голосов</h1>
            <p className="mt-0.5 text-xs text-muted">
              Совместима с векторами WeSpeaker (256-dim) из 0.6.x. Все правки сохраняются сразу.
            </p>
          </div>
          <div className="flex items-center gap-3">
            <div className="flex items-center gap-2 rounded-xl bg-surface-secondary/70 px-2.5 py-1.5 ring-1 ring-border/40 focus-within:ring-2 focus-within:ring-accent/50">
              <Search className="h-3.5 w-3.5 text-muted" />
              <input
                value={filter}
                onChange={(e) => setFilter(e.target.value)}
                placeholder="Найти коллегу или роль…"
                className="w-44 bg-transparent text-xs outline-none placeholder:text-muted"
              />
            </div>
            <span className="rounded-xl bg-surface-secondary px-3 py-1.5 text-xs font-medium text-muted">
              Профилей: {visibleVoices.length}
            </span>
          </div>
        </div>
      </header>

      <div className="flex-1 overflow-y-auto px-8 py-6">
        <div className="mx-auto mb-5 flex max-w-4xl flex-wrap items-center justify-between gap-3 rounded-2xl border border-separator/70 bg-surface-secondary/55 px-4 py-3">
          <div className="flex items-center gap-3">
            <div className="flex h-9 w-9 shrink-0 items-center justify-center rounded-xl bg-accent/15 text-accent">
              <Mic className="h-4 w-4" />
            </div>
            <div>
              <div className="text-xs font-semibold text-foreground">
                Мой голос ({ownerQ.data?.owner_name ?? "Я"})
              </div>
              <div className="text-[11px] text-muted">
                {ownerErr ? (
                  <span className="text-danger">{ownerErr}</span>
                ) : ownerQ.data?.enrolled ? (
                  `Записано образцов: ${ownerQ.data.sample_count}. Помогает автоматически отделять вашу речь на общих записях.`
                ) : (
                  "Запишите 5 секунд своей речи, чтобы Meet надёжно узнавал вас даже без отдельной дорожки микрофона."
                )}
              </div>
            </div>
          </div>
          <div className="flex items-center gap-2">
            <Button
              size="sm"
              variant={ownerQ.data?.enrolled ? "secondary" : "default"}
              disabled={enrollOwnerMut.isPending}
              className="h-7 gap-1.5 rounded-lg px-3 text-xs"
              onClick={() => enrollOwnerMut.mutate()}
            >
              {enrollOwnerMut.isPending ? (
                <>
                  <Spinner size="sm" />
                  Слушаю 5 сек…
                </>
              ) : ownerQ.data?.enrolled ? (
                "Дописать образец"
              ) : (
                "Записать 5 сек"
              )}
            </Button>
            {ownerQ.data?.enrolled && (
              <Button
                size="sm"
                variant="ghost"
                disabled={deleteOwnerMut.isPending}
                className="h-7 rounded-lg px-2 text-xs text-muted hover:text-danger"
                onClick={() => deleteOwnerMut.mutate()}
              >
                Сбросить
              </Button>
            )}
          </div>
        </div>

        {isLoading ? (
          <div className="flex h-40 items-center justify-center">
            <Spinner size="md" />
          </div>
        ) : voices.length === 0 ? (
          <div className="flex flex-col items-center justify-center gap-2 py-20 text-center text-muted">
            <Users className="h-8 w-8 opacity-50" />
            <p className="text-sm font-medium text-foreground">База голосов пуста</p>
            <p className="text-xs">
              Назначьте спикеров на встрече, и Meet начнёт узнавать их автоматически.
            </p>
          </div>
        ) : (
          <div className="mx-auto grid max-w-4xl grid-cols-1 gap-3 md:grid-cols-2">
            {visibleVoices.map((v) => (
              <div
                key={v.name}
                className="flex flex-col gap-2.5 rounded-2xl border border-border/60 bg-surface-secondary/45 p-4 shadow-2xs"
              >
                <div className="flex items-center justify-between gap-2">
                  {editingName === v.name ? (
                    <form
                      className="flex flex-1 items-center gap-1.5"
                      onSubmit={(e) => {
                        e.preventDefault();
                        renameMut.mutate({ oldName: v.name, newName: nameDraft });
                      }}
                    >
                      <input
                        autoFocus
                        value={nameDraft}
                        onChange={(e) => setNameDraft(e.target.value)}
                        onKeyDown={(e) => {
                          if (e.key === "Escape") setEditingName(null);
                        }}
                        className="w-full rounded-lg bg-surface px-2 py-1 text-sm font-semibold outline-none ring-2 ring-accent/60"
                      />
                      <Button size="icon-sm" variant="default" type="submit">
                        <Check className="h-3.5 w-3.5" />
                      </Button>
                    </form>
                  ) : (
                    <div className="flex min-w-0 items-center gap-2">
                      <span
                        className={`flex h-7 w-7 shrink-0 items-center justify-center rounded-xl text-xs font-semibold ${speakerBadgeClass(
                          v.name,
                        )}`}
                      >
                        {v.name.slice(0, 1).toUpperCase()}
                      </span>
                      <span className="truncate text-sm font-semibold">
                        {v.name}
                      </span>
                    </div>
                  )}

                  <div className="flex items-center gap-1">
                    <Button
                      size="icon-sm"
                      variant="ghost"
                      aria-label="Переименовать"
                      className="h-7 w-7 rounded-lg text-muted hover:text-foreground"
                      onClick={() => {
                        setNameDraft(v.name);
                        setEditingName(v.name);
                      }}
                    >
                      <Pencil className="h-3.5 w-3.5" />
                    </Button>
                    <Button
                      size="icon-sm"
                      variant="ghost"
                      aria-label="Удалить голос"
                      className="h-7 w-7 rounded-lg text-muted hover:text-danger"
                      onClick={() => setDeleteTarget(v.name)}
                    >
                      <Trash2 className="h-3.5 w-3.5" />
                    </Button>
                  </div>
                </div>

                <input
                  defaultValue={v.role ?? ""}
                  placeholder="Роль или должность (подсказка для ассистента)"
                  onBlur={(e) => {
                    if (e.target.value !== (v.role ?? "")) {
                      roleMut.mutate({ name: v.name, role: e.target.value });
                    }
                  }}
                  className="w-full rounded-xl bg-surface px-3 py-1.5 text-xs text-foreground outline-none placeholder:text-muted focus:ring-2 focus:ring-accent/50"
                />

                <div className="flex items-center justify-between text-[11px] text-muted">
                  <span>Образцов: {v.sample_count}</span>
                  <span>
                    {v.embedding_dim > 0 ? `Вектор ${v.embedding_dim}d` : "Без векторов"}
                  </span>
                </div>
              </div>
            ))}
          </div>
        )}
      </div>

      <ConfirmDialog
        open={Boolean(deleteTarget)}
        onOpenChange={(open) => {
          if (!open) setDeleteTarget(null);
        }}
        title="Удалить голосовой профиль?"
        description={`Профиль «${deleteTarget ?? ""}» и его образцы будут удалены из базы голосов.`}
        confirmLabel="Удалить голос"
        destructive
        pending={deleteMut.isPending}
        onConfirm={() => {
          if (deleteTarget) deleteMut.mutate(deleteTarget);
        }}
      />
    </main>
  );
}
