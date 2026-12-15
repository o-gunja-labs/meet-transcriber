import { useEffect, useState } from "react";
import { Button } from "./ui/button";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  ArrowLeft,
  ArrowRight,
  CheckCircle2,
  Cpu,
  Download,
  Mic,
  ShieldCheck,
} from "lucide-react";
import { api } from "../lib/ipc";
import { useJobsStore } from "../lib/jobsStore";

interface Props {
  open: boolean;
  isMac: boolean;
  onOpenTerms?: () => void;
  onFinish: () => void;
}

export function FirstRunWizard({ open, isMac, onOpenTerms, onFinish }: Props) {
  const qc = useQueryClient();
  const [step, setStep] = useState<1 | 2 | 3>(1);
  const downloads = useJobsStore((s) => s.downloads);

  const { data: perms } = useQuery({
    queryKey: ["audio-permissions"],
    queryFn: api.checkAudioPermissions,
    enabled: open && step === 2,
  });

  const { data: models = [] } = useQuery({
    queryKey: ["models"],
    queryFn: api.listModels,
    enabled: open && step === 3,
  });

  const reqPermMut = useMutation({
    mutationFn: (kind: "microphone" | "screen") => api.requestAudioPermission(kind),
    onSuccess: (updated) => qc.setQueryData(["audio-permissions"], updated),
  });

  const dlMut = useMutation({
    mutationFn: api.downloadDefaultModels,
  });

  useEffect(() => {
    if (open) setStep(1);
  }, [open]);

  if (!open) return null;

  const requiredModels = models.filter((m) => m.required);
  const allRequiredInstalled =
    requiredModels.length > 0 && requiredModels.every((m) => m.installed);
  const activeDownloads = Object.values(downloads);

  return (
    <div className="meet-fade-in fixed inset-0 z-50 flex items-center justify-center bg-black/55 p-6 backdrop-blur-sm">
      <div
        role="dialog"
        aria-modal="true"
        aria-label="Первичная настройка Meet"
        className="meet-popover w-full max-w-lg overflow-hidden rounded-3xl border border-border/80 bg-surface shadow-2xl"
      >
        {/* Прогресс из 3 шагов */}
        <div className="flex items-center justify-between border-b border-separator/70 px-6 py-4">
          <span className="text-xs font-semibold text-foreground">
            Настройка Meet 1.0
          </span>
          <div className="flex items-center gap-1.5">
            {[1, 2, 3].map((n) => (
              <span
                key={n}
                className={`h-1.5 rounded-full transition-all ${
                  n === step
                    ? "w-6 bg-accent"
                    : n < step
                      ? "w-3 bg-emerald-500"
                      : "w-3 bg-surface-tertiary"
                }`}
              />
            ))}
          </div>
        </div>

        <div className="px-6 py-6">
          {step === 1 && (
            <div className="space-y-4">
              <div className="flex h-11 w-11 items-center justify-center rounded-2xl bg-accent/15 text-accent">
                <ShieldCheck className="h-6 w-6" />
              </div>
              <div>
                <h2 className="text-lg font-semibold tracking-tight">
                  Добро пожаловать в Meet 1.0
                </h2>
                <p className="mt-1.5 text-xs leading-relaxed text-muted">
                  Запись звука, расшифровка и узнавание голосов работают полностью
                  локально на вашем компьютере. Никакие аудиофайлы не покидают устройство.
                  ИИ-итоги и ассистент включаются только через выбранный вами провайдер.
                </p>
              </div>
              <div className="rounded-2xl bg-surface-secondary/60 p-3.5 text-xs leading-relaxed text-foreground/90">
                Пожалуйста, предупреждайте участников созвона о записи встречи в
                соответствии с правилами вашей компании и законодательством.
                {onOpenTerms && (
                  <button
                    type="button"
                    onClick={onOpenTerms}
                    className="ml-1.5 font-medium text-accent hover:underline"
                  >
                    Подробнее об условиях
                  </button>
                )}
              </div>
            </div>
          )}

          {step === 2 && (
            <div className="space-y-4">
              <div className="flex h-11 w-11 items-center justify-center rounded-2xl bg-accent/15 text-accent">
                <Mic className="h-6 w-6" />
              </div>
              <div>
                <h2 className="text-lg font-semibold tracking-tight">
                  Разрешения и звук
                </h2>
                <p className="mt-1 text-xs text-muted">
                  Meet записывает ваш микрофон и звук собеседников на две отдельные дорожки
                  в студийном качестве Opus 48 кГц (64 кбит/с).
                </p>
              </div>

              {isMac ? (
                <div className="divide-y divide-separator/60 rounded-2xl border border-border/60 bg-surface-secondary/40 px-4">
                  <div className="flex items-center justify-between py-3">
                    <div>
                      <div className="text-xs font-medium">Микрофон</div>
                      <div className="text-[11px] text-muted">Ваша дорожка речи</div>
                    </div>
                    {perms?.microphone === "granted" ? (
                      <span className="flex items-center gap-1 text-xs font-medium text-emerald-500">
                        <CheckCircle2 className="h-4 w-4" />
                        Разрешено
                      </span>
                    ) : (
                      <Button
                        size="sm"
                        variant="secondary"
                        onClick={() => reqPermMut.mutate("microphone")}
                        className="h-7 rounded-lg text-xs"
                      >
                        Разрешить
                      </Button>
                    )}
                  </div>
                  <div className="flex items-center justify-between py-3">
                    <div>
                      <div className="text-xs font-medium">Системный звук</div>
                      <div className="text-[11px] text-muted">
                        Дорожка собеседников (Process Tap)
                      </div>
                    </div>
                    {perms?.screen_recording ? (
                      <span className="flex items-center gap-1 text-xs font-medium text-emerald-500">
                        <CheckCircle2 className="h-4 w-4" />
                        Готово
                      </span>
                    ) : (
                      <Button
                        size="sm"
                        variant="secondary"
                        onClick={() => reqPermMut.mutate("screen")}
                        className="h-7 rounded-lg text-xs"
                      >
                        Разрешить
                      </Button>
                    )}
                  </div>
                </div>
              ) : (
                <div className="rounded-2xl bg-surface-secondary/50 p-4 text-xs text-muted">
                  На Windows захват микрофона и системного звука (WASAPI Loopback) работает
                  сразу без дополнительных виртуальных кабелей.
                </div>
              )}
            </div>
          )}

          {step === 3 && (
            <div className="space-y-4">
              <div className="flex h-11 w-11 items-center justify-center rounded-2xl bg-accent/15 text-accent">
                <Cpu className="h-6 w-6" />
              </div>
              <div>
                <h2 className="text-lg font-semibold tracking-tight">
                  Модели речи ONNX
                </h2>
                <p className="mt-1 text-xs text-muted">
                  Базовый комплект (GigaAM-v4, Silero VAD, Pyannote Segmentation и WeSpeaker)
                  весит около 285 МБ и не требует токена Hugging Face.
                </p>
              </div>

              {allRequiredInstalled ? (
                <div className="flex items-center gap-2 rounded-2xl bg-emerald-500/10 p-4 text-xs font-medium text-emerald-600 dark:text-emerald-400">
                  <CheckCircle2 className="h-4 w-4 shrink-0" />
                  Все базовые модели установлены и готовы к работе!
                </div>
              ) : (
                <div className="space-y-3 rounded-2xl border border-border/60 bg-surface-secondary/40 p-4">
                  <Button
                    size="sm"
                    variant="default"
                    disabled={dlMut.isPending || activeDownloads.length > 0}
                    onClick={() => dlMut.mutate()}
                    className="h-8 gap-1.5 rounded-xl px-4 text-xs"
                  >
                    <Download className="h-3.5 w-3.5" />
                    {activeDownloads.length > 0
                      ? "Скачиваю модели…"
                      : "Скачать базовый комплект (285 МБ)"}
                  </Button>
                  {activeDownloads.map((d) => {
                    const pct =
                      d.total_bytes > 0
                        ? Math.round((d.downloaded_bytes / d.total_bytes) * 100)
                        : 0;
                    return (
                      <div key={d.model_id} className="space-y-1 text-[11px]">
                        <div className="flex justify-between text-muted">
                          <span>{d.model_id}</span>
                          <span className="font-mono">{pct}%</span>
                        </div>
                        <div className="h-1.5 overflow-hidden rounded-full bg-surface-tertiary">
                          <div
                            className="h-full rounded-full bg-accent transition-all"
                            style={{ width: `${pct}%` }}
                          />
                        </div>
                      </div>
                    );
                  })}
                </div>
              )}
            </div>
          )}
        </div>

        {/* Нижняя панель навигации с кнопкой «Назад» */}
        <div className="flex items-center justify-between border-t border-separator/70 bg-surface-secondary/30 px-6 py-3.5">
          <div>
            {step > 1 ? (
              <Button
                size="sm"
                variant="ghost"
                onClick={() => setStep((s) => (s === 3 ? 2 : 1))}
                className="h-8 gap-1 rounded-xl text-xs text-muted hover:text-foreground"
              >
                <ArrowLeft className="h-3.5 w-3.5" />
                Назад
              </Button>
            ) : (
              <Button
                size="sm"
                variant="ghost"
                onClick={onFinish}
                className="h-8 rounded-xl text-xs text-muted hover:text-foreground"
              >
                Пропустить
              </Button>
            )}
          </div>

          {step < 3 ? (
            <Button
              size="sm"
              variant="default"
              onClick={() => setStep((s) => (s === 1 ? 2 : 3))}
              className="h-8 gap-1.5 rounded-xl px-4 text-xs"
            >
              {step === 1 ? "Принять и продолжить" : "Далее"}
              <ArrowRight className="h-3.5 w-3.5" />
            </Button>
          ) : (
            <Button
              size="sm"
              variant="default"
              onClick={onFinish}
              className="h-8 rounded-xl px-4 text-xs"
            >
              Открыть Meet
            </Button>
          )}
        </div>
      </div>
    </div>
  );
}
