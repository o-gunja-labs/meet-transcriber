import { useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { Check, ChevronDown, ChevronRight, Cpu, Sparkles } from "lucide-react";
import { Button } from "./ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuSub,
  DropdownMenuSubContent,
  DropdownMenuSubTrigger,
  DropdownMenuTrigger,
} from "./ui/dropdown-menu";
import { SelectField } from "./ui/select";
import { Spinner } from "./ui/spinner";
import { api } from "../lib/ipc";
import type { ProviderInfo } from "../lib/types";

export interface AiRunTarget {
  provider: string | null;
  model: string | null;
  label?: string;
}

const DEFAULT_PROVIDER_LABELS: Record<string, string> = {
  auto: "Авто",
  agy: "Antigravity",
  claude: "Claude Code",
  codex: "OpenAI Codex",
  openai: "Свой сервер",
};

export function formatAiTargetLabel(
  target: AiRunTarget | null | undefined,
  providers: ProviderInfo[],
): string {
  if (!target?.provider && !target?.model) return "Из настроек";
  if (target.label) return target.label;
  const provName = target.provider
    ? providers.find((p) => p.id === target.provider)?.name ??
      DEFAULT_PROVIDER_LABELS[target.provider] ??
      target.provider
    : "По умолчанию";
  return target.model ? `${provName} (${target.model})` : provName;
}

function ProviderModelsSubmenu({
  provider,
  isDefault,
  onRun,
}: {
  provider: ProviderInfo;
  isDefault: boolean;
  onRun: (target: AiRunTarget) => void;
}) {
  const [opened, setOpened] = useState(false);
  const { data: models = [], isFetching } = useQuery({
    queryKey: ["llm-models", provider.id],
    queryFn: () => api.listLlmModels(provider.id),
    enabled: opened && provider.available,
    staleTime: 60_000,
  });

  if (!provider.available) {
    return (
      <DropdownMenuItem disabled className="flex-col items-start gap-0.5 py-1.5">
        <span className="text-xs font-medium">{provider.name}</span>
        <span className="text-[10.5px] text-muted">{provider.hint || "Недоступен"}</span>
      </DropdownMenuItem>
    );
  }

  return (
    <DropdownMenuSub onOpenChange={setOpened}>
      <DropdownMenuSubTrigger className="gap-2 py-1.5">
        <Cpu className="h-3.5 w-3.5 shrink-0 text-muted" />
        <span className="flex-1 truncate">{provider.name}</span>
        {isDefault && (
          <span className="rounded bg-accent/14 px-1.5 py-px text-[9.5px] font-medium text-accent">
            По умолч.
          </span>
        )}
      </DropdownMenuSubTrigger>
      <DropdownMenuSubContent className="max-h-72 w-60 overflow-y-auto">
        <DropdownMenuItem
          onSelect={() =>
            onRun({
              provider: provider.id,
              model: null,
              label: provider.name,
            })
          }
        >
          <Sparkles className="h-3.5 w-3.5 text-accent" />
          <span className="truncate">Модель по умолчанию</span>
        </DropdownMenuItem>
        <DropdownMenuSeparator />
        {isFetching ? (
          <div className="flex items-center gap-2 px-2.5 py-2 text-[11px] text-muted">
            <Spinner size="sm" />
            <span>Загружаю модели…</span>
          </div>
        ) : models.length === 0 ? (
          <div className="px-2.5 py-2 text-[11px] text-muted">
            Список моделей не получен
          </div>
        ) : (
          models.map((m) => (
            <DropdownMenuItem
              key={m.id}
              onSelect={() =>
                onRun({
                  provider: provider.id,
                  model: m.id,
                  label: `${provider.name} (${m.label || m.id})`,
                })
              }
            >
              <span className="truncate text-xs">{m.label || m.id}</span>
            </DropdownMenuItem>
          ))
        )}
      </DropdownMenuSubContent>
    </DropdownMenuSub>
  );
}

/**
 * Сплит-кнопка запуска ИИ-итогов: основная кнопка запускает с моделью по умолчанию,
 * стрелка справа открывает выбор любого доступного провайдера и конкретной модели на один запуск
 * (не меняя глобальные настройки).
 */
