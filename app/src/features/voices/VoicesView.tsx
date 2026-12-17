import { useEffect, useMemo, useRef, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  ArrowDown,
  ArrowUp,
  ArrowUpDown,
  Camera,
  ChevronRight,
  ExternalLink,
  GitMerge,
  Mic,
  MoreHorizontal,
  Pencil,
  Play,
  Search,
  Sparkles,
  Square,
  Trash2,
  Users,
  X,
} from "lucide-react";
import { Button } from "../../components/ui/button";
import { ConfirmDialog } from "../../components/ui/confirm-dialog";
import { InfoTip } from "../../components/ui/info-tip";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "../../components/ui/dropdown-menu";
import { SelectField } from "../../components/ui/select";
import { Spinner } from "../../components/ui/spinner";
import { Tooltip, TooltipContent, TooltipTrigger } from "../../components/ui/tooltip";
import {
  formatDateTime,
  formatShortDuration,
  speakerBadgeClass,
} from "../../lib/format";
import { api, voiceAvatarUrl, voiceSampleUrl } from "../../lib/ipc";
import { useUiStore } from "../../lib/store";
import type { VoiceProfile } from "../../lib/types";
import { OwnerVoiceDialog } from "./OwnerVoiceDialog";

interface Props {
  isMac: boolean;
}

type SortField = "name" | "meetings" | "samples";
type SortDir = "asc" | "desc";

const PANE_WIDTH_KEY = "meet.voices.pane.width";

function loadInitialPaneWidth(): number {
  try {
    const v = Number(localStorage.getItem(PANE_WIDTH_KEY));
    if (Number.isFinite(v) && v >= 300 && v <= 560) return v;
  } catch {
    // ignore
  }
  return 360;
}

function pluralPeople(n: number): string {
  const mod10 = n % 10;
  const mod100 = n % 100;
  if (mod10 === 1 && mod100 !== 11) return "человек";
  if (mod10 >= 2 && mod10 <= 4 && (mod100 < 12 || mod100 > 14)) return "человека";
  return "человек";
}

const VOICE_LAST_DATE_FMT = new Intl.DateTimeFormat("ru-RU", {
  day: "numeric",
  month: "short",
  year: "numeric",
});

function formatLastDate(raw: string | null): string | null {
  if (!raw) return null;
  const d = new Date(raw);
  if (Number.isNaN(d.getTime())) return raw;
  return VOICE_LAST_DATE_FMT.format(d);
}

/**
 * Экран «Голоса» (1-в-1 структура VoicesPane + MyVoice + PersonCard из 0.6.8 на shadcn/ui):
 * центрированная колонка (шапка, блок «Мой голос», сортируемая таблица людей) и правая панель с ресайзом.
 */
