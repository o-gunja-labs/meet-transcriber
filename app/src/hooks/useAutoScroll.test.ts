// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest";
import { act, renderHook } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { useAutoScroll } from "./useAutoScroll";

function makeMockEl(scrollHeight: number, clientHeight: number, scrollTop: number) {
  const el = document.createElement("div");
  Object.defineProperty(el, "scrollHeight", { configurable: true, get: () => scrollHeight });
  Object.defineProperty(el, "clientHeight", { configurable: true, get: () => clientHeight });
  Object.defineProperty(el, "scrollTop", {
    configurable: true,
    get: () => scrollTop,
    set: (v: number) => {
      scrollTop = v;
    },
  });
  return {
    el,
    setMetrics: (sh: number, ch: number, st: number) => {
      scrollHeight = sh;
      clientHeight = ch;
      scrollTop = st;
    },
    getScrollTop: () => scrollTop,
  };
}

describe("useAutoScroll", () => {
  it("detaches auto-follow when user scrolls up, counts unread items, and re-attaches on scrollToBottom", () => {
    const mock = makeMockEl(1000, 400, 600);
    const { result, rerender } = renderHook(
      ({ count }) => useAutoScroll<HTMLDivElement>([count], { count, instant: true }),
      { initialProps: { count: 1 } },
    );

    act(() => {
      result.current.containerRef.current = mock.el;
    });

    // Пользователь прокрутил вверх
    act(() => {
      mock.setMetrics(1000, 400, 200);
      result.current.onScroll();
    });
    expect(result.current.isAtBottom).toBe(false);

    // Пришли 2 новых сообщения — скролл НЕ прыгает вниз, растёт счётчик
    rerender({ count: 3 });
    expect(mock.getScrollTop()).toBe(200);
    expect(result.current.unreadCount).toBe(2);

    // Нажатие на кнопку «Вниз» возвращает к концу и включает auto-follow
    act(() => {
      result.current.scrollToBottom("auto");
    });
    expect(result.current.isAtBottom).toBe(true);
    expect(result.current.unreadCount).toBe(0);
    expect(mock.getScrollTop()).toBe(1000);
  });
});