export function AiRunSplitButton({
  label,
  busyLabel,
  busy,
  disabled,
  variant = "default",
  defaultProvider,
  onRun,
}: {
  label: string;
  busyLabel: string;
  busy: boolean;
  disabled?: boolean;
  variant?: "default" | "ghost" | "outline" | "secondary";
  defaultProvider?: string;
  onRun: (target?: AiRunTarget) => void;
}) {
  const { data: providers = [] } = useQuery({
    queryKey: ["llm-providers"],
    queryFn: api.listLlmProviders,
    staleTime: 60_000,
  });

  return (
    <div className="inline-flex items-center">
      <Button
        size="sm"
        variant={variant}
        disabled={disabled || busy}
        onClick={() => onRun(undefined)}
        className="h-7 gap-1.5 rounded-l-lg rounded-r-none px-2.5 text-[11.5px]"
      >
        {busy ? <Spinner size="sm" /> : <Sparkles className="h-3.5 w-3.5" />}
        {busy ? busyLabel : label}
      </Button>
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <Button
            size="sm"
            variant={variant}
            disabled={disabled || busy}
            aria-label={`${label}: выбрать модель`}
            className="h-7 w-6 rounded-l-none rounded-r-lg border-l border-current/15 px-0"
          >
            <ChevronDown className="h-3 w-3" />
          </Button>
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end" className="w-64">
          <div className="px-2 py-1 text-[10.5px] font-medium text-muted">
            Разовый запуск другой моделью
          </div>
          <DropdownMenuItem onSelect={() => onRun(undefined)}>
            <Check className="h-3.5 w-3.5 text-accent" />
            <span>Из настроек по умолчанию</span>
          </DropdownMenuItem>
          <DropdownMenuSeparator />
          {providers.map((p) => (
            <ProviderModelsSubmenu
              key={p.id}
              provider={p}
              isDefault={defaultProvider === p.id}
              onRun={(t) => onRun(t)}
            />
          ))}
        </DropdownMenuContent>
      </DropdownMenu>
    </div>
  );
}

/**
 * Компактный блок выбора провайдера и модели (для разового запуска в ImproveDialog и меню инструментов).
 */
export function AiModelPickerSection({
  value,
  onChange,
  defaultProviderLabel,
  compact = false,
}: {
  value: AiRunTarget;
  onChange: (next: AiRunTarget) => void;
  defaultProviderLabel?: string;
  compact?: boolean;
}) {
  const { data: providers = [] } = useQuery({
    queryKey: ["llm-providers"],
    queryFn: api.listLlmProviders,
    staleTime: 60_000,
  });

  const selectedProvider = value.provider ?? "";
  const { data: models = [], isFetching: modelsLoading } = useQuery({
    queryKey: ["llm-models", selectedProvider],
    queryFn: () => api.listLlmModels(selectedProvider),
    enabled: Boolean(selectedProvider),
    staleTime: 60_000,
  });

  const providerOptions = [
    {
      value: "",
      label: defaultProviderLabel
        ? `Из настроек (${defaultProviderLabel})`
        : "Из настроек",
    },
    ...providers
      .filter((p) => p.available)
      .map((p) => ({ value: p.id, label: p.name })),
  ];

  const modelOptions = [
    { value: "", label: "Модель по умолчанию" },
    ...models.map((m) => ({ value: m.id, label: m.label || m.id })),
  ];

  return (
    <div className={compact ? "space-y-1.5" : "space-y-2"}>
      <div className="flex items-center gap-1.5 text-xs font-medium text-foreground">
        <Cpu className="h-3.5 w-3.5 text-muted" />
        <span>Модель для этого запуска</span>
      </div>
      <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
        <SelectField
          compact={compact}
          aria-label="Провайдер ИИ для запуска"
          value={selectedProvider}
          onValueChange={(nextProv) => {
            const provName = providers.find((p) => p.id === nextProv)?.name;
            onChange({
              provider: nextProv || null,
              model: null,
              label: nextProv ? provName ?? nextProv : undefined,
            });
          }}
          options={providerOptions}
        />
        <SelectField
          compact={compact}
          aria-label="Модель ИИ для запуска"
          disabled={!selectedProvider || modelsLoading}
          value={value.model ?? ""}
          onValueChange={(nextModel) => {
            const provName =
              providers.find((p) => p.id === selectedProvider)?.name ??
              selectedProvider;
            const modelName =
              models.find((m) => m.id === nextModel)?.label ?? nextModel;
            onChange({
              provider: selectedProvider || null,
              model: nextModel || null,
              label: nextModel
                ? `${provName} (${modelName})`
                : provName || undefined,
            });
          }}
          options={
            modelsLoading
              ? [{ value: "", label: "Загружаю модели…" }]
              : modelOptions
          }
        />
      </div>
      {!compact && (
        <p className="flex items-center gap-1 text-[11px] text-muted">
          <ChevronRight className="h-3 w-3 shrink-0" />
          Глобальные настройки ИИ не изменяются
        </p>
      )}
    </div>
  );
}
