import { Disclosure as HeroDisclosure } from "@heroui/react";
import { useState, type ReactNode } from "react";
import { ChevronRight } from "lucide-react";
import { Icon } from "./Icon";
import "./primitives.css";

/**
 * Раскрывающийся блок на HeroUI v3 (`@heroui/react` `Disclosure`): доступная
 * кнопка с `aria-expanded` / `aria-controls`, поворачивающийся шеврон и
 * ленивый рендер содержимого.
 */
export function Disclosure({ title, children, defaultOpen = false, open: controlled, onToggle, className = "" }: {
  title: ReactNode;
  children: ReactNode;
  defaultOpen?: boolean;
  open?: boolean;
  onToggle?: (open: boolean) => void;
  className?: string;
}) {
  const [own, setOwn] = useState(defaultOpen);
  const open = controlled ?? own;
  const handleChange = (next: boolean) => {
    setOwn(next);
    onToggle?.(next);
  };
  return (
    <HeroDisclosure
      isExpanded={open}
      onExpandedChange={handleChange}
      className={`${open ? "disclosure--open" : ""} ${className}`.trim() || undefined}
    >
      <HeroDisclosure.Heading>
        <HeroDisclosure.Trigger className="disclosure__head">
          <Icon as={ChevronRight} size="sm" className="disclosure__chevron" />
          <span>{title}</span>
        </HeroDisclosure.Trigger>
      </HeroDisclosure.Heading>
      <HeroDisclosure.Content>
        <HeroDisclosure.Body className="disclosure__body">
          {open ? children : null}
        </HeroDisclosure.Body>
      </HeroDisclosure.Content>
    </HeroDisclosure>
  );
}
