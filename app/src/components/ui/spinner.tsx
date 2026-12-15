import { Loader2 } from "lucide-react";
import { cn } from "../../lib/utils";

interface Props {
  size?: "sm" | "md" | "lg";
  className?: string;
}

export function Spinner({ size = "md", className }: Props) {
  const sz =
    size === "sm" ? "h-4 w-4" : size === "lg" ? "h-7 w-7" : "h-5 w-5";
  return (
    <Loader2
      aria-label="Загрузка"
      className={cn("animate-spin text-accent", sz, className)}
    />
  );
}
