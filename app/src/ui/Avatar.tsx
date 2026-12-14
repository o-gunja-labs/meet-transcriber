import { Avatar as HeroAvatar } from "@heroui/react";
import { useEffect, useState, type CSSProperties } from "react";
import { avatarUrl, type Endpoint } from "../lib/api";
import { initials, initialsFontSize, isUnnamed } from "../lib/speakers";
import "./avatar.css";

type Props = {
  name: string;
  color?: string;
  hasAvatar?: boolean;
  version?: number;
  size?: number;
  endpoint?: Endpoint | null;
};

/**
 * Круглый аватар на HeroUI v3 (`@heroui/react` `Avatar`): картинка человека,
 * иначе инициалы. Цвет человека — кольцом (`--person`) на поверхности HeroUI;
 * неназванный спикер — приглушённый, с тонким кольцом.
 */
export function Avatar({ name, color, hasAvatar, version = 0, size = 24, endpoint }: Props) {
  const [broken, setBroken] = useState(false);
  useEffect(() => setBroken(false), [name, version]);
  const unnamed = isUnnamed(name);
  const person = !unnamed && !!color;
  const style = {
    width: size, height: size, fontSize: initialsFontSize(size, initials(name)),
    ...(person ? { "--person": color } : {}),
  } as CSSProperties;
  const cls = [unnamed ? "avatar--unnamed" : "", person ? "avatar--person" : ""].filter(Boolean).join(" ");
  const showPhoto = hasAvatar && endpoint && !broken && !unnamed;
  return (
    <HeroAvatar className={cls || undefined} style={style} aria-hidden="true">
      {showPhoto ? (
        <img className="avatar__image" src={avatarUrl(endpoint, name, version)} alt="" onError={() => setBroken(true)} />
      ) : (
        <HeroAvatar.Fallback className="avatar__initials">{initials(name)}</HeroAvatar.Fallback>
      )}
    </HeroAvatar>
  );
}
