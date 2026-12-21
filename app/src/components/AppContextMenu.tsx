import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { Clipboard, Copy, Scissors, TextSelect } from "lucide-react";

type EditableEl = HTMLInputElement | HTMLTextAreaElement | HTMLElement;

interface MenuState {
  x: number;
  y: number;
  editable: EditableEl | null;
  hasSelection: boolean;
  selectedText: string;
}

const NON_TEXT_INPUT_TYPES = new Set([
  "button",
  "checkbox",
  "color",
  "file",
  "hidden",
  "image",
  "radio",
  "range",
  "reset",
  "submit",
]);

function getEditableTarget(target: EventTarget | null): EditableEl | null {
  if (!(target instanceof HTMLElement)) return null;
  if (target instanceof HTMLTextAreaElement) {
    return target.disabled || target.readOnly ? null : target;
  }
  if (target instanceof HTMLInputElement) {
    if (target.disabled || target.readOnly) return null;
    if (NON_TEXT_INPUT_TYPES.has(target.type.toLowerCase())) return null;
    return target;
  }
  const ce = target.closest<HTMLElement>('[contenteditable="true"], [contenteditable=""]');
  return ce ?? null;
}

function getSelectedText(editable: EditableEl | null): string {
  if (
    editable instanceof HTMLInputElement ||
    editable instanceof HTMLTextAreaElement
  ) {
    const start = editable.selectionStart ?? 0;
    const end = editable.selectionEnd ?? 0;
    if (end > start) {
      return editable.value.slice(start, end);
    }
    return "";
  }
  return window.getSelection()?.toString() ?? "";
}

function setNativeInputValue(
  el: HTMLInputElement | HTMLTextAreaElement,
  nextValue: string,
  caretPos: number,
) {
  const proto =
    el instanceof HTMLTextAreaElement
      ? window.HTMLTextAreaElement.prototype
      : window.HTMLInputElement.prototype;
  const setter = Object.getOwnPropertyDescriptor(proto, "value")?.set;
  if (setter) {
    setter.call(el, nextValue);
  } else {
    el.value = nextValue;
  }
  el.dispatchEvent(new Event("input", { bubbles: true }));
  try {
    el.setSelectionRange(caretPos, caretPos);
  } catch {
    // ignore
  }
}

async function writeClipboard(text: string): Promise<void> {
  try {
    await navigator.clipboard.writeText(text);
  } catch {
    try {
      document.execCommand("copy");
    } catch {
      // ignore
    }
  }
}