export function VoicesView({ isMac }: Props) {
  const qc = useQueryClient();
  const selectRecording = useUiStore((s) => s.selectRecording);
  const setSection = useUiStore((s) => s.setSection);
  const setSpeakerFilter = useUiStore((s) => s.setSpeakerFilter);
  const resetFilters = useUiStore((s) => s.resetFilters);
  const commandPaletteOpen = useUiStore((s) => s.commandPaletteOpen);
  const showToast = useUiStore((s) => s.showToast);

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

  const bootstrapQ = useQuery({
    queryKey: ["bootstrap"],
    queryFn: api.getBootstrap,
    staleTime: Infinity,
  });
  const mediaPort = bootstrapQ.data?.media_port ?? 0;
  const mediaToken = bootstrapQ.data?.media_token ?? "";
  const [avatarRev, setAvatarRev] = useState(0);

  const [filter, setFilter] = useState("");
  const [sortField, setSortField] = useState<SortField>("samples");
  const [sortDir, setSortDir] = useState<SortDir>("desc");
  const [selectedName, setSelectedName] = useState<string | null>(null);
  const [focusNameSignal, setFocusNameSignal] = useState(0);
  const [focusMergeSignal, setFocusMergeSignal] = useState(0);
  const [ownerErr, setOwnerErr] = useState<string | null>(null);
  const [ownerDialogOpen, setOwnerDialogOpen] = useState(false);
  const [resetOwnerOpen, setResetOwnerOpen] = useState(false);
  const [deleteTarget, setDeleteTarget] = useState<string | null>(null);
  const [mergeConfirm, setMergeConfirm] = useState<{ from: string; to: string } | null>(
    null,
  );
  const [cardError, setCardError] = useState<string | null>(null);
  const [paneWidth, setPaneWidth] = useState<number>(loadInitialPaneWidth);
  const [resizingPane, setResizingPane] = useState(false);
  const paneWidthRef = useRef(paneWidth);
  paneWidthRef.current = paneWidth;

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
    const base = !q
      ? [...voices]
      : voices.filter(
          (v) =>
            v.name.toLowerCase().includes(q) ||
            (v.role ?? "").toLowerCase().includes(q),
        );

    const mul = sortDir === "asc" ? 1 : -1;
    base.sort((a, b) => {
      if (sortField === "name") {
        return a.name.localeCompare(b.name, "ru") * mul;
      }
      if (sortField === "meetings") {
        const ma = meetingsCountBySpeaker.get(a.name) ?? 0;
        const mb = meetingsCountBySpeaker.get(b.name) ?? 0;
        if (ma !== mb) return (ma - mb) * mul;
        return a.name.localeCompare(b.name, "ru");
      }
      if (a.sample_count !== b.sample_count) {
        return (a.sample_count - b.sample_count) * mul;
      }
      return a.name.localeCompare(b.name, "ru");
    });
    return base;
  }, [filter, meetingsCountBySpeaker, sortDir, sortField, voices]);

  const selectedPerson = useMemo(
    () => voices.find((v) => v.name === selectedName) ?? null,
    [selectedName, voices],
  );

  const personRecordings = useMemo(() => {
    if (!selectedPerson) return [];
    return allRecordings.filter((r) => r.speakers.includes(selectedPerson.name));
  }, [allRecordings, selectedPerson]);

  const deleteOwnerMut = useMutation({
    mutationFn: () => api.deleteOwnerVoice(),
    onSuccess: () => {
      setOwnerErr(null);
      setResetOwnerOpen(false);
      qc.invalidateQueries({ queryKey: ["owner-voice"] });
      qc.invalidateQueries({ queryKey: ["voices"] });
      showToast("Образец вашего голоса удалён", "success");
    },
    onError: (err) => setOwnerErr(String(err)),
  });

  const deriveOwnerMut = useMutation({
    mutationFn: () => api.deriveOwnerVoice(),
    onSuccess: () => {
      setOwnerErr(null);
      qc.invalidateQueries({ queryKey: ["owner-voice"] });
      showToast("Образец вашего голоса извлечён из записей", "success");
    },
    onError: (err) => setOwnerErr(String(err)),
  });

  const setAvatarMut = useMutation({
    mutationFn: (name: string) => api.pickAndSetVoiceAvatar(name),
    onSuccess: (changed) => {
      if (changed) {
        setAvatarRev((r) => r + 1);
        qc.invalidateQueries({ queryKey: ["voices"] });
        showToast("Фотография обновлена", "success");
      }
    },
    onError: (err) => setCardError(String(err)),
  });

  const deleteAvatarMut = useMutation({
    mutationFn: (name: string) => api.deleteVoiceAvatar(name),
    onSuccess: () => {
      setAvatarRev((r) => r + 1);
      qc.invalidateQueries({ queryKey: ["voices"] });
      showToast("Фотография удалена", "success");
    },
    onError: (err) => setCardError(String(err)),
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
      qc.invalidateQueries({ queryKey: ["recordings-for-voices"] });
      qc.invalidateQueries({ queryKey: ["recordings"] });
      showToast(`Профиль переименован в «${vars.newName}»`, "success");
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
      qc.invalidateQueries({ queryKey: ["recordings-for-voices"] });
      qc.invalidateQueries({ queryKey: ["recordings"] });
      showToast(`Голоса «${vars.from}» и «${vars.to}» объединены`, "success");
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
      showToast(`Голос «${name}» удалён`, "success");
    },
    onError: (err) => setCardError(String(err)),
  });

  // Перетаскивание левой границы правой панели человека (PaneResizer)
  useEffect(() => {
    if (!resizingPane) return;
    const onMove = (e: MouseEvent) => {
      const next = Math.min(560, Math.max(300, Math.round(window.innerWidth - e.clientX)));
      paneWidthRef.current = next;
      setPaneWidth(next);
    };
    const onUp = () => {
      setResizingPane(false);
      try {
        localStorage.setItem(PANE_WIDTH_KEY, String(paneWidthRef.current));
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
  }, [resizingPane]);

  const anyDialogOpen =
    commandPaletteOpen ||
    ownerDialogOpen ||
    resetOwnerOpen ||
    Boolean(deleteTarget) ||
    Boolean(mergeConfirm);

  // Клавиатурная навигация ↑/↓ по таблице и Esc для закрытия правой панели
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (anyDialogOpen) return;
      if (document.querySelector('[role="dialog"], [role="alertdialog"]')) return;

      const target = e.target as HTMLElement | null;
      if (
        target &&
        (target.tagName === "INPUT" ||
          target.tagName === "TEXTAREA" ||
          target.isContentEditable)
      ) {
        return;
      }
      if (e.metaKey || e.ctrlKey || e.altKey) return;

      if (e.key === "Escape" && selectedName) {
        e.preventDefault();
        setSelectedName(null);
        return;
      }

      if (visibleVoices.length === 0) return;

      if (e.key === "ArrowDown") {
        e.preventDefault();
        const cur = visibleVoices.findIndex((v) => v.name === selectedName);
        const next = cur < visibleVoices.length - 1 ? cur + 1 : 0;
        setSelectedName(visibleVoices[next].name);
      } else if (e.key === "ArrowUp") {
        e.preventDefault();
        const cur = visibleVoices.findIndex((v) => v.name === selectedName);
        const prev = cur > 0 ? cur - 1 : visibleVoices.length - 1;
        setSelectedName(visibleVoices[prev].name);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [anyDialogOpen, selectedName, visibleVoices]);

  const toggleSort = (field: SortField) => {
    if (sortField === field) {
      setSortDir((d) => (d === "asc" ? "desc" : "asc"));
    } else {
      setSortField(field);
      setSortDir(field === "name" ? "asc" : "desc");
    }
  };

  const renderSortIcon = (field: SortField) => {
    if (sortField !== field) {
      return <ArrowUpDown className="h-3 w-3 opacity-45" />;
    }
    return sortDir === "asc" ? (
      <ArrowUp className="h-3 w-3 text-accent" />
    ) : (
      <ArrowDown className="h-3 w-3 text-accent" />
    );
  };

  const openPerson = (name: string, intent?: "rename" | "merge") => {
    setCardError(null);
    setSelectedName(name);
    if (intent === "rename") {
      setFocusNameSignal((n) => n + 1);
    } else if (intent === "merge") {
      setFocusMergeSignal((n) => n + 1);
    }
  };

  const openRecording = (id: string) => {
    selectRecording(id);
    setSection("recordings");
  };

  const openAllMeetingsForPerson = (name: string) => {
    resetFilters();
    setSpeakerFilter(name);
    selectRecording(null);
    setSection("recordings");
  };

  const ownerEnrolled = Boolean(ownerQ.data?.enrolled);
  const ownerSamples = ownerQ.data?.sample_count ?? 0;

  return (
    <div className="relative flex h-full min-w-0 flex-1 overflow-hidden bg-background">
      {/* Основная колонка (до 960px по центру — как VoicesPane в 0.6.8) */}
      <main className="meet-panel-enter flex h-full min-w-0 flex-1 flex-col overflow-y-auto">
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
            className="flex flex-col gap-3 rounded-2xl border border-border/75 bg-surface px-5 py-4 shadow-2xs"
          >
            <div className="flex flex-wrap items-center justify-between gap-4">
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
                <Tooltip>
                  <TooltipTrigger asChild>
                    <Button
                      size="sm"
                      variant="secondary"
                      disabled={deriveOwnerMut.isPending}
                      className="h-8 gap-1.5 rounded-lg px-3 text-xs"
                      onClick={() => deriveOwnerMut.mutate()}
                    >
                      {deriveOwnerMut.isPending ? (
                        <Spinner size="sm" className="h-3.5 w-3.5" />
                      ) : (
                        <Sparkles className="h-3.5 w-3.5 text-accent" />
                      )}
                      Из прошлых записей
                    </Button>
                  </TooltipTrigger>
                  <TooltipContent side="bottom">
                    Собрать эталон вашего голоса автоматически из дорожки микрофона в прошлых встречах
                  </TooltipContent>
                </Tooltip>
                <Button
                  size="sm"
                  variant={ownerEnrolled ? "outline" : "default"}
                  className="h-8 gap-1.5 rounded-lg px-3.5 text-xs"
                  onClick={() => setOwnerDialogOpen(true)}
                >
                  <Mic className="h-3.5 w-3.5" />
                  {ownerEnrolled ? "Перезаписать" : "Записать"}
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
            <div className="flex flex-col items-center gap-2.5 py-10 text-center">
              <p className="text-xs text-muted">
                Никого не нашлось ни по имени, ни по полю «Кто это»
              </p>
              <Button
                size="sm"
                variant="secondary"
                className="h-7 rounded-lg px-3 text-xs"
                onClick={() => setFilter("")}
              >
                Сбросить поиск
              </Button>
            </div>
          ) : (
            <div className="overflow-hidden rounded-2xl border border-border/75 bg-surface shadow-2xs">
              <div className="overflow-x-auto">
                <table className="w-full border-collapse text-left text-xs">
                  <thead>
                    <tr className="border-b border-separator/75 bg-surface-secondary/50 text-[11px] font-semibold text-muted">
                      <th className="px-4 py-2.5">
                        <button
                          type="button"
                          onClick={() => toggleSort("name")}
                          className="inline-flex items-center gap-1 transition-colors hover:text-foreground"
                        >
                          Человек
                          {renderSortIcon("name")}
                        </button>
                      </th>
                      <th className="px-3 py-2.5">Кто это</th>
                      <th className="px-3 py-2.5 text-right">
                        <button
                          type="button"
                          onClick={() => toggleSort("meetings")}
                          className="inline-flex items-center gap-1 transition-colors hover:text-foreground"
                        >
                          Встреч
                          {renderSortIcon("meetings")}
                        </button>
                      </th>
                      <th className="px-3 py-2.5 text-right">
                        <button
                          type="button"
                          onClick={() => toggleSort("samples")}
                          className="inline-flex items-center gap-1 transition-colors hover:text-foreground"
                        >
                          Образцов
                          {renderSortIcon("samples")}
                        </button>
                      </th>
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
                              {v.has_avatar && mediaPort > 0 ? (
                                <img
                                  src={voiceAvatarUrl(mediaPort, mediaToken, v.name, avatarRev)}
                                  alt={v.name}
                                  className="h-8 w-8 shrink-0 rounded-full object-cover ring-1 ring-border/60"
                                />
                              ) : (
                                <span
                                  className={`flex h-8 w-8 shrink-0 items-center justify-center rounded-full text-xs font-semibold ${speakerBadgeClass(
                                    v.name,
                                  )}`}
                                >
                                  {v.name.slice(0, 1).toUpperCase()}
                                </span>
                              )}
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
                                onClick={() => openPerson(v.name, "rename")}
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
                                <DropdownMenuContent align="end" className="w-48">
                                  <DropdownMenuItem
                                    onSelect={() => openPerson(v.name, "rename")}
                                  >
                                    <Pencil className="h-3.5 w-3.5 text-muted" />
                                    Переименовать
                                  </DropdownMenuItem>
                                  {voices.length > 1 && (
                                    <DropdownMenuItem
                                      onSelect={() => openPerson(v.name, "merge")}
                                    >
                                      <GitMerge className="h-3.5 w-3.5 text-muted" />
                                      Объединить с…
                                    </DropdownMenuItem>
                                  )}
                                  <DropdownMenuSeparator />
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

      {/* Правая панель человека (1-в-1 PersonCard из 0.6.8 на shadcn/ui с ресайзом) */}
      {selectedPerson && (
        <PersonDetailPane
          person={selectedPerson}
          others={voices.filter((v) => v.name !== selectedPerson.name)}
          recordings={personRecordings}
          mediaPort={mediaPort}
          mediaToken={mediaToken}
          avatarRev={avatarRev}
          width={paneWidth}
          resizing={resizingPane}
          onStartResize={() => setResizingPane(true)}
          focusNameSignal={focusNameSignal}
          focusMergeSignal={focusMergeSignal}
          error={cardError}
          busy={
            renameMut.isPending ||
            roleMut.isPending ||
            mergeMut.isPending ||
            setAvatarMut.isPending ||
            deleteAvatarMut.isPending
          }
          onClose={() => setSelectedName(null)}
          onRename={(newName) =>
            renameMut.mutate({ oldName: selectedPerson.name, newName })
          }
          onSaveRole={(role) =>
            roleMut.mutate({ name: selectedPerson.name, role })
          }
          onPickAvatar={() => setAvatarMut.mutate(selectedPerson.name)}
          onDeleteAvatar={() => deleteAvatarMut.mutate(selectedPerson.name)}
          onMergeRequest={(to) =>
            setMergeConfirm({ from: selectedPerson.name, to })
          }
          onDeleteRequest={() => setDeleteTarget(selectedPerson.name)}
          onOpenRecording={openRecording}
          onOpenAllMeetings={() => openAllMeetingsForPerson(selectedPerson.name)}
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

      <OwnerVoiceDialog
        open={ownerDialogOpen}
        enrolled={ownerEnrolled}
        sampleCount={ownerSamples}
        onOpenChange={setOwnerDialogOpen}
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
  mediaPort: number;
  mediaToken: string;
  avatarRev: number;
  width: number;
  resizing: boolean;
  onStartResize: () => void;
  focusNameSignal: number;
  focusMergeSignal: number;
  error: string | null;
  busy: boolean;
  onClose: () => void;
  onRename: (newName: string) => void;
  onSaveRole: (role: string) => void;
  onPickAvatar: () => void;
  onDeleteAvatar: () => void;
  onMergeRequest: (targetName: string) => void;
  onDeleteRequest: () => void;
  onOpenRecording: (id: string) => void;
  onOpenAllMeetings: () => void;
}

function PersonDetailPane({
  person,
  others,
  recordings,
  mediaPort,
  mediaToken,
  avatarRev,
  width,
  resizing,
  onStartResize,
  focusNameSignal,
  focusMergeSignal,
  error,
  busy,
  onClose,
  onRename,
  onSaveRole,
  onPickAvatar,
  onDeleteAvatar,
  onMergeRequest,
  onDeleteRequest,
  onOpenRecording,
  onOpenAllMeetings,
}: PersonDetailPaneProps) {
  const [nameDraft, setNameDraft] = useState(person.name);
  const [roleDraft, setRoleDraft] = useState(person.role ?? "");
  const [roleSaved, setRoleSaved] = useState(false);
  const [showAllMeetings, setShowAllMeetings] = useState(false);
  const [mergeSelectKey, setMergeSelectKey] = useState(0);
  const [playingSample, setPlayingSample] = useState(false);
  const [sampleErr, setSampleErr] = useState<string | null>(null);
  const sampleAudioRef = useRef<HTMLAudioElement | null>(null);
  const nameRef = useRef<HTMLInputElement>(null);
  const mergeBoxRef = useRef<HTMLDivElement>(null);
  const nameCancelledRef = useRef(false);
  const roleCancelledRef = useRef(false);

  const stopSample = () => {
    if (sampleAudioRef.current) {
      sampleAudioRef.current.pause();
      sampleAudioRef.current.src = "";
      sampleAudioRef.current = null;
    }
    setPlayingSample(false);
  };

  useEffect(() => {
    setNameDraft(person.name);
    setRoleDraft(person.role ?? "");
    setRoleSaved(false);
    setShowAllMeetings(false);
    setSampleErr(null);
    stopSample();
    nameCancelledRef.current = false;
    roleCancelledRef.current = false;
    return () => stopSample();
  }, [person.name, person.role]);

  const toggleSamplePlayback = () => {
    if (playingSample) {
      stopSample();
      return;
    }
    if (mediaPort <= 0) {
      setSampleErr("Прослушивание доступно в настольном приложении");
      return;
    }
    setSampleErr(null);
    const audio = new Audio(voiceSampleUrl(mediaPort, mediaToken, person.name));
    sampleAudioRef.current = audio;
    setPlayingSample(true);
    audio.onended = () => setPlayingSample(false);
    audio.onerror = () => {
      setPlayingSample(false);
      setSampleErr("Не удалось найти чистый фрагмент речи в записях");
    };
    audio.play().catch(() => {
      setPlayingSample(false);
      setSampleErr("Не удалось воспроизвести образец голоса");
    });
  };

  useEffect(() => {
    if (focusNameSignal > 0) {
      nameRef.current?.focus();
      nameRef.current?.select();
    }
  }, [focusNameSignal]);

  useEffect(() => {
    if (focusMergeSignal > 0) {
      const btn = mergeBoxRef.current?.querySelector<HTMLButtonElement>(
        'button[role="combobox"]',
      );
      btn?.focus();
      btn?.scrollIntoView({ block: "nearest" });
    }
  }, [focusMergeSignal]);

  const commitName = () => {
    if (nameCancelledRef.current) {
      nameCancelledRef.current = false;
      setNameDraft(person.name);
      return;
    }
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
    if (roleCancelledRef.current) {
      roleCancelledRef.current = false;
      setRoleDraft(person.role ?? "");
      return;
    }
    const clean = roleDraft.trim();
    if (clean !== (person.role ?? "")) {
      onSaveRole(clean);
      setRoleSaved(true);
    }
  };

  const lastDateLabel = formatLastDate(person.last_date);
  const shownRecordings = showAllMeetings ? recordings : recordings.slice(0, 12);

  return (
    <>
      <div
        aria-hidden="true"
        onClick={onClose}
        className="meet-fade-in fixed inset-0 z-10 bg-black/35 backdrop-blur-[1px] lg:hidden"
      />
      <aside
        style={{ width: `${width}px` }}
        className="meet-drawer-enter absolute inset-y-0 right-0 z-20 flex h-full max-w-[90vw] shrink-0 flex-col border-l border-separator/80 bg-surface shadow-2xl lg:static lg:z-auto lg:bg-surface-secondary/35 lg:shadow-none"
      >
      {/* Ручка изменения ширины панели */}
      <div
        role="separator"
        aria-orientation="vertical"
        aria-label="Изменить ширину панели человека"
        onMouseDown={(e) => {
          e.preventDefault();
          onStartResize();
        }}
        className={`absolute left-0 top-0 z-10 hidden h-full w-1.5 cursor-col-resize transition-colors lg:block ${
          resizing ? "bg-accent/60" : "hover:bg-accent/35"
        }`}
      />

      {/* Шапка панели */}
      <div className="flex items-start gap-3 border-b border-separator/70 px-4 py-4">
        <Tooltip>
          <TooltipTrigger asChild>
            <button
              type="button"
              disabled={busy}
              onClick={onPickAvatar}
              aria-label="Сменить фото"
              className="group relative flex h-10 w-10 shrink-0 items-center justify-center overflow-hidden rounded-full ring-1 ring-border/60 transition-opacity hover:opacity-90"
            >
              {person.has_avatar && mediaPort > 0 ? (
                <img
                  src={voiceAvatarUrl(mediaPort, mediaToken, person.name, avatarRev)}
                  alt={person.name}
                  className="h-full w-full object-cover"
                />
              ) : (
                <span
                  className={`flex h-full w-full items-center justify-center text-sm font-semibold ${speakerBadgeClass(
                    person.name,
                  )}`}
                >
                  {person.name.slice(0, 1).toUpperCase()}
                </span>
              )}
              <span className="absolute inset-0 flex items-center justify-center bg-black/45 text-white opacity-0 transition-opacity group-hover:opacity-100">
                <Camera className="h-3.5 w-3.5" />
              </span>
            </button>
          </TooltipTrigger>
          <TooltipContent side="bottom">Загрузить фото (PNG, JPG или WebP)</TooltipContent>
        </Tooltip>
        <div className="min-w-0 flex-1">
          <input
            ref={nameRef}
            aria-label="Имя спикера"
            value={nameDraft}
            onChange={(e) => setNameDraft(e.target.value)}
            onBlur={commitName}
            onKeyDown={(e) => {
              if (e.key === "Enter") {
                e.preventDefault();
                e.currentTarget.blur();
              } else if (e.key === "Escape") {
                e.preventDefault();
                e.stopPropagation();
                nameCancelledRef.current = true;
                setNameDraft(person.name);
                e.currentTarget.blur();
              }
            }}
            className="w-full rounded-lg border border-transparent bg-transparent px-1.5 py-0.5 text-sm font-semibold text-foreground outline-none transition-colors hover:border-border/70 focus:border-accent/60 focus:bg-surface focus:ring-2 focus:ring-accent/20"
          />
          <div className="mt-0.5 flex items-center gap-1.5 px-1.5 text-[11px] text-muted">
            <span>
              Образцов: {person.sample_count}
              {lastDateLabel ? `, обновлён ${lastDateLabel}` : ""}
            </span>
            <InfoTip
              side="bottom"
              text="Чем больше встреч с этим человеком, тем точнее Meet узнаёт его голос."
            />
          </div>
        </div>
        <Tooltip>
          <TooltipTrigger asChild>
            <button
              type="button"
              onClick={onClose}
              aria-label="Закрыть карточку человека"
              className="rounded-lg p-1 text-muted hover:bg-surface-secondary hover:text-foreground"
            >
              <X className="h-4 w-4" />
            </button>
          </TooltipTrigger>
          <TooltipContent side="left">Закрыть (Esc)</TooltipContent>
        </Tooltip>
      </div>

      {/* Тело панели */}
      <div className="flex-1 space-y-5 overflow-y-auto px-4 py-4">
        {/* Прослушивание образца голоса и управление фото */}
        <div className="flex flex-wrap items-center gap-2">
          <Button
            size="sm"
            variant={playingSample ? "default" : "secondary"}
            disabled={recordings.length === 0}
            onClick={toggleSamplePlayback}
            className="h-7.5 gap-1.5 rounded-lg px-2.5 text-xs"
          >
            {playingSample ? (
              <>
                <Square className="h-3 w-3 fill-current" />
                Остановить
              </>
            ) : (
              <>
                <Play className="h-3 w-3 fill-current" />
                Прослушать голос
              </>
            )}
          </Button>
          <Button
            size="sm"
            variant="ghost"
            disabled={busy}
            onClick={onPickAvatar}
            className="h-7.5 gap-1.5 rounded-lg px-2.5 text-xs text-muted hover:text-foreground"
          >
            <Camera className="h-3 w-3" />
            {person.has_avatar ? "Сменить фото" : "Добавить фото"}
          </Button>
          {person.has_avatar && (
            <Button
              size="sm"
              variant="ghost"
              disabled={busy}
              onClick={onDeleteAvatar}
              className="h-7.5 rounded-lg px-2 text-xs text-muted hover:text-danger"
            >
              Убрать фото
            </Button>
          )}
        </div>
        {sampleErr && (
          <p className="text-[11px] text-amber-600 dark:text-amber-400">{sampleErr}</p>
        )}

        {/* Поле «Кто это» */}
        <div className="space-y-1.5">
          <div className="flex items-center justify-between">
            <div className="flex items-center gap-1.5">
              <label
                htmlFor="person-role-input"
                className="text-[11.5px] font-semibold text-muted"
              >
                Кто это
              </label>
              <InfoTip
                side="top"
                text="Подпись отображается рядом с именем в расшифровке и помогает ИИ лучше понимать роли участников."
              />
            </div>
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
              if (e.key === "Enter") {
                e.preventDefault();
                e.currentTarget.blur();
              } else if (e.key === "Escape") {
                e.preventDefault();
                e.stopPropagation();
                roleCancelledRef.current = true;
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
          <div className="flex items-center justify-between gap-2">
            <div className="flex items-center gap-1.5">
              <h3 className="text-[11.5px] font-semibold text-muted">Встречи</h3>
              <span className="font-mono text-[11px] tabular-nums text-muted">
                {recordings.length}
              </span>
            </div>
            {recordings.length > 0 && (
              <button
                type="button"
                onClick={onOpenAllMeetings}
                className="inline-flex items-center gap-1 text-[11px] font-medium text-accent transition-opacity hover:underline"
              >
                Открыть в списке
                <ExternalLink className="h-3 w-3" />
              </button>
            )}
          </div>
          {recordings.length === 0 ? (
            <p className="rounded-xl border border-border/60 bg-surface/60 px-3 py-4 text-center text-xs text-muted">
              Пока нет встреч в загруженном списке
            </p>
          ) : (
            <>
              <ul className="space-y-1.5">
                {shownRecordings.map((rec) => (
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
              {!showAllMeetings && recordings.length > 12 && (
                <Button
                  size="sm"
                  variant="ghost"
                  className="h-7 w-full rounded-lg text-xs text-muted hover:text-foreground"
                  onClick={() => setShowAllMeetings(true)}
                >
                  Показать все ({recordings.length})
                </Button>
              )}
            </>
          )}
        </section>
      </div>

      {/* Нижняя зона: объединить с другим голосом + удалить */}
      <div
        ref={mergeBoxRef}
        className="space-y-2 border-t border-separator/70 bg-surface px-4 py-3"
      >
        {others.length > 0 && (
          <SelectField
            key={mergeSelectKey}
            aria-label="Объединить с другим голосом"
            placeholder="Объединить с…"
            value=""
            disabled={busy}
            icon={<GitMerge className="h-3.5 w-3.5" />}
            onValueChange={(target) => {
              if (target) {
                onMergeRequest(target);
                setMergeSelectKey((k) => k + 1);
              }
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
    </>
  );
}
