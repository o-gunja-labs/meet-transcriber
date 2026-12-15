import { useEffect, useMemo, useRef, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  ChevronRight,
  GitMerge,
  Mic,
  MoreHorizontal,
  Pencil,
  Search,
  Trash2,
  Users,
  X,
} from "lucide-react";
import { Button } from "../../components/ui/button";
import { ConfirmDialog } from "../../components/ui/confirm-dialog";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "../../components/ui/dropdown-menu";
import { SelectField } from "../../components/ui/select";
import { Spinner } from "../../components/ui/spinner";
import {
  formatDateTime,
  formatShortDuration,
  speakerBadgeClass,
} from "../../lib/format";
import { api } from "../../lib/ipc";
import { useUiStore } from "../../lib/store";
import type { VoiceProfile } from "../../lib/types";

interface Props {
  isMac: boolean;
}

function pluralPeople(n: number): string {
  const mod10 = n % 10;
  const mod100 = n % 100;
  if (mod10 === 1 && mod100 !== 11) return "человек";
  if (mod10 >= 2 && mod10 <= 4 && (mod100 < 12 || mod100 > 14)) return "человека";
  return "человек";
}

/**
 * Экран «Голоса» (1-в-1 структура VoicesPane + MyVoice + PersonCard из 0.6.8 на shadcn/ui):
 * центрированная колонка (шапка, блок «Мой голос», таблица людей) и правая панель человека.
 */