export function AppContextMenu() {
  const [menu, setMenu] = useState<MenuState | null>(null);
  const menuRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    const onContextMenu = (e: MouseEvent) => {
      if (e.defaultPrevented) return;
      e.preventDefault();

      const editable = getEditableTarget(e.target);
      const selectedText = getSelectedText(editable);
      const hasSelection = selectedText.length > 0;

      if (!editable && !hasSelection) {
        setMenu(null);
        return;
      }

      const menuW = 192;
      const menuH = 160;
      const x = Math.min(Math.max(8, e.clientX), Math.max(8, window.innerWidth - menuW - 8));
      const y = Math.min(Math.max(8, e.clientY), Math.max(8, window.innerHeight - menuH - 8));
      setMenu({ x, y, editable, hasSelection, selectedText });
    };

    const close = () => setMenu(null);
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") close();
    };
    const onPointerDown = (e: MouseEvent) => {
      if (menuRef.current && e.target instanceof Node && menuRef.current.contains(e.target)) {
        return;
      }
      close();
    };

    window.addEventListener("contextmenu", onContextMenu);
    window.addEventListener("mousedown", onPointerDown);
    window.addEventListener("keydown", onKeyDown);
    window.addEventListener("scroll", close, true);
    window.addEventListener("blur", close);
    return () => {
      window.removeEventListener("contextmenu", onContextMenu);
      window.removeEventListener("mousedown", onPointerDown);
      window.removeEventListener("keydown", onKeyDown);
      window.removeEventListener("scroll", close, true);
      window.removeEventListener("blur", close);
    };
  }, []);

  if (!menu) return null;

  const isMac =
    typeof navigator !== "undefined" && /Mac|iPhone|iPad/i.test(navigator.platform);
  const mod = isMac ? "⌘" : "Ctrl+";

  const handleCopy = async () => {
    const text = menu.selectedText;
    setMenu(null);
    if (text) {
      await writeClipboard(text);
    }
  };

  const handleCut = async () => {
    const { editable, selectedText } = menu;
    setMenu(null);
    if (!editable || !selectedText) return;
    await writeClipboard(selectedText);
    editable.focus();
    if (
      editable instanceof HTMLInputElement ||
      editable instanceof HTMLTextAreaElement
    ) {
      const start = editable.selectionStart ?? 0;
      const end = editable.selectionEnd ?? 0;
      const next = editable.value.slice(0, start) + editable.value.slice(end);
      setNativeInputValue(editable, next, start);
    } else {
      document.execCommand("delete");
    }
  };

  const handlePaste = async () => {
    const { editable } = menu;
    setMenu(null);
    if (!editable) return;
    editable.focus();
    let text = "";
    try {
      text = await navigator.clipboard.readText();
    } catch {
      try {
        document.execCommand("paste");
      } catch {
        // ignore
      }
      return;
    }
    if (
      editable instanceof HTMLInputElement ||
      editable instanceof HTMLTextAreaElement
    ) {
      const start = editable.selectionStart ?? editable.value.length;
      const end = editable.selectionEnd ?? editable.value.length;
      const next = editable.value.slice(0, start) + text + editable.value.slice(end);
      setNativeInputValue(editable, next, start + text.length);
    } else {
      document.execCommand("insertText", false, text);
    }
  };

  const handleSelectAll = () => {
    const { editable } = menu;
    setMenu(null);
    if (!editable) return;
    editable.focus();
    if (
      editable instanceof HTMLInputElement ||
      editable instanceof HTMLTextAreaElement
    ) {
      editable.select();
    } else {
      document.execCommand("selectAll");
    }
  };

  const itemClass =
    "flex w-full items-center justify-between gap-4 rounded-lg px-2.5 py-1.5 text-left text-xs text-foreground transition-colors hover:bg-surface-secondary";

  return createPortal(
    <div
      ref={menuRef}
      role="menu"
      style={{ left: menu.x, top: menu.y }}
      className="fixed z-[100] min-w-[180px] rounded-xl border border-border bg-surface p-1 shadow-xl"
    >
      {menu.hasSelection && (
        <button type="button" role="menuitem" onClick={handleCopy} className={itemClass}>
          <span className="inline-flex items-center gap-2">
            <Copy className="h-3.5 w-3.5 text-muted" />
            Копировать
          </span>
          <span className="font-mono text-[10px] text-muted">{mod}C</span>
        </button>
      )}
      {menu.editable && menu.hasSelection && (
        <button type="button" role="menuitem" onClick={handleCut} className={itemClass}>
          <span className="inline-flex items-center gap-2">
            <Scissors className="h-3.5 w-3.5 text-muted" />
            Вырезать
          </span>
          <span className="font-mono text-[10px] text-muted">{mod}X</span>
        </button>
      )}
      {menu.editable && (
        <button type="button" role="menuitem" onClick={handlePaste} className={itemClass}>
          <span className="inline-flex items-center gap-2">
            <Clipboard className="h-3.5 w-3.5 text-muted" />
            Вставить
          </span>
          <span className="font-mono text-[10px] text-muted">{mod}V</span>
        </button>
      )}
      {menu.editable && (
        <button type="button" role="menuitem" onClick={handleSelectAll} className={itemClass}>
          <span className="inline-flex items-center gap-2">
            <TextSelect className="h-3.5 w-3.5 text-muted" />
            Выделить всё
          </span>
          <span className="font-mono text-[10px] text-muted">{mod}A</span>
        </button>
      )}
    </div>,
    document.body,
  );
}
