import meetLogoUrl from "../assets/meet-logo.png";
import meetRingUrl from "../assets/meet-ring.png";

export type MeetMarkVariant = "ring" | "squircle";

const AURORA_HUE_DEG: Record<string, string> = {
  blue: "-45deg",
  violet: "0deg",
  green: "-118deg",
  red: "92deg",
  amber: "132deg",
};

interface Props {
  variant?: MeetMarkVariant;
  size?: number;
  /** Явный акцент для превью (например, в Настройках). Если не задан — берётся текущий `data-aurora`. */
  aurora?: string;
  /** Активная запись: кольцо переходит в рубиново-красный оттенок с индикатором REC. */
  recording?: boolean;
  /** Мягкий акцентный стеклянный ореол под кольцом. */
  glow?: boolean;
  className?: string;
  alt?: string;
}

/**
 * Фирменный знак Meet — 3D-кольцо из «жидкого стекла» (или иконка-скверкл),
 * автоматически подстраивающееся под выбранный акцент `ui.aurora` и состояние записи.
 */
export function MeetRingMark({
  variant = "ring",
  size = 24,
  aurora,
  recording = false,
  glow = false,
  className = "",
  alt = "Meet",
}: Props) {
  const src = variant === "squircle" ? meetLogoUrl : meetRingUrl;
  const filter = recording
    ? "hue-rotate(92deg) saturate(1.22)"
    : aurora
      ? `hue-rotate(${AURORA_HUE_DEG[aurora] ?? "-45deg"})`
      : undefined;
  const dotSize = Math.max(5, Math.round(size * 0.28));

  return (
    <span
      className={`relative inline-flex shrink-0 select-none items-center justify-center ${className}`}
      style={{ width: size, height: size }}
    >
      {glow && (
        <span
          aria-hidden="true"
          className="pointer-events-none absolute -inset-1.5 rounded-full blur-lg"
          style={{
            background: recording
              ? "radial-gradient(circle, rgba(244, 63, 94, 0.34), transparent 72%)"
              : "radial-gradient(circle, color-mix(in oklab, var(--accent) 34%, transparent), transparent 72%)",
          }}
        />
      )}
      <img
        src={src}
        alt={alt}
        draggable={false}
        className={`meet-ring-img relative h-full w-full object-contain ${
          variant === "squircle"
            ? "drop-shadow-[0_10px_22px_rgba(15,12,35,0.36)]"
            : "drop-shadow-[0_4px_10px_rgba(15,12,35,0.22)]"
        }`}
        style={filter ? { filter } : undefined}
      />
      {recording && (
        <span
          aria-hidden="true"
          data-testid="meet-ring-rec-dot"
          className="absolute right-0 bottom-0 flex items-center justify-center"
          style={{ width: dotSize, height: dotSize }}
        >
          <span className="absolute inline-flex h-full w-full animate-ping rounded-full bg-rose-500 opacity-75" />
          <span className="relative inline-flex h-full w-full rounded-full bg-rose-500 ring-[1.5px] ring-surface" />
        </span>
      )}
    </span>
  );
}
