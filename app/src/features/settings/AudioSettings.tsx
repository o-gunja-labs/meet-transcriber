import { useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Activity,
  CheckCircle2,
  ChevronDown,
  Plus,
  RefreshCw,
  ShieldAlert,
  X,
} from "lucide-react";
import { Button } from "../../components/ui/button";
import { InfoTip } from "../../components/ui/info-tip";
import { SelectField } from "../../components/ui/select";
import { Switch } from "../../components/ui/switch";
import { Tooltip, TooltipContent, TooltipTrigger } from "../../components/ui/tooltip";
import { api } from "../../lib/ipc";
import { useRecordingStore } from "../../lib/recordingStore";
import type { ProcessTapCheck, Settings } from "../../lib/types";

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
  const [tapCheck, setTapCheck] = useState<ProcessTapCheck | null>(null);
  const [listsOpen, setListsOpen] = useState(false);
  const [newProc, setNewProc] = useState("");
  const [newSite, setNewSite] = useState("");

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

  const checkTapMut = useMutation({
    mutationFn: () => api.checkProcessTap(3),
    onSuccess: setTapCheck,
  });

  const bitrate = settings.recording.opus_bitrate_kbps ?? 64;

  const addProcess = () => {
    const clean = newProc.trim();
    if (!clean || settings.auto_record.processes.includes(clean)) return;
    onPatch({
      auto_record: { processes: [...settings.auto_record.processes, clean] },
    });
    setNewProc("");
  };

  const removeProcess = (name: string) => {
    onPatch({
      auto_record: {
        processes: settings.auto_record.processes.filter((p) => p !== name),
      },
    });
  };

  const addSite = () => {
    const clean = newSite.trim();
    if (!clean || settings.auto_record.call_sites.includes(clean)) return;
    onPatch({
      auto_record: { call_sites: [...settings.auto_record.call_sites, clean] },
    });
    setNewSite("");
  };

  const removeSite = (site: string) => {
    onPatch({
      auto_record: {
        call_sites: settings.auto_record.call_sites.filter((s) => s !== site),
      },
    });
  };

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

            <div className="flex flex-col gap-2 py-3">
              <div className="flex items-center justify-between gap-4">
                <div>
                  <div className="text-xs font-medium">Системный звук / Запись экрана</div>
                  <div className="text-[11px] text-muted">
                    {settings.recording.mac_capture === "process_tap"
                      ? "CoreAudio Process Tap работает без значка записи экрана"
                      : "ScreenCaptureKit требует разрешение «Запись экрана»"}
                  </div>
                </div>
                <div className="flex items-center gap-1.5">
                  <Button
                    size="sm"
                    variant="outline"
                    disabled={checkTapMut.isPending}
                    onClick={() => checkTapMut.mutate()}
                    className="h-7 text-xs"
                  >
                    <Activity className="h-3.5 w-3.5" />
                    {checkTapMut.isPending ? "Слушаю 3 с…" : "Тест захвата"}
                  </Button>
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
                      Разрешить
                    </Button>
                  )}
                </div>
              </div>
              {tapCheck && (
                <div
                  className={`rounded-xl px-3 py-1.5 text-[11px] ${
                    tapCheck.ok
                      ? "bg-emerald-500/12 text-emerald-700 dark:text-emerald-300"
                      : "bg-amber-500/12 text-amber-700 dark:text-amber-300"
                  }`}
                >
                  {tapCheck.message}
                </div>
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
            <SelectField
              aria-label="Микрофон"
              value={settings.recording.mic_device ?? ""}
              onValueChange={(v) =>
                onPatch({
                  recording: { mic_device: v || null },
                })
              }
              options={[
                { value: "", label: "По умолчанию в системе" },
                ...(devices?.inputs ?? []).map((d) => ({
                  value: d.name,
                  label: `${d.name}${d.is_bluetooth ? " (Bluetooth)" : ""}${
                    d.is_default ? " — системный" : ""
                  }`,
                })),
              ]}
              className="w-60"
            />
          </div>

          {isMac ? (
            <div className="flex items-center justify-between gap-4 py-3">
              <div className="min-w-0">
                <div className="flex items-center gap-1.5 text-xs font-medium">
                  <span>Захват системного звука</span>
                  <InfoTip text="Process Tap записывает звук незаметно без значка записи экрана в строке меню. ScreenCaptureKit — запасной вариант." />
                </div>
                <div className="text-[11px] text-muted">
                  Способ записи звука других приложений
                </div>
              </div>
              <div className="inline-flex rounded-xl bg-surface p-0.5 text-xs">
                {(
                  [
                    ["process_tap", "Прямой", "Process Tap — без значка записи экрана"],
                    ["screencapturekit", "Системный", "ScreenCaptureKit — запасной способ"],
                  ] as const
                ).map(([id, label, tip]) => (
                  <Tooltip key={id}>
                    <TooltipTrigger asChild>
                      <button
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
                    </TooltipTrigger>
                    <TooltipContent side="bottom">{tip}</TooltipContent>
                  </Tooltip>
                ))}
              </div>
            </div>
          ) : (
            <div className="flex items-center justify-between gap-4 py-3">
              <div className="min-w-0">
                <div className="flex items-center gap-1.5 text-xs font-medium">
                  <span>Звук собеседников</span>
                  <InfoTip text="Устройство вывода, звук с которого записывается на дорожку собеседников." />
                </div>
                <div className="text-[11px] text-muted">
                  Наушники или колонки, через которые вы слушаете звонок
                </div>
              </div>
              <SelectField
                aria-label="Системный звук"
                value={settings.recording.sys_device ?? ""}
                onValueChange={(v) =>
                  onPatch({
                    recording: { sys_device: v || null },
                  })
                }
                options={[
                  { value: "", label: "Выход по умолчанию" },
                  ...(devices?.outputs ?? []).map((d) => ({
                    value: d.name,
                    label: `${d.name}${d.is_default ? " — системный" : ""}`,
                  })),
                ]}
                className="w-60"
              />
            </div>
          )}

          <div className="flex items-center justify-between gap-4 py-3">
            <div className="min-w-0">
              <div className="flex items-center gap-1.5 text-xs font-medium">
                <span>Не переключать Bluetooth-наушники в режим гарнитуры</span>
                <InfoTip text="Многие Bluetooth-наушники сильно ухудшают звук при включении их микрофона. Если включить эту опцию, Meet возьмёт микрофон ноутбука или внешний." />
              </div>
              <div className="text-[11px] text-muted">
                Сохраняет чистый звук в наушниках во время звонка
              </div>
            </div>
            <Switch
              checked={settings.recording.skip_bluetooth_mic}
              onCheckedChange={(v) => onPatch({ recording: { skip_bluetooth_mic: v } })}
            />
          </div>

          <div className="flex items-center justify-between gap-4 py-3">
            <div className="min-w-0">
              <div className="flex items-center gap-1.5 text-xs font-medium">
                <span>Автозавершение при тишине</span>
                <InfoTip text="Если на микрофоне и у собеседников нет речи дольше выбранного времени, запись остановится и сохранится автоматически. За минуту до остановки появится кнопка «Не останавливать»." />
              </div>
              <div className="text-[11px] text-muted">
                Защита от забытой записи после окончания встречи
              </div>
            </div>
            <SelectField
              aria-label="Автозавершение при тишине"
              value={String(settings.recording.auto_stop_silence_minutes ?? 15)}
              onValueChange={(v) =>
                onPatch({
                  recording: { auto_stop_silence_minutes: Number(v) || 0 },
                })
              }
              options={[
                { value: "0", label: "Выключено" },
                { value: "5", label: "Через 5 мин" },
                { value: "10", label: "Через 10 мин" },
                { value: "15", label: "Через 15 мин" },
                { value: "30", label: "Через 30 мин" },
                { value: "60", label: "Через 60 мин" },
              ]}
              className="w-44"
            />
          </div>

          <div className="flex items-center justify-between gap-4 py-3">
            <div className="min-w-0">
              <div className="flex items-center gap-1.5 text-xs font-medium">
                <span>Автозахват слайдов экрана</span>
                <InfoTip text="Во время записи Meet раз в 10 секунд проверяет экран и сохраняет PNG-кадр, только если картинка заметно изменилась (сменился слайд, схема или график). Кадры прикрепляются к карточке встречи и выгружаются в Obsidian." />
              </div>
              <div className="text-[11px] text-muted">
                Можно также быстро включать и выключать прямо в шапке идущей встречи
              </div>
            </div>
            <Switch
              checked={Boolean(settings.recording.auto_slides)}
              onCheckedChange={(v) => onPatch({ recording: { auto_slides: v } })}
            />
          </div>
        </div>
      </section>

      {/* Качество аудиозаписи */}
      <section className="overflow-hidden rounded-2xl border border-border/70 bg-surface-secondary/35">
        <div className="flex items-center gap-1.5 border-b border-separator/60 px-4 py-2.5 text-xs font-semibold text-foreground/90">
          <span>Качество записи</span>
          <InfoTip text="Влияет на чёткость голоса и размер файлов на диске. 64 кбит/с — оптимальный баланс для большинства встреч." />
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
              <div className="flex items-center gap-1.5 text-xs font-medium">
                <span>Ждать возвращения после обрыва, мин</span>
                <InfoTip text="Если вы вылетели из созвона и вернулись в течение этого времени, встреча продолжится в ту же запись." />
              </div>
              <div className="text-[11px] text-muted">
                Переподключение не разобьёт звонок на две записи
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
              className="w-20 rounded-xl bg-surface px-2.5 py-1 text-right text-xs outline-none ring-1 ring-border/40 focus:ring-2 focus:ring-accent/50"
            />
          </div>

          <div className="flex items-center justify-between gap-4 py-3">
            <div className="min-w-0">
              <div className="flex items-center gap-1.5 text-xs font-medium">
                <span>Минимальная длительность автозаписи, с</span>
                <InfoTip text="Если автозапись оказалась короче этого порога (после вычета времени ожидания), файл сохраняется на диске, но авторасшифровка и хуки не запускаются." />
              </div>
              <div className="text-[11px] text-muted">
                Короткие случайные срабатывания не тратят ресурсы на расшифровку
              </div>
            </div>
            <input
              key={settings.auto_record.min_call_seconds}
              type="number"
              min={0}
              max={600}
              defaultValue={settings.auto_record.min_call_seconds}
              onBlur={(e) =>
                onPatch({
                  auto_record: {
                    min_call_seconds: Math.max(0, Number(e.target.value) || 0),
                  },
                })
              }
              className="w-20 rounded-xl bg-surface px-2.5 py-1 text-right text-xs outline-none ring-1 ring-border/40 focus:ring-2 focus:ring-accent/50"
            />
          </div>

          <div className="flex items-center justify-between gap-4 py-3">
            <div className="min-w-0">
              <div className="flex items-center gap-1.5 text-xs font-medium">
                <span>Проверять сайт звонка в браузере</span>
                <InfoTip text="Meet сверяет название открытой вкладки со списком сервисов звонков, чтобы не включаться на голосовом поиске." />
              </div>
              <div className="text-[11px] text-muted">
                Не включает запись при диктовке на обычных сайтах
              </div>
            </div>
            <Switch
              checked={settings.auto_record.browser_require_site}
              onCheckedChange={(v) =>
                onPatch({ auto_record: { browser_require_site: v } })
              }
            />
          </div>

          {/* Раскрываемый список программ и сайтов звонков (не перегружает экран) */}
          <div className="py-3">
            <button
              type="button"
              onClick={() => setListsOpen((v) => !v)}
              className="flex w-full items-center justify-between text-xs font-medium text-foreground/90"
            >
              <span>
                Программы ({settings.auto_record.processes.length}) и сайты звонков (
                {settings.auto_record.call_sites.length})
              </span>
              <ChevronDown
                className={`h-4 w-4 text-muted transition-transform ${
                  listsOpen ? "rotate-180" : ""
                }`}
              />
            </button>

            {listsOpen && (
              <div className="mt-3 space-y-4">
                <div className="space-y-2">
                  <div className="text-[11px] font-medium text-muted">
                    Процессы приложений для звонков
                  </div>
                  <div className="flex flex-wrap gap-1.5">
                    {settings.auto_record.processes.map((proc) => (
                      <span
                        key={proc}
                        className="inline-flex items-center gap-1 rounded-lg bg-surface px-2 py-1 font-mono text-[11px] ring-1 ring-border/50"
                      >
                        {proc}
                        <button
                          type="button"
                          onClick={() => removeProcess(proc)}
                          className="text-muted hover:text-danger"
                        >
                          <X className="h-3 w-3" />
                        </button>
                      </span>
                    ))}
                  </div>
                  <div className="flex gap-1.5">
                    <input
                      value={newProc}
                      onChange={(e) => setNewProc(e.target.value)}
                      onKeyDown={(e) => e.key === "Enter" && addProcess()}
                      placeholder="Например Slack или Discord"
                      className="flex-1 rounded-lg bg-surface px-2.5 py-1 text-xs outline-none ring-1 ring-border/50"
                    />
                    <Button size="sm" variant="secondary" onClick={addProcess}>
                      <Plus className="h-3.5 w-3.5" />
                      Добавить
                    </Button>
                  </div>
                </div>

                <div className="space-y-2">
                  <div className="text-[11px] font-medium text-muted">
                    Подстроки в заголовке окна браузера
                  </div>
                  <div className="flex flex-wrap gap-1.5">
                    {settings.auto_record.call_sites.map((site) => (
                      <span
                        key={site}
                        className="inline-flex items-center gap-1 rounded-lg bg-surface px-2 py-1 text-[11px] ring-1 ring-border/50"
                      >
                        {site}
                        <button
                          type="button"
                          onClick={() => removeSite(site)}
                          className="text-muted hover:text-danger"
                        >
                          <X className="h-3 w-3" />
                        </button>
                      </span>
                    ))}
                  </div>
                  <div className="flex gap-1.5">
                    <input
                      value={newSite}
                      onChange={(e) => setNewSite(e.target.value)}
                      onKeyDown={(e) => e.key === "Enter" && addSite()}
                      placeholder="Например Контур Толк или SalutJazz"
                      className="flex-1 rounded-lg bg-surface px-2.5 py-1 text-xs outline-none ring-1 ring-border/50"
                    />
                    <Button size="sm" variant="secondary" onClick={addSite}>
                      <Plus className="h-3.5 w-3.5" />
                      Добавить
                    </Button>
                  </div>
                </div>
              </div>
            )}
          </div>
        </div>
      </section>
    </div>
  );
}
