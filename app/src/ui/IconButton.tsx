import { Spinner } from "@heroui/react";
import { buttonVariants, type ButtonVariants } from "@heroui/styles";
import type { ComponentPropsWithRef, MouseEvent } from "react";
import type { LucideIcon } from "lucide-react";
import { useAutoBusy } from "./Button";
import { Icon } from "./Icon";
import { useMergedRef, useTip } from "./Tip";
import "./button.css";

/**
 * Кнопка-значок на HeroUI v3 (`@heroui/styles` `buttonVariants({ isIconOnly: true })`
 * + `@heroui/react` `Spinner`): 32 px (`sm`, по умолчанию), 28 px (`xs`, плотный режим)
 * или 40 px (`md`). `label` обязателен — это и доступное имя, и подсказка (ui/Tip).
 */
type Props = Omit<ComponentPropsWithRef<"button">, "onClick" | "children"> & {
  icon: LucideIcon;
  label: string;
  variant?: "ghost" | "secondary" | "danger";
  size?: "xs" | "sm" | "md";
  pressed?: boolean;
  busy?: boolean;
  /** Подсказка, если должна отличаться от `label` (например, причина недоступности):
   *  показывается облачком и читается диктором как описание кнопки. */
  tooltip?: string;
  /** Сторона облачка: сверху (по умолчанию) или справа. */
  tipSide?: "top" | "right";
  onClick?: (e: MouseEvent<HTMLButtonElement>) => unknown;
};

const VARIANT_CLASS = { ghost: "btn--ghost", secondary: "btn--outline", danger: "btn--ghost btn--ghost-danger" } as const;
const HERO_VARIANT: Record<"ghost" | "secondary" | "danger", ButtonVariants["variant"]> = {
  ghost: "ghost", secondary: "outline", danger: "ghost",
};

export function IconButton({
  icon, label, variant = "ghost", size = "sm", pressed, busy = false, tooltip, tipSide, className = "", onClick, ref, disabled, type = "button", ...rest
}: Props) {
  const { shown, click } = useAutoBusy(onClick, busy);
  // Подсказка, повторяющая имя, диктору описанием не нужна — имя уже прочитано.
  const tip = useTip<HTMLButtonElement>(tooltip ?? label, { side: tipSide, describe: tooltip !== undefined && tooltip !== label });
  const merged = useMergedRef(ref, tip.ref);
  const heroCls = buttonVariants({ variant: HERO_VARIANT[variant], size: size === "md" ? "md" : "sm", isIconOnly: true });
  const cls = [heroCls, "btn", "btn--icon", size === "md" ? "" : "btn--sm", VARIANT_CLASS[variant], shown ? "btn--busy" : "", className]
    .filter(Boolean).join(" ");
  return (
    <>
      <button
        ref={merged}
        type={type}
        data-slot="button"
        data-disabled={disabled ? "true" : undefined}
        data-density={size === "xs" ? "compact" : undefined}
        className={cls}
        disabled={disabled}
        aria-label={label}
        {...tip.props}
        aria-pressed={pressed}
        aria-busy={shown || undefined}
        aria-disabled={shown && !disabled ? true : undefined}
        onClick={click}
        {...rest}
      >
        {shown ? <Spinner size="sm" color="current" className="btn__spinner btn__spinner--static" aria-hidden="true" />
          : <Icon as={icon} size={size === "xs" ? "sm" : "md"} />}
      </button>
      {tip.node}
    </>
  );
}
