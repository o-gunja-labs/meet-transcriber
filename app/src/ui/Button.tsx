import { Spinner } from "@heroui/react";
import { buttonVariants, type ButtonVariants } from "@heroui/styles";
import { useEffect, useRef, useState, type ComponentPropsWithRef, type MouseEvent } from "react";
import type { LucideIcon } from "lucide-react";
import { Icon } from "./Icon";
import "./button.css";

/**
 * Кнопка окна на HeroUI v3 (`@heroui/styles` `buttonVariants` + `@heroui/react` `Spinner`).
 * Иерархия: `primary` — главное действие экрана, `aurora`/`tonal` — мягкий акцент,
 * `secondary`/`default` — контурная, `ghost` — без рамки, `danger` — разрушающее,
 * `mono`/`deep` — сильное или выбранное без цвета, `link` — действие в строке текста.
 * Размеры: `xs` 28 (плотный режим), `sm` 32 (по умолчанию), `md` 40, `lg` 48.
 *
 * `busy` — идёт действие: поверх подписи крутится HeroUI Spinner, ширина кнопки
 * не меняется, повторное нажатие не срабатывает. Если `onClick` вернул промис,
 * кнопка сама занята до его завершения, сохраняя фокус (`aria-disabled`).
 */
export type ButtonVariant = "default" | "secondary" | "primary" | "ghost" | "danger" | "link"
  | "aurora" | "tonal" | "mono" | "deep";
export type ButtonSize = "xs" | "sm" | "md" | "lg";
type Props = Omit<ComponentPropsWithRef<"button">, "onClick"> & {
  variant?: ButtonVariant;
  size?: ButtonSize;
  flat?: boolean;
  busy?: boolean;
  /** Значок перед подписью (lucide). */
  icon?: LucideIcon;
  onClick?: (e: MouseEvent<HTMLButtonElement>) => unknown;
};

const VARIANT_CLASS: Record<Exclude<ButtonVariant, "default">, string> = {
  secondary: "btn--outline", primary: "btn--primary", ghost: "btn--ghost", danger: "btn--danger",
  link: "btn--link", aurora: "btn--aurora", tonal: "btn--tonal", mono: "btn--mono", deep: "btn--deep",
};
const HERO_VARIANT: Record<Exclude<ButtonVariant, "default">, ButtonVariants["variant"]> = {
  secondary: "outline", primary: "primary", ghost: "ghost", danger: "danger",
  link: "ghost", aurora: "secondary", tonal: "secondary", mono: "primary", deep: "tertiary",
};
/** Размер → класс совместимости раскладки; `xs` — малый в плотном режиме (28). */
export const SIZE_CLASS: Record<ButtonSize, string> = { xs: "btn--sm", sm: "btn--sm", md: "", lg: "btn--lg" };
const HERO_SIZE: Record<ButtonSize, ButtonVariants["size"]> = { xs: "sm", sm: "sm", md: "md", lg: "lg" };

const isThenable = (x: unknown): x is PromiseLike<unknown> =>
  !!x && typeof (x as { then?: unknown }).then === "function";

/** Занятость от промиса `onClick`: общая для Button и IconButton. */
export function useAutoBusy(onClick: ((e: MouseEvent<HTMLButtonElement>) => unknown) | undefined, busy: boolean) {
  const [auto, setAuto] = useState(false);
  const alive = useRef(true);
  useEffect(() => { alive.current = true; return () => { alive.current = false; }; }, []);
  const shown = busy || auto;
  const click = (e: MouseEvent<HTMLButtonElement>) => {
    if (shown) { e.preventDefault(); return; }
    const out = onClick?.(e);
    if (isThenable(out)) {
      setAuto(true);
      const done = () => { if (alive.current) setAuto(false); };
      out.then(done, done);
    }
  };
  return { shown, click };
}

export function Button({
  variant = "default", size = "sm", flat = false, busy = false, icon, className = "", children, onClick, disabled, type = "button", ...rest
}: Props) {
  const { shown, click } = useAutoBusy(onClick, busy);
  const v = variant === "default" ? "secondary" : variant;
  const heroCls = buttonVariants({ variant: HERO_VARIANT[v], size: HERO_SIZE[size] });
  const cls = [
    heroCls, "btn", VARIANT_CLASS[v], v === "link" ? "" : SIZE_CLASS[size], flat ? "btn--flat" : "", shown ? "btn--busy" : "", className,
  ].filter(Boolean).join(" ");
  return (
    <button
      type={type}
      data-slot="button"
      data-disabled={disabled ? "true" : undefined}
      data-density={size === "xs" ? "compact" : undefined}
      className={cls}
      disabled={disabled}
      aria-busy={shown || undefined}
      aria-disabled={shown && !disabled ? true : undefined}
      onClick={click}
      {...rest}
    >
      <span className="btn__label">
        {icon && <Icon as={icon} size={size === "xs" ? "sm" : "md"} />}
        {children}
      </span>
      {shown && <Spinner size="sm" color="current" className="btn__spinner" aria-hidden="true" />}
    </button>
  );
}
