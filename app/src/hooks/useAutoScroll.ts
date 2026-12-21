import { useCallback, useEffect, useRef, useState } from "react";

export interface UseAutoScrollOptions {
  thresholdPx?: number;
  instant?: boolean;
  enabled?: boolean;
  count?: number;
}

/**
 * Умная автопрокрутка для ленты сообщений или живой расшифровки:
 * - при нахождении у нижнего края держит скролл внизу при появлении нового контента;
 * - если пользователь прокрутил вверх читать историю, открепляет auto-follow и копит счётчик новых записей;
 * - `scrollToBottom()` возвращает вниз и снова включает auto-follow.
 */
export function useAutoScroll<T extends HTMLElement = HTMLDivElement>(
  deps: readonly unknown[],
  opts: UseAutoScrollOptions = {},
) {
  const { thresholdPx = 64, instant = false, enabled = true, count } = opts;
  const containerRef = useRef<T | null>(null);
  const isAtBottomRef = useRef(true);
  const prevCountRef = useRef<number | undefined>(count);
  const [isAtBottom, setIsAtBottom] = useState(true);
  const [unreadCount, setUnreadCount] = useState(0);

  const performScroll = useCallback(
    (behavior: ScrollBehavior) => {
      const el = containerRef.current;
      if (!el) return;
      const target = el.scrollHeight;
      if (typeof el.scrollTo === "function" && behavior === "smooth") {
        try {
          el.scrollTo({ top: target, behavior });
          return;
        } catch {
          // Фолбэк для сред без полной поддержки scrollTo
        }
      }
      el.scrollTop = target;
    },
    [],
  );

  const onScroll = useCallback(() => {
    const el = containerRef.current;
    if (!el) return;
    const distanceFromBottom = el.scrollHeight - el.scrollTop - el.clientHeight;
    const atBottom = distanceFromBottom <= thresholdPx;
    if (atBottom !== isAtBottomRef.current) {
      isAtBottomRef.current = atBottom;
      setIsAtBottom(atBottom);
    }
    if (atBottom) {
      setUnreadCount((cur) => (cur === 0 ? cur : 0));
    }
  }, [thresholdPx]);

  const scrollToBottom = useCallback(
    (behavior: ScrollBehavior = "smooth") => {
      isAtBottomRef.current = true;
      setIsAtBottom(true);
      setUnreadCount(0);
      prevCountRef.current = count;
      performScroll(behavior);
    },
    [count, performScroll],
  );

  useEffect(() => {
    if (!enabled) return;
    if (isAtBottomRef.current) {
      performScroll(instant ? "auto" : "smooth");
      setUnreadCount((cur) => (cur === 0 ? cur : 0));
    } else if (typeof count === "number") {
      const prev = prevCountRef.current ?? count;
      if (count > prev) {
        setUnreadCount((cur) => cur + (count - prev));
      }
    }
    prevCountRef.current = count;
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [...deps, enabled]);

  return {
    containerRef,
    isAtBottom,
    unreadCount,
    scrollToBottom,
    onScroll,
  };
}
