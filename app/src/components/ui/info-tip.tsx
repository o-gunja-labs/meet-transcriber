import { HelpCircle } from "lucide-react";
import { Tooltip, TooltipContent, TooltipTrigger } from "./tooltip";
import { cn } from "../../lib/utils";

interface InfoTipProps {
  text: string;
  side?: "top" | "right" | "bottom" | "left";
  className?: string;
}

/** Небольшая иконка-подсказка со всплывающим объяснением простым языком. */
export function InfoTip({ text, side = "top", className }: InfoTipProps) {
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <button
          type="button"
          aria-label={text}
          onClick={(e) => e.stopPropagation()}
          className={cn(
            "inline-flex h-4 w-4 shrink-0 items-center justify-center rounded-full text-muted/65 transition-colors hover:text-foreground focus-visible:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent/50",
            className,
          )}
        >
          <HelpCircle className="h-3.5 w-3.5" />
        </button>
      </TooltipTrigger>
      <TooltipContent
        side={side}
        className="max-w-[260px] text-left leading-relaxed font-normal"
      >
        {text}
      </TooltipContent>
    </Tooltip>
  );
}
