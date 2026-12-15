import { Button } from "../../components/ui/button";
import { Switch } from "../../components/ui/switch";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { CheckCircle2, RefreshCw, ShieldAlert } from "lucide-react";
import { api } from "../../lib/ipc";
import { useRecordingStore } from "../../lib/recordingStore";
import type { Settings } from "../../lib/types";

interface Props {
  settings: Settings;
  onPatch: (patch: Record<string, unknown>) => void;
  isMac: boolean;
}

const BITRATE_PRESETS = [
  { kbps: 32, label: "32 кбит/с", hint: "Компактно (29 МБ/ч)" },
  { kbps: 64, label: "64 кбит/с", hint: "Студийный голос (58 МБ/ч)" },
  { kbps: 96, label: "96 кбит/с", hint: "Максимум (86 МБ/ч)" },
] as const;

export function AudioSettings({ settings, onPatch, isMac }: Props) {
  const qc = useQueryClient();
  const watcher = useRecordingStore((s) => s.watcher);

  const { data: devices, isFetching: devLoading } = useQuery({
    queryKey: ["audio-devices"],
    queryFn: api.listAudioDevices,
    staleTime: 10_000,
  });

  const { data: perms } = useQuery({
    queryKey: ["audio-permissions"],
    queryFn: api.checkAudioPermissions,
    staleTime: 5_000,
  });

  const reqPermMut = useMutation({
    mutationFn: (kind: "microphone" | "screen") => api.requestAudioPermission(kind),
    onSuccess: (updated) => {
      qc.setQueryData(["audio-permissions"], updated);
    },
  });

  const bitrate = settings.recording.opus_bitrate_kbps ?? 64;

  return (
    <div className="space-y-6">
      {isMac && perms && (
        <section className="overflow-hidden rounded-2xl border border-border/70 bg-surface-secondary/35">
          <div className="flex items-center justify-between border-b border-separator/60 px-4 py-2.5">
            <span className="text-xs font-semibold text-foreground/90">
              Разрешения macOS
            </span>
            <button
              type="button"
              onClick={() => qc.invalidateQueries({ queryKey: ["audio-permissions"] })}
              className="flex items-center gap-1 text-[11px] text-muted hover:text-foreground"
            >
              <RefreshCw className="h-3 w-3" />
              Проверить
            </button>
          </div>
          <div className="divide-y divide-separator/50 px-4">
            <div className="flex items-center justify-between gap-4 py-3">
              <div>
                <div className="text-xs font-medium">Микрофон</div>
                <div className="text-[11px] text-muted">
                  Для записи вашей дорожки и живой расшифровки
                </div>
              </div>
              {perms.microphone === "granted" ? (
                <span className="flex items-center gap-1 text-xs font-medium text-emerald-600 dark:text-emerald-400">
                  <CheckCircle2 className="h-3.5 w-3.5" />
                  Разрешено
                </span>
              ) : (
                <Button
                  size="sm"
                  variant="secondary"
                  disabled={reqPermMut.isPending}
                  onClick={() => reqPermMut.mutate("microphone")}
                  className="h-7 rounded-lg text-xs"
                >
                  <ShieldAlert className="h-3.5 w-3.5" />
                  Запросить доступ
                </Button>
              )}
            </div>

            <div className="flex items-center justify-between gap-4 py-3">
              <div>
                <div className="text-xs font-medium">Системный звук / Запись экрана</div>
                <div className="text-[11px] text-muted">
                  {settings.recording.mac_capture === "process_tap"
                    ? "CoreAudio Process Tap работает без значка записи экрана"
                    : "ScreenCaptureKit требует разрешение «Запись экрана»"}
                </div>
              </div>
              {perms.screen_recording ? (
                <span className="flex items-center gap-1 text-xs font-medium text-emerald-600 dark:text-emerald-400">
                  <CheckCircle2 className="h-3.5 w-3.5" />
                  Готово
                </span>
              ) : (
                <Button
                  size="sm"
                  variant="secondary"
                  disabled={reqPermMut.isPending}
                  onClick={() => reqPermMut.mutate("screen")}
                  className="h-7 rounded-lg text-xs"
                >
                  <ShieldAlert className="h-3.5 w-3.5" />
                  Запросить доступ
                </Button>
              )}
            </div>
          </div>
        </section>
      )}

      {/* Устройства и режим захвата */}
      <section className="overflow-hidden rounded-2xl border border-border/70 bg-surface-secondary/35">
        <div className="flex items-center justify-between border-b border-separator/60 px-4 py-2.5">
          <span className="text-xs font-semibold text-foreground/90">
            Устройства и захват
          </span>
          <button
            type="button"
            onClick={() => qc.invalidateQueries({ queryKey: ["audio-devices"] })}
            className="flex items-center gap-1 text-[11px] text-muted hover:text-foreground"
          >
            <RefreshCw className={`h-3 w-3 ${devLoading ? "animate-spin" : ""}`} />
            Обновить список
          </button>
        </div>

        <div className="divide-y divide-separator/50 px-4">
          <div className="flex items-center justify-between gap-4 py-3">
            <div className="min-w-0">
              <div className="text-xs font-medium">Микрофон</div>
              <div className="text-[11px] text-muted">
                По умолчанию выбирается системный микрофон
              </div>
            </div>
            <select
              value={settings.recording.mic_device ?? ""}
              onChange={(e) =>
                onPatch({
                  recording: { mic_device: e.target.value || null },
                })
              }
              className="max-w-[240px] rounded-xl bg-surface px-2.5 py-1.5 text-xs outline-none ring-1 ring-border/50 focus:ring-2 focus:ring-accent/50"
            >
              <option value="">По умолчанию в системе</option>
              {(devices?.inputs ?? []).map((d) => (
                <option key={d.name} value={d.name}>
                  {d.name}
                  {d.is_bluetooth ? " (Bluetooth)" : ""}
                  {d.is_default ? " — системный" : ""}
                </option>
              ))}
            </select>
          </div>

          {isMac ? (
            <div className="flex items-center justify-between gap-4 py-3">
              <div className="min-w-0">
                <div className="text-xs font-medium">Захват системного звука</div>
                <div className="text-[11px] text-muted">
                  Process Tap не показывает фиолетовый значок записи экрана
                </div>
              </div>
              <div className="inline-flex rounded-xl bg-surface p-0.5 text-xs">
                {(
                  [
                    ["process_tap", "Process Tap"],
                    ["screencapturekit", "ScreenCaptureKit"],
                  ] as const
                ).map(([id, label]) => (
                  <button
                    key={id}
                    type="button"
                    onClick={() => onPatch({ recording: { mac_capture: id } })}
                    className={`rounded-lg px-2.5 py-1 transition-colors ${
                      settings.recording.mac_capture === id
                        ? "bg-surface-secondary font-medium text-foreground shadow-2xs"
                        : "text-muted hover:text-foreground"
                    }`}
                  >
                    {label}
                  </button>
                ))}
              </div>
            </div>
          ) : (
            <div className="flex items-center justify-between gap-4 py-3">
              <div className="min-w-0">
                <div className="text-xs font-medium">Системный звук (WASAPI Loopback)</div>
                <div className="text-[11px] text-muted">
                  Устройство воспроизведения, с которого пишется дорожка собеседников
                </div>
              </div>
              <select
                value={settings.recording.sys_device ?? ""}
                onChange={(e) =>
                  onPatch({
                    recording: { sys_device: e.target.value || null },
                  })
                }
                className="max-w-[240px] rounded-xl bg-surface px-2.5 py-1.5 text-xs outline-none ring-1 ring-border/50 focus:ring-2 focus:ring-accent/50"
              >
                <option value="">Выход по умолчанию</option>
                {(devices?.outputs ?? []).map((d) => (
                  <option key={d.name} value={d.name}>
                    {d.name}
                    {d.is_default ? " — системный" : ""}
                  </option>
                ))}
              </select>
            </div>
          )}

          <div className="flex items-center justify-between gap-4 py-3">
            <div className="min-w-0">
              <div className="text-xs font-medium">
                Обходить Bluetooth-микрофон по умолчанию
              </div>
              <div className="text-[11px] text-muted">
                Сохраняет высокое качество звука в наушниках вместо гарнитурного режима HFP
              </div>
            </div>
            <Switch
              checked={settings.recording.skip_bluetooth_mic}
              onCheckedChange={(v) => onPatch({ recording: { skip_bluetooth_mic: v } })}
            />
          </div>
        </div>
      </section>

      {/* Качество аудиозаписи (48 кГц Fullband Opus) */}
      <section className="overflow-hidden rounded-2xl border border-border/70 bg-surface-secondary/35">
        <div className="border-b border-separator/60 px-4 py-2.5 text-xs font-semibold text-foreground/90">
          Качество записи (Opus 48 кГц Fullband)
        </div>
        <div className="p-4">
          <div className="grid grid-cols-3 gap-2">
            {BITRATE_PRESETS.map((preset) => {
              const selected = bitrate === preset.kbps;
              return (
                <button
                  key={preset.kbps}
                  type="button"
                  onClick={() =>
                    onPatch({
                      recording: {
                        sample_rate: 48_000,
                        opus_bitrate_kbps: preset.kbps,
                      },
                    })
                  }
                  className={`flex flex-col items-start rounded-xl border p-3 text-left transition-colors ${
                    selected
                      ? "border-accent bg-surface shadow-xs"
                      : "border-border/50 bg-surface/50 hover:bg-surface"
                  }`}
                >
                  <span className="text-xs font-semibold text-foreground">
                    {preset.label}
                  </span>
                  <span className="mt-0.5 text-[11px] text-muted">
                    {preset.hint}
                  </span>
                </button>
              );
            })}
          </div>
        </div>
      </section>

      {/* Автозапись звонков */}
      <section className="overflow-hidden rounded-2xl border border-border/70 bg-surface-secondary/35">
        <div className="flex items-center justify-between border-b border-separator/60 px-4 py-2.5">
          <span className="text-xs font-semibold text-foreground/90">
            Автозапись звонков
          </span>
          {settings.auto_record.enabled && (
            <span className="text-[11px] text-emerald-600 dark:text-emerald-400">
              {watcher.in_call && watcher.active_app
                ? `В звонке: ${watcher.active_app}`
                : "Слежение активно"}
            </span>
          )}
        </div>
        <div className="divide-y divide-separator/50 px-4">
          <div className="flex items-center justify-between gap-4 py-3">
            <div className="min-w-0">
              <div className="text-xs font-medium">Автоматически записывать звонки</div>
              <div className="text-[11px] text-muted">
                Zoom, Teams, Dion, Яндекс Телемост и звонки в браузере
              </div>
            </div>
            <Switch
              checked={settings.auto_record.enabled}
              onCheckedChange={(v) => onPatch({ auto_record: { enabled: v } })}
            />
          </div>

          <div className="flex items-center justify-between gap-4 py-3">
            <div className="min-w-0">
              <div className="text-xs font-medium">Ждать возвращения после обрыва, мин</div>
              <div className="text-[11px] text-muted">
                Переподключение к созвону не разобьёт запись на два файла
              </div>
            </div>
            <input
              type="number"
              min={1}
              max={60}
              defaultValue={settings.auto_record.grace_minutes}
              onBlur={(e) =>
                onPatch({
                  auto_record: {
                    grace_minutes: Math.max(1, Number(e.target.value) || 10),
                  },
                })
              }
              className="w-20 rounded-xl bg-surface px-2.5 py-1 text-right text-xs outline-none focus:ring-2 focus:ring-accent/50"
            />
          </div>

          <div className="flex items-center justify-between gap-4 py-3">
            <div className="min-w-0">
              <div className="text-xs font-medium">
                Проверять сайт звонка в заголовке браузера
              </div>
              <div className="text-[11px] text-muted">
                Не начинает запись при голосовом поиске или диктовке на обычных сайтах
              </div>
            </div>
            <Switch
              checked={settings.auto_record.browser_require_site}
              onCheckedChange={(v) =>
                onPatch({ auto_record: { browser_require_site: v } })
              }
            />
          </div>
        </div>
      </section>
    </div>
  );
}
