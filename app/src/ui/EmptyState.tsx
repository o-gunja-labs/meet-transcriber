import { EmptyState as HeroEmptyState } from "@heroui/react";
import type { ReactNode } from "react";

export function EmptyState({ title, hint, action }: { title: string; hint?: string; action?: ReactNode }) {
  return (
    <HeroEmptyState className="empty-state">
      <div className="empty-state__title">{title}</div>
      {hint && <div>{hint}</div>}
      {action}
    </HeroEmptyState>
  );
}

/** Резидента нет: оболочка перезапускает его, окно переподключится само. */
export function OfflineState() {
  return (
    <EmptyState
      title="Служба записи не запущена"
      hint="Приложение перезапускает её — подождите несколько секунд."
    />
  );
}
