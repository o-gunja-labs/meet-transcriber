import { ArrowDown } from "lucide-react";

interface ScrollToBottomButtonProps {
  visible: boolean;
  unreadCount?: number;
  onClick: () => void;
  className?: string;
}

export function ScrollToBottomButton({
  visible,
  unreadCount = 0,
  onClick,
  className = "",
}: ScrollToBottomButtonProps) {
  if (!visible) return null;

  return (
    <button
      type="button"
      aria-label="Прокрутить вниз"
      onClick={onClick}
      className={`absolute bottom-3 right-3 z-20 inline-flex h-8 items-center gap-1 rounded-full border border-border bg-surface px-2.5 text-xs font-medium text-foreground shadow-lg transition-all duration-150 hover:bg-surface-secondary active:scale-95 ${className}`}
    >
      <ArrowDown className="h-3.5 w-3.5 text-accent" />
      {unreadCount > 0 && (
        <span className="rounded-full bg-accent px-1.5 py-px font-mono text-[10px] font-semibold leading-none tabular-nums text-accent-foreground">
          {unreadCount > 99 ? "99+" : unreadCount}
        </span>
      )}
    </button>
  );
}