export function VoicesView({ isMac }: Props) {
  const qc = useQueryClient();
  const selectRecording = useUiStore((s) => s.selectRecording);
  const setSection = useUiStore((s) => s.setSection);

  const { data: voices = [], isLoading } = useQuery({
    queryKey: ["voices"],
    queryFn: api.listVoices,
  });

  const { data: allRecordings = [] } = useQuery({
    queryKey: ["recordings-for-voices"],
    queryFn: () => api.listRecordings({ limit: 500 }),
    staleTime: 30_000,
  });

  const ownerQ = useQuery({
    queryKey: ["owner-voice"],
    queryFn: api.getOwnerVoice,
  });

  const [filter, setFilter] = useState("");
  const [selectedName, setSelectedName] = useState<string | null>(null);
  const [focusNameSignal, setFocusNameSignal] = useState(0);
  const [ownerErr, setOwnerErr] = useState<string | null>(null);
  const [resetOwnerOpen, setResetOwnerOpen] = useState(false);
  const [deleteTarget, setDeleteTarget] = useState<string | null>(null);
  const [mergeConfirm, setMergeConfirm] = useState<{ from: string; to: string } | null>(
    null,
  );
  const [cardError, setCardError] = useState<string | null>(null);

  const meetingsCountBySpeaker = useMemo(() => {
    const map = new Map<string, number>();
    for (const r of allRecordings) {
      for (const s of r.speakers) {
        map.set(s, (map.get(s) ?? 0) + 1);
      }
    }
    return map;
  }, [allRecordings]);

  const visibleVoices = useMemo(() => {
    const q = filter.trim().toLowerCase();
    if (!q) return voices;
    return voices.filter(
      (v) =>
        v.name.toLowerCase().includes(q) ||
        (v.role ?? "").toLowerCase().includes(q),
    );
  }, [filter, voices]);

  const selectedPerson = useMemo(
    () => voices.find((v) => v.name === selectedName) ?? null,
    [selectedName, voices],
  );

  const personRecordings = useMemo(() => {
    if (!selectedPerson) return [];
    return allRecordings.filter((r) => r.speakers.includes(selectedPerson.name));
  }, [allRecordings, selectedPerson]);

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
      setResetOwnerOpen(false);
      qc.invalidateQueries({ queryKey: ["owner-voice"] });
      qc.invalidateQueries({ queryKey: ["voices"] });
    },
    onError: (err) => setOwnerErr(String(err)),
  });

  const renameMut = useMutation({
    mutationFn: ({ oldName, newName }: { oldName: string; newName: string }) =>
      api.renameVoice(oldName, newName),
    onSuccess: (_data, vars) => {
      setCardError(null);
      if (selectedName === vars.oldName) {
        setSelectedName(vars.newName);
      }
      qc.invalidateQueries({ queryKey: ["voices"] });
    },
    onError: (err) => setCardError(String(err)),
  });

  const roleMut = useMutation({
    mutationFn: ({ name, role }: { name: string; role: string }) =>
      api.setVoiceRole(name, role.trim() || null),
    onSuccess: () => {
      setCardError(null);
      qc.invalidateQueries({ queryKey: ["voices"] });
    },
    onError: (err) => setCardError(String(err)),
  });

  const mergeMut = useMutation({
    mutationFn: ({ from, to }: { from: string; to: string }) =>
      api.mergeVoices(from, to),
    onSuccess: (_data, vars) => {
      setCardError(null);
      setMergeConfirm(null);
      setSelectedName(vars.to);
      qc.invalidateQueries({ queryKey: ["voices"] });
    },
    onError: (err) => {
      setMergeConfirm(null);
      setCardError(String(err));
    },
  });

  const deleteMut = useMutation({
    mutationFn: (name: string) => api.deleteVoice(name),
    onSuccess: (_data, name) => {
      setDeleteTarget(null);
      if (selectedName === name) setSelectedName(null);
      qc.invalidateQueries({ queryKey: ["voices"] });
    },
    onError: (err) => setCardError(String(err)),
  });

  const openPerson = (name: string, focusName = false) => {
    setCardError(null);
    setSelectedName(name);
    if (focusName) {
      setFocusNameSignal((n) => n + 1);
    }
  };

  const openRecording = (id: string) => {
    selectRecording(id);
    setSection("recordings");
  };

  const ownerEnrolled = Boolean(ownerQ.data?.enrolled);
  const ownerSamples = ownerQ.data?.sample_count ?? 0;

  return (
    <div className="relative flex h-full min-w-0 flex-1 overflow-hidden bg-background">
      {/* Основная колонка (до 960px по центру — как VoicesPane в 0.6.8) */}
      <main className="flex h-full min-w-0 flex-1 flex-col overflow-y-auto">
        <div
          data-tauri-drag-region
          className={`mx-auto flex w-full max-w-4xl flex-col gap-5 px-8 pb-10 ${
            isMac ? "pt-9" : "pt-6"
          }`}
        >
          {/* Шапка + поиск */}
          <header className="flex flex-wrap items-center justify-between gap-4">
            <div>
              <h1 className="text-xl font-semibold tracking-tight text-foreground">
                Голоса
              </h1>
              <p className="mt-0.5 text-xs text-muted">
                {voices.length === 0
                  ? "Пока никого"
                  : `${voices.length} ${pluralPeople(voices.length)}, узнаются автоматически`}
              </p>
            </div>

            {voices.length > 0 && (
              <div className="flex h-9 w-60 items-center gap-2 rounded-xl border border-border/75 bg-surface px-3 shadow-2xs focus-within:border-accent/60 focus-within:ring-2 focus-within:ring-accent/25">
                <Search className="h-3.5 w-3.5 shrink-0 text-muted" />
                <input
                  value={filter}
                  onChange={(e) => setFilter(e.target.value)}
                  placeholder="Найти человека"
                  aria-label="Найти человека"
                  className="w-full bg-transparent text-xs text-foreground outline-none placeholder:text-muted"
                />
                {filter && (
                  <button
                    type="button"
                    aria-label="Очистить поиск"
                    onClick={() => setFilter("")}
                    className="text-muted hover:text-foreground"
                  >
                    <X className="h-3.5 w-3.5" />
                  </button>
                )}
              </div>
            )}
          </header>

          {/* Карточка «Мой голос» (1-в-1 MyVoice из 0.6.8 на shadcn/ui) */}
          <section
            aria-label="Мой голос"
            className="flex flex-wrap items-center justify-between gap-4 rounded-2xl border border-border/75 bg-surface px-5 py-4 shadow-2xs"
          >
            <div className="flex min-w-0 flex-1 items-center gap-3.5">
              <span className="flex h-9 w-9 shrink-0 items-center justify-center rounded-full bg-accent/15 text-xs font-semibold text-accent">
                Вы
              </span>
              <div className="min-w-0">
                <div className="flex flex-wrap items-center gap-2">
                  <span className="text-sm font-semibold text-foreground">
                    Мой голос
                  </span>
                  <span
                    className={`rounded-md px-2 py-0.5 text-[11px] font-medium ${
                      ownerEnrolled
                        ? "bg-emerald-500/12 text-emerald-600 dark:text-emerald-400"
                        : "bg-surface-secondary text-muted"
                    }`}
                  >
                    {ownerEnrolled ? "Записан" : "Не записан"}
                  </span>
                </div>
                <p className="mt-0.5 text-xs leading-relaxed text-muted">
                  {ownerErr ? (
                    <span className="text-danger">{ownerErr}</span>
                  ) : ownerEnrolled ? (
                    `Образцов: ${ownerSamples}. Meet отличает ваш голос от людей рядом. Хранится только отпечаток голоса.`
                  ) : (
                    "Запишите образец (5 сек), чтобы Meet надёжно отличал ваш голос от людей рядом. Хранится только отпечаток голоса."
                  )}
                </p>
              </div>
            </div>

            <div className="flex shrink-0 items-center gap-1.5">
              <Button
                size="sm"
                variant={ownerEnrolled ? "outline" : "default"}
                disabled={enrollOwnerMut.isPending}
                className="h-8 gap-1.5 rounded-lg px-3.5 text-xs"
                onClick={() => enrollOwnerMut.mutate()}
              >
                {enrollOwnerMut.isPending ? (
                  <>
                    <Spinner size="sm" />
                    Слушаю 5 сек…
                  </>
                ) : (
                  <>
                    <Mic className="h-3.5 w-3.5" />
                    {ownerEnrolled ? "Перезаписать" : "Записать"}
                  </>
                )}
              </Button>

              {ownerEnrolled && (
                <DropdownMenu>
                  <DropdownMenuTrigger asChild>
                    <Button
                      size="icon-sm"
                      variant="ghost"
                      aria-label="Ещё: мой голос"
                      className="h-8 w-8 rounded-lg text-muted hover:text-foreground"
                    >
                      <MoreHorizontal className="h-4 w-4" />
                    </Button>
                  </DropdownMenuTrigger>
                  <DropdownMenuContent align="end" className="w-48">
                    <DropdownMenuItem
                      destructive
                      onSelect={() => setResetOwnerOpen(true)}
                    >
                      <Trash2 className="h-3.5 w-3.5" />
                      Удалить образец…
                    </DropdownMenuItem>
                  </DropdownMenuContent>
                </DropdownMenu>
              )}
            </div>
          </section>

          {/* Таблица людей (1-в-1 VoicesPane из 0.6.8 на shadcn/ui) */}
          {isLoading ? (
            <div className="flex h-44 items-center justify-center">
              <Spinner size="md" />
            </div>
          ) : voices.length === 0 ? (
            <div className="flex flex-col items-center justify-center gap-2 rounded-2xl border border-dashed border-border/75 py-16 text-center text-muted">
              <Users className="h-8 w-8 opacity-45" />
              <p className="text-sm font-medium text-foreground">База голосов пуста</p>
              <p className="max-w-sm text-xs leading-relaxed">
                Назовите спикеров в карточке записи — их голоса сохранятся здесь и будут узнаваться автоматически.
              </p>
            </div>
          ) : visibleVoices.length === 0 ? (
            <p className="py-10 text-center text-xs text-muted">
              Никого не нашлось ни по имени, ни по полю «Кто это»
            </p>
          ) : (
            <div className="overflow-hidden rounded-2xl border border-border/75 bg-surface shadow-2xs">
              <div className="overflow-x-auto">
                <table className="w-full border-collapse text-left text-xs">
                  <thead>
                    <tr className="border-b border-separator/75 bg-surface-secondary/50 text-[11px] font-semibold text-muted">
                      <th className="px-4 py-2.5">Человек</th>
                      <th className="px-3 py-2.5">Кто это</th>
                      <th className="px-3 py-2.5 text-right">Встреч</th>
                      <th className="px-3 py-2.5 text-right">Образцов</th>
                      <th className="w-1 px-2 py-2.5">
                        <span className="sr-only">Действия</span>
                      </th>
                    </tr>
                  </thead>
                  <tbody className="divide-y divide-separator/60">
                    {visibleVoices.map((v) => {
                      const isSelected = selectedName === v.name;
                      const meetings = meetingsCountBySpeaker.get(v.name) ?? 0;
                      return (
                        <tr
                          key={v.name}
                          onClick={() => openPerson(v.name)}
                          aria-selected={isSelected}
                          className={`cursor-pointer transition-colors ${
                            isSelected
                              ? "bg-accent/10"
                              : "hover:bg-surface-secondary/55"
                          }`}
                        >
                          <td className="px-4 py-2.5">
                            <div className="flex items-center gap-2.5">
                              <span
                                className={`flex h-8 w-8 shrink-0 items-center justify-center rounded-full text-xs font-semibold ${speakerBadgeClass(
                                  v.name,
                                )}`}
                              >
                                {v.name.slice(0, 1).toUpperCase()}
                              </span>
                              <span className="truncate font-medium text-foreground">
                                {v.name}
                              </span>
                            </div>
                          </td>
                          <td className="max-w-[240px] truncate px-3 py-2.5 text-muted">
                            {v.role || "—"}
                          </td>
                          <td className="px-3 py-2.5 text-right font-mono tabular-nums text-muted">
                            {meetings}
                          </td>
                          <td className="px-3 py-2.5 text-right font-mono tabular-nums text-muted">
                            {v.sample_count}
                          </td>
                          <td
                            className="px-3 py-2.5"
                            onClick={(e) => e.stopPropagation()}
                          >
                            <div className="flex items-center justify-end gap-1">
                              <Button
                                size="sm"
                                variant="ghost"
                                className="h-7 rounded-lg px-2 text-[11.5px] text-muted hover:text-foreground"
                                onClick={() => openPerson(v.name, true)}
                              >
                                Переименовать
                              </Button>
                              <DropdownMenu>
                                <DropdownMenuTrigger asChild>
                                  <Button
                                    size="icon-sm"
                                    variant="ghost"
                                    aria-label={`Ещё: ${v.name}`}
                                    className="h-7 w-7 rounded-lg text-muted hover:text-foreground"
                                  >
                                    <MoreHorizontal className="h-3.5 w-3.5" />
                                  </Button>
                                </DropdownMenuTrigger>
                                <DropdownMenuContent align="end" className="w-44">
                                  <DropdownMenuItem
                                    onSelect={() => openPerson(v.name, true)}
                                  >
                                    <Pencil className="h-3.5 w-3.5 text-muted" />
                                    Переименовать
                                  </DropdownMenuItem>
                                  <DropdownMenuItem
                                    destructive
                                    onSelect={() => setDeleteTarget(v.name)}
                                  >
                                    <Trash2 className="h-3.5 w-3.5" />
                                    Удалить…
                                  </DropdownMenuItem>
                                </DropdownMenuContent>
                              </DropdownMenu>
                            </div>
                          </td>
                        </tr>
                      );
                    })}
                  </tbody>
                </table>
              </div>
            </div>
          )}
        </div>
      </main>

      {/* Правая панель человека (1-в-1 PersonCard из 0.6.8 на shadcn/ui) */}
      {selectedPerson && (
        <PersonDetailPane
          person={selectedPerson}
          others={voices.filter((v) => v.name !== selectedPerson.name)}
          recordings={personRecordings}
          focusNameSignal={focusNameSignal}
          error={cardError}
          busy={renameMut.isPending || roleMut.isPending || mergeMut.isPending}
          onClose={() => setSelectedName(null)}
          onRename={(newName) =>
            renameMut.mutate({ oldName: selectedPerson.name, newName })
          }
          onSaveRole={(role) =>
            roleMut.mutate({ name: selectedPerson.name, role })
          }
          onMergeRequest={(to) =>
            setMergeConfirm({ from: selectedPerson.name, to })
          }
          onDeleteRequest={() => setDeleteTarget(selectedPerson.name)}
          onOpenRecording={openRecording}
        />
      )}

      <ConfirmDialog
        open={Boolean(deleteTarget)}
        onOpenChange={(open) => {
          if (!open) setDeleteTarget(null);
        }}
        title={`Удалить голос «${deleteTarget ?? ""}»?`}
        description="Образцы голоса будут удалены: в новых встречах этот человек больше не будет узнаваться автоматически."
        confirmLabel="Удалить голос"
        destructive
        pending={deleteMut.isPending}
        onConfirm={() => {
          if (deleteTarget) deleteMut.mutate(deleteTarget);
        }}
      />

      <ConfirmDialog
        open={Boolean(mergeConfirm)}
        onOpenChange={(open) => {
          if (!open) setMergeConfirm(null);
        }}
        title={`Объединить «${mergeConfirm?.from ?? ""}» с «${mergeConfirm?.to ?? ""}»?`}
        description={`Образцы голоса «${mergeConfirm?.from ?? ""}» перейдут к «${mergeConfirm?.to ?? ""}», а «${mergeConfirm?.from ?? ""}» исчезнет из базы голосов.`}
        confirmLabel="Объединить"
        pending={mergeMut.isPending}
        onConfirm={() => {
          if (mergeConfirm) mergeMut.mutate(mergeConfirm);
        }}
      />

      <ConfirmDialog
        open={resetOwnerOpen}
        onOpenChange={setResetOwnerOpen}
        title="Удалить записанный образец голоса?"
        description="Расшифровка перестанет отличать ваш голос с этого микрофона от голосов людей рядом, пока вы не запишете образец снова."
        confirmLabel="Удалить"
        destructive
        pending={deleteOwnerMut.isPending}
        onConfirm={() => deleteOwnerMut.mutate()}
      />
    </div>
  );
}

