import { useMemo, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Calendar,
  Check,
  Circle,
  EyeOff,
  ListChecks,
  Play,
  Plus,
  Search,
  Sparkles,
  Trash2,
  User,
  X,
} from "lucide-react";
import { Button } from "../../components/ui/button";
import { SelectField } from "../../components/ui/select";
import { formatDateTime, formatDuration } from "../../lib/format";
import { api } from "../../lib/ipc";
import { playClock, useUiStore } from "../../lib/store";
import type { ActionItem, GroupDef } from "../../lib/types";

type StatusTab = "open" | "done" | "all";
type ScopeTab = "all" | "mine" | "others";

interface Props {
  ownerName: string;
}

export function TasksView({ ownerName }: Props) {
  const qc = useQueryClient();
  const setSection = useUiStore((s) => s.setSection);
  const selectRecording = useUiStore((s) => s.selectRecording);
  const setCardTab = useUiStore((s) => s.setCardTab);
  const setPendingAssistantPrompt = useUiStore((s) => s.setPendingAssistantPrompt);
  const showToast = useUiStore((s) => s.showToast);

  const [statusTab, setStatusTab] = useState<StatusTab>("open");
  const [scopeTab, setScopeTab] = useState<ScopeTab>("all");
  const [search, setSearch] = useState("");
  const [whoFilter, setWhoFilter] = useState<string>("__all__");
  const [groupFilter, setGroupFilter] = useState<string>("__all__");

  const [adding, setAdding] = useState(false);
  const [newWho, setNewWho] = useState("Вы");
  const [newWhat, setNewWhat] = useState("");
  const [newDue, setNewDue] = useState("");

  const { data: allItems = [], isLoading } = useQuery({
    queryKey: ["action-items", "all", ownerName],
    queryFn: () =>
      api.listActionItems({
        status: "all",
        scope: "all",
        owner_name: ownerName || null,
      }),
    staleTime: 15_000,
  });

  const { data: groups = [] } = useQuery<GroupDef[]>({
    queryKey: ["groups"],
    queryFn: api.listGroups,
    staleTime: 60_000,
  });

  const statusMut = useMutation({
    mutationFn: ({ id, status }: { id: string; status: "open" | "done" | "dismissed" }) =>
      api.setActionItemStatus(id, status),
    onSuccess: () => {
      qc.invalidateQueries({ queryKey: ["action-items"] });
    },
    onError: (err) => showToast(`Не удалось обновить статус задачи: ${String(err)}`, "error"),
  });

  const addMut = useMutation({
    mutationFn: () =>
      api.addManualActionItem(
        newWho.trim() || "Вы",
        newWhat.trim(),
        newDue.trim() || null,
        null,
        groupFilter !== "__all__" ? groupFilter : null,
      ),
    onSuccess: () => {
      setNewWhat("");
      setNewDue("");
      setAdding(false);
      qc.invalidateQueries({ queryKey: ["action-items"] });
      showToast("Задача добавлена", "success");
    },
    onError: (err) => showToast(`Не удалось добавить задачу: ${String(err)}`, "error"),
  });

  const deleteMut = useMutation({
    mutationFn: (id: string) => api.deleteManualActionItem(id),
    onSuccess: () => {
      qc.invalidateQueries({ queryKey: ["action-items"] });
      showToast("Задача удалена", "info");
    },
    onError: (err) => showToast(`Не удалось удалить задачу: ${String(err)}`, "error"),
  });

  const ownerNorm = ownerName.trim().toLowerCase();
  const ownerWords = ownerNorm.split(/\s+/).filter(Boolean);
  const isMine = (item: ActionItem) => {
    const w = item.who.trim().toLowerCase();
    if (!w) return false;
    const words = w.replace(/[^\p{L}\p{N}\s]/gu, " ").split(/\s+/).filter(Boolean);
    if (words.some((t) => t === "вы" || t === "я" || t === "мне" || t === "me")) return true;
    if (ownerNorm) {
      if (w === ownerNorm) return true;
      // Полное имя владельца из 2+ слов внутри строки
      if (ownerWords.length >= 2 && w.includes(ownerNorm)) return true;
      // Совпадение по одному имени допускаем только когда у исполнителя не указана другая фамилия
      if (words.length === 1 && ownerWords[0] && ownerWords[0].length >= 3 && words[0] === ownerWords[0]) {
        return true;
      }
    }
    return false;
  };

  const counts = useMemo(() => {
    let open = 0;
    let done = 0;
    let mineOpen = 0;
    let othersOpen = 0;
    for (const it of allItems) {
      if (it.status === "dismissed") continue;
      if (it.status === "done") {
        done++;
      } else {
        open++;
        if (isMine(it)) mineOpen++;
        else othersOpen++;
      }
    }
    return { open, done, mineOpen, othersOpen };
  }, [allItems, ownerNorm]);

  const peopleOptions = useMemo(() => {
    const set = new Set<string>();
    for (const it of allItems) {
      if (it.status !== "dismissed" && it.who && it.who !== "Не уточнено") {
        set.add(it.who);
      }
    }
    return [
      { value: "__all__", label: "Все участники" },
      ...Array.from(set)
        .sort((a, b) => a.localeCompare(b, "ru"))
        .map((p) => ({ value: p, label: p })),
    ];
  }, [allItems]);

  const groupOptions = useMemo(
    () => [
      { value: "__all__", label: "Все группы" },
      ...groups.map((g) => ({ value: g.id, label: g.name })),
    ],
    [groups],
  );

  const visibleItems = useMemo(() => {
    const needle = search.trim().toLowerCase();
    return allItems.filter((item) => {
      if (item.status === "dismissed") return false;
      if (statusTab === "open" && item.status !== "open") return false;
      if (statusTab === "done" && item.status !== "done") return false;
      if (scopeTab === "mine" && !isMine(item)) return false;
      if (scopeTab === "others" && isMine(item)) return false;
      if (whoFilter !== "__all__" && item.who !== whoFilter) return false;
      if (groupFilter !== "__all__" && item.group_id !== groupFilter) return false;
      if (needle) {
        const hay = `${item.what} ${item.who} ${item.recording_title} ${item.due ?? ""}`.toLowerCase();
        if (!hay.includes(needle)) return false;
      }
      return true;
    });
  }, [allItems, statusTab, scopeTab, whoFilter, groupFilter, search, ownerNorm]);

  const openAtMoment = (item: ActionItem) => {
    if (!item.recording_id) return;
    if (typeof item.at_s === "number" && item.at_s >= 0) {
      playClock.seekFor(item.recording_id, item.at_s);
    }
    selectRecording(item.recording_id);
    setCardTab("transcript");
    setSection("recordings");
  };

  const sendToAssistant = (item: ActionItem) => {
    const promptParts = [
      `Помоги оформить и зафиксировать задачу (например, в Jira или заметках): «${item.what}».`,
      `Исполнитель: ${item.who}.`,
    ];
    if (item.due) promptParts.push(`Срок: ${item.due}.`);
    if (item.recording_title) promptParts.push(`Источник: встреча «${item.recording_title}».`);
    const prompt = promptParts.join(" ");

    if (item.recording_id) {
      setPendingAssistantPrompt(prompt);
      selectRecording(item.recording_id);
      setCardTab("assistant");
      setSection("recordings");
    } else {
      navigator.clipboard?.writeText(prompt);
      showToast("Текст задачи скопирован в буфер обмена", "success");
    }
  };

  const groupMap = useMemo(() => {
    const map = new Map<string, GroupDef>();
    for (const g of groups) map.set(g.id, g);
    return map;
  }, [groups]);

  return (
    <div className="flex h-full flex-1 flex-col overflow-hidden bg-surface">
      {/* Шапка раздела */}
      <header className="shrink-0 border-b border-separator/70 bg-surface-secondary/30 px-6 py-4">
        <div className="mx-auto flex max-w-5xl flex-wrap items-center justify-between gap-3">
          <div className="flex items-center gap-3">
            <div className="meet-glass-pill flex h-10 w-10 items-center justify-center rounded-2xl border text-accent">
              <ListChecks className="h-5 w-5" />
            </div>
            <div>
              <div className="flex items-center gap-2">
                <h1 className="text-lg font-semibold tracking-tight">Задачи и обещания</h1>
                <span className="rounded-full bg-accent/15 px-2 py-0.5 text-xs font-semibold tabular-nums text-accent">
                  {counts.open}
                </span>
              </div>
              <p className="text-xs text-muted">
                Все договорённости из итогов встреч в одном списке с переходом к точному моменту записи
              </p>
            </div>
          </div>

          <Button
            size="sm"
            onClick={() => setAdding((v) => !v)}
            className="meet-glass-cta h-8 gap-1.5 rounded-xl px-3 text-xs"
          >
            {adding ? <X className="h-3.5 w-3.5" /> : <Plus className="h-3.5 w-3.5" />}
            {adding ? "Отмена" : "Добавить задачу"}
          </Button>
        </div>

        {/* Форма добавления ручной задачи */}
        {adding && (
          <div className="mx-auto mt-3 max-w-5xl rounded-2xl border border-border/80 bg-surface p-3.5 shadow-sm">
            <div className="grid gap-2.5 sm:grid-cols-[160px_1fr_150px_auto]">
              <input
                type="text"
                value={newWho}
                onChange={(e) => setNewWho(e.target.value)}
                placeholder="Исполнитель"
                className="h-9 rounded-xl border border-border bg-surface-secondary/40 px-3 text-xs outline-none focus:border-accent"
              />
              <input
                type="text"
                value={newWhat}
                onChange={(e) => setNewWhat(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter" && newWhat.trim()) addMut.mutate();
                }}
                placeholder="Что нужно сделать..."
                autoFocus
                className="h-9 rounded-xl border border-border bg-surface-secondary/40 px-3 text-xs outline-none focus:border-accent"
              />
              <input
                type="text"
                value={newDue}
                onChange={(e) => setNewDue(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter" && newWhat.trim()) addMut.mutate();
                }}
                placeholder="Срок (опционально)"
                className="h-9 rounded-xl border border-border bg-surface-secondary/40 px-3 text-xs outline-none focus:border-accent"
              />
              <Button
                size="sm"
                disabled={!newWhat.trim() || addMut.isPending}
                onClick={() => addMut.mutate()}
                className="h-9 rounded-xl px-4 text-xs"
              >
                Сохранить
              </Button>
            </div>
          </div>
        )}

        {/* Фильтры */}
        <div className="mx-auto mt-3.5 flex max-w-5xl flex-wrap items-center gap-2">
          {/* Статус */}
          <div className="inline-flex rounded-xl border border-border/70 bg-surface-secondary/50 p-0.5 text-xs">
            {(
              [
                ["open", `Открытые (${counts.open})`],
                ["done", `Выполненные (${counts.done})`],
                ["all", "Все"],
              ] as [StatusTab, string][]
            ).map(([val, label]) => (
              <button
                key={val}
                type="button"
                onClick={() => setStatusTab(val)}
                className={`rounded-lg px-2.5 py-1 font-medium transition-colors ${
                  statusTab === val
                    ? "bg-surface text-foreground shadow-xs"
                    : "text-muted hover:text-foreground"
                }`}
              >
                {label}
              </button>
            ))}
          </div>

          {/* Принадлежность */}
          <div className="inline-flex rounded-xl border border-border/70 bg-surface-secondary/50 p-0.5 text-xs">
            {(
              [
                ["all", "Все"],
                ["mine", `Мои (${counts.mineOpen})`],
                ["others", `От других (${counts.othersOpen})`],
              ] as [ScopeTab, string][]
            ).map(([val, label]) => (
              <button
                key={val}
                type="button"
                onClick={() => setScopeTab(val)}
                className={`rounded-lg px-2.5 py-1 font-medium transition-colors ${
                  scopeTab === val
                    ? "bg-surface text-foreground shadow-xs"
                    : "text-muted hover:text-foreground"
                }`}
              >
                {label}
              </button>
            ))}
          </div>

          {/* Поиск */}
          <div className="relative min-w-[190px] flex-1">
            <Search className="pointer-events-none absolute left-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-muted" />
            <input
              type="text"
              value={search}
              onChange={(e) => setSearch(e.target.value)}
              placeholder="Поиск по задачам, людям, встречам..."
              className="h-8 w-full rounded-xl border border-border/70 bg-surface pl-8 pr-7 text-xs outline-none focus:border-accent"
            />
            {search && (
              <button
                type="button"
                onClick={() => setSearch("")}
                aria-label="Очистить поиск"
                className="absolute right-2 top-1/2 -translate-y-1/2 text-muted hover:text-foreground"
              >
                <X className="h-3 w-3" />
              </button>
            )}
          </div>

          {peopleOptions.length > 2 && (
            <div className="w-[170px]">
              <SelectField
                value={whoFilter}
                onValueChange={setWhoFilter}
                options={peopleOptions}
                className="h-8 rounded-xl text-xs"
              />
            </div>
          )}

          {groups.length > 0 && (
            <div className="w-[155px]">
              <SelectField
                value={groupFilter}
                onValueChange={setGroupFilter}
                options={groupOptions}
                className="h-8 rounded-xl text-xs"
              />
            </div>
          )}
        </div>
      </header>

      {/* Список задач */}
      <div className="flex-1 overflow-y-auto px-6 py-4">
        <div className="mx-auto max-w-5xl space-y-2">
          {isLoading ? (
            <div className="py-16 text-center text-xs text-muted">Загружаю задачи из библиотеки...</div>
          ) : visibleItems.length === 0 ? (
            <div className="rounded-2xl border border-dashed border-border/80 bg-surface-secondary/20 px-6 py-14 text-center">
              <ListChecks className="mx-auto mb-3 h-8 w-8 text-muted/60" />
              <div className="text-sm font-medium">
                {statusTab === "open"
                  ? "Открытых задач по выбранным фильтрам нет"
                  : "Задач по выбранным фильтрам не найдено"}
              </div>
              <p className="mx-auto mt-1 max-w-md text-xs text-muted">
                Meet автоматически собирает задачи и договорённости из итогов встреч. Вы также можете
                добавить задачу вручную кнопкой сверху.
              </p>
            </div>
          ) : (
            visibleItems.map((item) => {
              const done = item.status === "done";
              const grp = item.group_id ? groupMap.get(item.group_id) : undefined;
              const mine = isMine(item);
              return (
                <div
                  key={item.id}
                  className={`group flex items-start gap-3 rounded-2xl border px-4 py-3 transition-all ${
                    done
                      ? "border-border/50 bg-surface-secondary/20 opacity-70"
                      : "border-border/80 bg-surface hover:border-accent/40 hover:shadow-xs"
                  }`}
                >
                  <button
                    type="button"
                    aria-label={done ? "Вернуть в открытые" : "Отметить выполненной"}
                    onClick={() =>
                      statusMut.mutate({
                        id: item.id,
                        status: done ? "open" : "done",
                      })
                    }
                    className={`mt-0.5 flex h-5 w-5 shrink-0 items-center justify-center rounded-full border transition-colors ${
                      done
                        ? "border-emerald-500 bg-emerald-500 text-white"
                        : "border-border text-transparent hover:border-accent"
                    }`}
                  >
                    {done ? (
                      <Check className="h-3 w-3 stroke-[3]" />
                    ) : (
                      <Circle className="h-3 w-3 opacity-0" />
                    )}
                  </button>

                  <div className="min-w-0 flex-1">
                    <div
                      className={`text-sm leading-snug ${
                        done ? "text-muted line-through" : "font-medium text-foreground"
                      }`}
                    >
                      {item.what}
                    </div>

                    <div className="mt-1.5 flex flex-wrap items-center gap-1.5 text-[11px] text-muted">
                      <span
                        className={`inline-flex items-center gap-1 rounded-lg px-2 py-0.5 font-medium ${
                          mine
                            ? "bg-accent/12 text-accent"
                            : "bg-surface-secondary text-foreground/80"
                        }`}
                      >
                        <User className="h-3 w-3" />
                        {item.who}
                      </span>

                      {item.due && (
                        <span className="inline-flex items-center gap-1 rounded-lg bg-amber-500/12 px-2 py-0.5 font-medium text-amber-600 dark:text-amber-400">
                          <Calendar className="h-3 w-3" />
                          {item.due}
                        </span>
                      )}

                      {grp && (
                        <span className="inline-flex items-center gap-1 rounded-lg border border-border/60 px-2 py-0.5 text-foreground/75">
                          <span
                            className="h-1.5 w-1.5 rounded-full"
                            style={{ backgroundColor: grp.color || "var(--accent)" }}
                          />
                          {grp.name}
                        </span>
                      )}

                      {item.recording_id ? (
                        <button
                          type="button"
                          onClick={() => openAtMoment(item)}
                          className="inline-flex items-center gap-1 rounded-lg px-1.5 py-0.5 text-muted transition-colors hover:bg-surface-secondary hover:text-foreground"
                          title="Открыть встречу"
                        >
                          <span className="max-w-[260px] truncate">{item.recording_title}</span>
                          <span className="text-[10px] opacity-70">
                            ({formatDateTime(item.recording_started_at)})
                          </span>
                        </button>
                      ) : (
                        <span className="rounded-lg bg-surface-secondary/70 px-1.5 py-0.5 text-[10px]">
                          Вручную
                        </span>
                      )}

                      {typeof item.at_s === "number" && item.recording_id && (
                        <button
                          type="button"
                          onClick={() => openAtMoment(item)}
                          className="inline-flex items-center gap-1 rounded-lg border border-accent/25 bg-accent/10 px-2 py-0.5 font-mono text-[10px] font-medium text-accent transition-colors hover:bg-accent/20"
                          title="Перейти к этому моменту в аудио"
                        >
                          <Play className="h-2.5 w-2.5 fill-current" />
                          {formatDuration(item.at_s)}
                        </button>
                      )}
                    </div>
                  </div>

                  {/* Действия справа */}
                  <div className="flex shrink-0 items-center gap-1 opacity-75 transition-opacity group-hover:opacity-100">
                    <Button
                      size="sm"
                      variant="ghost"
                      onClick={() => sendToAssistant(item)}
                      title="Отправить ассистенту встречи (Jira, заметки)"
                      className="h-7 gap-1 rounded-lg px-2 text-[11px] text-muted hover:text-foreground"
                    >
                      <Sparkles className="h-3.5 w-3.5 text-accent" />
                      <span className="hidden md:inline">Агенту</span>
                    </Button>

                    {item.is_manual ? (
                      <Button
                        size="icon"
                        variant="ghost"
                        aria-label="Удалить задачу"
                        onClick={() => deleteMut.mutate(item.id)}
                        className="h-7 w-7 rounded-lg text-muted hover:text-rose-500"
                      >
                        <Trash2 className="h-3.5 w-3.5" />
                      </Button>
                    ) : (
                      <Button
                        size="icon"
                        variant="ghost"
                        aria-label="Скрыть задачу"
                        title="Скрыть из списка"
                        onClick={() => statusMut.mutate({ id: item.id, status: "dismissed" })}
                        className="h-7 w-7 rounded-lg text-muted hover:text-foreground"
                      >
                        <EyeOff className="h-3.5 w-3.5" />
                      </Button>
                    )}
                  </div>
                </div>
              );
            })
          )}
        </div>
      </div>
    </div>
  );
}
