import * as React from "react";
import * as SelectPrimitive from "@radix-ui/react-select";
import { Check, ChevronDown, ChevronUp } from "lucide-react";
import { cn } from "../../lib/utils";

const Select = SelectPrimitive.Root;
const SelectGroup = SelectPrimitive.Group;
const SelectValue = SelectPrimitive.Value;

const SelectTrigger = React.forwardRef<
  React.ElementRef<typeof SelectPrimitive.Trigger>,
  React.ComponentPropsWithoutRef<typeof SelectPrimitive.Trigger> & {
    compact?: boolean;
  }
>(({ className, children, compact, ...props }, ref) => (
  <SelectPrimitive.Trigger
    ref={ref}
    className={cn(
      "inline-flex items-center justify-between gap-2 whitespace-nowrap border border-border/70 bg-surface text-foreground shadow-2xs transition-colors outline-none hover:border-border hover:bg-surface-secondary/50 focus-visible:ring-2 focus-visible:ring-ring/60 disabled:cursor-not-allowed disabled:opacity-50",
      compact
        ? "h-7 rounded-lg px-2.5 text-xs"
        : "h-8 rounded-xl px-3 text-xs",
      className,
    )}
    {...props}
  >
    {children}
    <SelectPrimitive.Icon asChild>
      <ChevronDown className="h-3.5 w-3.5 shrink-0 text-muted opacity-75" />
    </SelectPrimitive.Icon>
  </SelectPrimitive.Trigger>
));
SelectTrigger.displayName = SelectPrimitive.Trigger.displayName;

const SelectContent = React.forwardRef<
  React.ElementRef<typeof SelectPrimitive.Content>,
  React.ComponentPropsWithoutRef<typeof SelectPrimitive.Content>
>(({ className, children, position = "popper", ...props }, ref) => (
  <SelectPrimitive.Portal>
    <SelectPrimitive.Content
      ref={ref}
      position={position}
      sideOffset={4}
      className={cn(
        "meet-popover relative z-50 max-h-72 min-w-[8rem] overflow-hidden rounded-xl border border-border/80 bg-surface/95 text-foreground shadow-xl backdrop-blur-md",
        position === "popper" &&
          "w-[var(--radix-select-trigger-width)] min-w-[max(8rem,var(--radix-select-trigger-width))]",
        className,
      )}
      {...props}
    >
      <SelectPrimitive.ScrollUpButton className="flex cursor-default items-center justify-center py-1 text-muted">
        <ChevronUp className="h-3.5 w-3.5" />
      </SelectPrimitive.ScrollUpButton>
      <SelectPrimitive.Viewport className="p-1">
        {children}
      </SelectPrimitive.Viewport>
      <SelectPrimitive.ScrollDownButton className="flex cursor-default items-center justify-center py-1 text-muted">
        <ChevronDown className="h-3.5 w-3.5" />
      </SelectPrimitive.ScrollDownButton>
    </SelectPrimitive.Content>
  </SelectPrimitive.Portal>
));
SelectContent.displayName = SelectPrimitive.Content.displayName;

const SelectItem = React.forwardRef<
  React.ElementRef<typeof SelectPrimitive.Item>,
  React.ComponentPropsWithoutRef<typeof SelectPrimitive.Item>
>(({ className, children, ...props }, ref) => (
  <SelectPrimitive.Item
    ref={ref}
    className={cn(
      "relative flex w-full cursor-pointer select-none items-center rounded-lg py-1.5 pl-2.5 pr-7 text-xs outline-none transition-colors focus:bg-surface-secondary focus:text-foreground data-[disabled]:pointer-events-none data-[disabled]:opacity-50",
      className,
    )}
    {...props}
  >
    <span className="absolute right-2 flex h-3.5 w-3.5 items-center justify-center">
      <SelectPrimitive.ItemIndicator>
        <Check className="h-3.5 w-3.5 text-accent" />
      </SelectPrimitive.ItemIndicator>
    </span>
    <SelectPrimitive.ItemText>{children}</SelectPrimitive.ItemText>
  </SelectPrimitive.Item>
));
SelectItem.displayName = SelectPrimitive.Item.displayName;

const EMPTY_SENTINEL = "__meet_empty__";

export interface SelectOption {
  value: string;
  label: string;
  disabled?: boolean;
}

interface SelectFieldProps {
  value: string;
  onValueChange: (value: string) => void;
  options: SelectOption[];
  placeholder?: string;
  className?: string;
  compact?: boolean;
  disabled?: boolean;
  "aria-label"?: string;
  icon?: React.ReactNode;
}

/**
 * Удобная обёртка над shadcn/Radix Select, безопасно поддерживающая пустую строку `""`.
 */
export function SelectField({
  value,
  onValueChange,
  options,
  placeholder,
  className,
  compact,
  disabled,
  icon,
  "aria-label": ariaLabel,
}: SelectFieldProps) {
  const hasEmptyOption = options.some((opt) => opt.value === "");
  const mappedValue =
    value === "" ? (hasEmptyOption ? EMPTY_SENTINEL : undefined) : value;
  return (
    <Select
      value={mappedValue}
      onValueChange={(v) => onValueChange(v === EMPTY_SENTINEL ? "" : v)}
      disabled={disabled}
    >
      <SelectTrigger
        compact={compact}
        aria-label={ariaLabel}
        className={className}
      >
        <span className="flex min-w-0 flex-1 items-center gap-1.5">
          {icon && <span className="shrink-0 text-muted">{icon}</span>}
          <span className="min-w-0 truncate">
            <SelectValue placeholder={placeholder} />
          </span>
        </span>
      </SelectTrigger>
      <SelectContent>
        {options.map((opt) => (
          <SelectItem
            key={opt.value === "" ? EMPTY_SENTINEL : opt.value}
            value={opt.value === "" ? EMPTY_SENTINEL : opt.value}
            disabled={opt.disabled}
          >
            {opt.label}
          </SelectItem>
        ))}
      </SelectContent>
    </Select>
  );
}

export { Select, SelectGroup, SelectValue, SelectTrigger, SelectContent, SelectItem };
