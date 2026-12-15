import { useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { ChevronDown, ChevronRight, Plus, Trash2 } from "lucide-react";
import { Button } from "../../components/ui/button";
import { api } from "../../lib/ipc";
import type { CategoryDef, GroupDef } from "../../lib/types";

function slugify(text: string): string {
  const base = text
    .trim()
    .toLowerCase()
    .replace(/[^a-zа-яё0-9]+/gi, "_")
    .replace(/^_+|_+$/g, "");
  return base || `item_${Date.now()}`;
}

export function CategoriesGroupsCard() {
  const qc = useQueryClient();
  const [open, setOpen] = useState(false);
  const [newCatLabel, setNewCatLabel] = useState("");
  const [newGroupName, setNewGroupName] = useState("");

  const { data: categories = [] } = useQuery({
    queryKey: ["categories"],
    queryFn: api.listCategories,
  });

  const { data: groups = [] } = useQuery({
    queryKey: ["groups"],
    queryFn: api.listGroups,
  });

  const saveCatsMut = useMutation({
    mutationFn: (next: CategoryDef[]) => api.saveCategories(next),
    onSuccess: () => qc.invalidateQueries({ queryKey: ["categories"] }),
  });

  const saveGroupsMut = useMutation({
    mutationFn: (next: GroupDef[]) => api.saveGroups(next),
    onSuccess: () => qc.invalidateQueries({ queryKey: ["groups"] }),
  });

  const addCategory = () => {
    const label = newCatLabel.trim();
    if (!label) return;
    const id = slugify(label);
    if (categories.some((c) => c.id === id)) return;
    saveCatsMut.mutate([...categories, { id, label, color: null }]);
    setNewCatLabel("");
  };

  const addGroup = () => {
    const name = newGroupName.trim();
    if (!name) return;
    const id = slugify(name);
    if (groups.some((g) => g.id === id)) return;
    saveGroupsMut.mutate([...groups, { id, name, color: null }]);
    setNewGroupName("");
  };

  return (
    <section className="space-y-2">
      <button
        type="button"
        onClick={() => setOpen((v) => !v)}
        className="flex w-full items-center justify-between rounded-2xl bg-surface-secondary/55 px-4 py-3 text-left transition-colors hover:bg-surface-secondary/80"
      >
        <div>
          <div className="text-[13px] font-medium text-foreground">
            Категории и группы встреч
          </div>
          <div className="mt-0.5 text-xs text-muted">
            Категорий: {categories.length}, групп: {groups.length}. Используются в фильтрах и карточке встречи.
          </div>
        </div>
        {open ? (
          <ChevronDown className="h-4 w-4 text-muted" />
        ) : (
          <ChevronRight className="h-4 w-4 text-muted" />
        )}
      </button>

      {open && (
        <div className="space-y-5 rounded-2xl bg-surface-secondary/55 p-4">
          {/* Категории */}
          <div className="space-y-2">
            <div className="text-xs font-semibold text-muted">Категории</div>
            <div className="flex flex-wrap gap-1.5">
              {categories.map((cat) => (
                <span
                  key={cat.id}
                  className="inline-flex items-center gap-1.5 rounded-lg bg-surface px-2.5 py-1 text-xs"
                >
                  <span>{cat.label}</span>
                  <button
                    type="button"
                    aria-label={`Удалить категорию ${cat.label}`}
                    onClick={() =>
                      saveCatsMut.mutate(categories.filter((c) => c.id !== cat.id))
                    }
                    className="text-muted hover:text-danger"
                  >
                    <Trash2 className="h-3 w-3" />
                  </button>
                </span>
              ))}
            </div>
            <form
              className="flex items-center gap-2"
              onSubmit={(e) => {
                e.preventDefault();
                addCategory();
              }}
            >
              <input
                value={newCatLabel}
                onChange={(e) => setNewCatLabel(e.target.value)}
                placeholder="Новая категория (например, Архитектура)…"
                className="flex-1 rounded-xl bg-surface px-3 py-1.5 text-xs outline-none focus:ring-2 focus:ring-accent/50"
              />
              <Button
                size="sm"
                variant="secondary"
                type="submit"
                disabled={!newCatLabel.trim() || saveCatsMut.isPending}
                className="h-7 gap-1 rounded-lg px-2.5 text-xs"
              >
                <Plus className="h-3.5 w-3.5" />
                Добавить
              </Button>
            </form>
          </div>

          {/* Группы */}
          <div className="space-y-2 border-t border-separator/60 pt-4">
            <div className="text-xs font-semibold text-muted">
              Группы (проекты и команды)
            </div>
            {groups.length === 0 ? (
              <p className="text-xs text-muted">
                Групп пока нет. Создайте группу, чтобы объединять встречи по проекту или команде.
              </p>
            ) : (
              <div className="flex flex-wrap gap-1.5">
                {groups.map((grp) => (
                  <span
                    key={grp.id}
                    className="inline-flex items-center gap-1.5 rounded-lg bg-surface px-2.5 py-1 text-xs"
                  >
                    <span>{grp.name}</span>
                    <button
                      type="button"
                      aria-label={`Удалить группу ${grp.name}`}
                      onClick={() =>
                        saveGroupsMut.mutate(groups.filter((g) => g.id !== grp.id))
                      }
                      className="text-muted hover:text-danger"
                    >
                      <Trash2 className="h-3 w-3" />
                    </button>
                  </span>
                ))}
              </div>
            )}
            <form
              className="flex items-center gap-2"
              onSubmit={(e) => {
                e.preventDefault();
                addGroup();
              }}
            >
              <input
                value={newGroupName}
                onChange={(e) => setNewGroupName(e.target.value)}
                placeholder="Новая группа (например, Клиент X или Команда ядра)…"
                className="flex-1 rounded-xl bg-surface px-3 py-1.5 text-xs outline-none focus:ring-2 focus:ring-accent/50"
              />
              <Button
                size="sm"
                variant="secondary"
                type="submit"
                disabled={!newGroupName.trim() || saveGroupsMut.isPending}
                className="h-7 gap-1 rounded-lg px-2.5 text-xs"
              >
                <Plus className="h-3.5 w-3.5" />
                Добавить
              </Button>
            </form>
          </div>
        </div>
      )}
    </section>
  );
}
