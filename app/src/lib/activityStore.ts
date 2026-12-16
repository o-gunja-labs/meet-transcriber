import { create } from "zustand";

export interface ActivityItem {
  id: string;
  label: string;
  detail?: string;
  recordingId?: string;
  startedAt: number;
}

interface ActivityState {
  items: ActivityItem[];
  collapsed: boolean;
  start: (item: Omit<ActivityItem, "startedAt">) => void;
  finish: (id: string) => void;
  setCollapsed: (v: boolean) => void;
}

export const useActivityStore = create<ActivityState>((set) => ({
  items: [],
  collapsed: false,
  start: (item) =>
    set((s) => {
      const existing = s.items.find((x) => x.id === item.id);
      if (existing) {
        return {
          items: s.items.map((x) =>
            x.id === item.id ? { ...x, ...item } : x,
          ),
        };
      }
      return {
        items: [...s.items, { ...item, startedAt: Date.now() }],
      };
    }),
  finish: (id) =>
    set((s) => ({
      items: s.items.filter((x) => x.id !== id),
    })),
  setCollapsed: (collapsed) => set({ collapsed }),
}));

/** Оборачивает асинхронную операцию, чтобы её статус был виден глобально в ActivityDock. */
export async function trackActivity<T>(
  item: Omit<ActivityItem, "startedAt">,
  fn: () => Promise<T>,
): Promise<T> {
  useActivityStore.getState().start(item);
  try {
    return await fn();
  } finally {
    useActivityStore.getState().finish(item.id);
  }
}