interface PersonDetailPaneProps {
  person: VoiceProfile;
  others: VoiceProfile[];
  recordings: {
    id: string;
    title: string;
    started_at: string;
    duration_s: number;
  }[];
  focusNameSignal: number;
  error: string | null;
  busy: boolean;
  onClose: () => void;
  onRename: (newName: string) => void;
  onSaveRole: (role: string) => void;
  onMergeRequest: (targetName: string) => void;
  onDeleteRequest: () => void;
  onOpenRecording: (id: string) => void;
}

function PersonDetailPane({
  person,
  others,
  recordings,
  focusNameSignal,
  error,
  busy,
  onClose,
  onRename,
  onSaveRole,
  onMergeRequest,
  onDeleteRequest,
  onOpenRecording,
}: PersonDetailPaneProps) {
  const [nameDraft, setNameDraft] = useState(person.name);
  const [roleDraft, setRoleDraft] = useState(person.role ?? "");
  const [roleSaved, setRoleSaved] = useState(false);
  const nameRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    setNameDraft(person.name);
    setRoleDraft(person.role ?? "");
    setRoleSaved(false);
  }, [person.name, person.role]);

  useEffect(() => {
    if (focusNameSignal > 0) {
      nameRef.current?.focus();
      nameRef.current?.select();
    }
  }, [focusNameSignal]);

  const commitName = () => {
    const clean = nameDraft.trim();
    if (!clean) {
      setNameDraft(person.name);
      return;
    }
    if (clean !== person.name) {
      onRename(clean);
    }
  };

  const commitRole = () => {
    const clean = roleDraft.trim();
    if (clean !== (person.role ?? "")) {
      onSaveRole(clean);
      setRoleSaved(true);
    }
  };

  return (
    <aside className="meet-drawer-enter absolute inset-y-0 right-0 z-20 flex h-full w-[340px] max-w-[90vw] shrink-0 flex-col border-l border-separator/80 bg-surface shadow-2xl xl:static xl:z-auto xl:bg-surface-secondary/35 xl:shadow-none">
      {/* Шапка панели */}
      <div className="flex items-start gap-3 border-b border-separator/70 px-4 py-4">
        <span
          className={`flex h-10 w-10 shrink-0 items-center justify-center rounded-full text-sm font-semibold ${speakerBadgeClass(
            person.name,
          )}`}
        >
          {person.name.slice(0, 1).toUpperCase()}
        </span>
        <div className="min-w-0 flex-1">
          <input
            ref={nameRef}
            aria-label="Имя спикера"
            value={nameDraft}
            onChange={(e) => setNameDraft(e.target.value)}
            onBlur={commitName}
            onKeyDown={(e) => {
              if (e.key === "Enter") e.currentTarget.blur();
              if (e.key === "Escape") {
                setNameDraft(person.name);
                e.currentTarget.blur();
              }
            }}
            className="w-full rounded-lg border border-transparent bg-transparent px-1.5 py-0.5 text-sm font-semibold text-foreground outline-none transition-colors hover:border-border/70 focus:border-accent/60 focus:bg-surface focus:ring-2 focus:ring-accent/20"
          />
          <p className="mt-0.5 px-1.5 text-[11px] text-muted">
            Образцов: {person.sample_count}
            {person.embedding_dim > 0 ? `, WeSpeaker ${person.embedding_dim}d` : ""}
          </p>
        </div>
        <button
          type="button"
          onClick={onClose}
          aria-label="Закрыть карточку человека"
          className="rounded-lg p-1 text-muted hover:bg-surface-secondary hover:text-foreground"
        >
          <X className="h-4 w-4" />
        </button>
      </div>

      {/* Тело панели */}
      <div className="flex-1 space-y-5 overflow-y-auto px-4 py-4">
        {/* Поле «Кто это» */}
        <div className="space-y-1.5">
          <div className="flex items-center justify-between">
            <label
              htmlFor="person-role-input"
              className="text-[11.5px] font-semibold text-muted"
            >
              Кто это
            </label>
            {roleSaved && (
              <span className="text-[11px] text-emerald-600 dark:text-emerald-400">
                Сохранено
              </span>
            )}
          </div>
          <input
            id="person-role-input"
            value={roleDraft}
            placeholder="Должность, команда или заметка для ИИ"
            onChange={(e) => {
              setRoleDraft(e.target.value);
              setRoleSaved(false);
            }}
            onBlur={commitRole}
            onKeyDown={(e) => {
              if (e.key === "Enter") e.currentTarget.blur();
              if (e.key === "Escape") {
                setRoleDraft(person.role ?? "");
                e.currentTarget.blur();
              }
            }}
            className="h-9 w-full rounded-xl border border-border/75 bg-surface px-3 text-xs text-foreground outline-none transition-colors placeholder:text-muted focus:border-accent/60 focus:ring-2 focus:ring-accent/20"
          />
        </div>

        {error && (
          <div className="rounded-xl border border-danger/35 bg-danger/10 px-3 py-2 text-xs text-danger">
            {error}
          </div>
        )}

        {/* Встречи с этим человеком */}
        <section className="space-y-2">
          <div className="flex items-center justify-between">
            <h3 className="text-[11.5px] font-semibold text-muted">Встречи</h3>
            <span className="font-mono text-[11px] tabular-nums text-muted">
              {recordings.length}
            </span>
          </div>
          {recordings.length === 0 ? (
            <p className="rounded-xl border border-border/60 bg-surface/60 px-3 py-4 text-center text-xs text-muted">
              Пока нет встреч в загруженном списке
            </p>
          ) : (
            <ul className="space-y-1.5">
              {recordings.slice(0, 12).map((rec) => (
                <li key={rec.id}>
                  <button
                    type="button"
                    onClick={() => onOpenRecording(rec.id)}
                    className="group flex w-full items-center justify-between gap-2 rounded-xl border border-border/60 bg-surface px-3 py-2 text-left transition-colors hover:border-accent/45 hover:bg-surface-secondary/50"
                  >
                    <div className="min-w-0">
                      <div className="truncate text-xs font-medium text-foreground">
                        {rec.title}
                      </div>
                      <div className="mt-0.5 flex items-center gap-2 text-[11px] text-muted">
                        <span>{formatDateTime(rec.started_at)}</span>
                        <span className="font-mono tabular-nums">
                          {formatShortDuration(rec.duration_s)}
                        </span>
                      </div>
                    </div>
                    <ChevronRight className="h-3.5 w-3.5 shrink-0 text-muted transition-transform group-hover:translate-x-0.5 group-hover:text-foreground" />
                  </button>
                </li>
              ))}
            </ul>
          )}
        </section>
      </div>

      {/* Нижняя зона: объединить с другим голосом + удалить */}
      <div className="space-y-2 border-t border-separator/70 bg-surface px-4 py-3">
        {others.length > 0 && (
          <SelectField
            aria-label="Объединить с другим голосом"
            placeholder="Объединить с…"
            value=""
            disabled={busy}
            icon={<GitMerge className="h-3.5 w-3.5" />}
            onValueChange={(target) => {
              if (target) onMergeRequest(target);
            }}
            options={others.map((o) => ({ value: o.name, label: o.name }))}
            className="w-full"
          />
        )}
        <Button
          size="sm"
          variant="destructive"
          disabled={busy}
          className="h-8 w-full gap-1.5 rounded-xl text-xs"
          onClick={onDeleteRequest}
        >
          <Trash2 className="h-3.5 w-3.5" />
          Удалить голос
        </Button>
      </div>
    </aside>
  );
}
