import * as React from "react";
import { cn } from "../../lib/utils";

export function Kbd({
  className,
  ...props
}: React.HTMLAttributes<HTMLElement>) {
  return (
    <kbd
      className={cn(
        "inline-flex h-5 items-center gap-0.5 rounded-md border border-border/80 bg-surface-secondary px-1.5 font-mono text-[10px] font-medium text-muted select-none",
        className,
      )}
      {...props}
    />
  );
}
