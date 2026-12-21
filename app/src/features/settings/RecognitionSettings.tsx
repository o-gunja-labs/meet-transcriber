import { useEffect, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  CheckCircle2,
  ChevronDown,
  Download,
  Mic,
  Plus,
  Trash2,
} from "lucide-react";
import { Button } from "../../components/ui/button";
import { InfoTip } from "../../components/ui/info-tip";
import { SelectField } from "../../components/ui/select";
import { Slider } from "../../components/ui/slider";
import { Switch } from "../../components/ui/switch";
import { Tooltip, TooltipContent, TooltipTrigger } from "../../components/ui/tooltip";
import { api } from "../../lib/ipc";
import type { AsrPreset, ReplacementRule, Settings } from "../../lib/types";
import { ModelsCatalog } from "./ModelsCatalog";

const PRESET_OPTIONS: { value: AsrPreset; label: string }[] = [
  { value: "gigaam-v4", label: "GigaAM-v4 RNN-T (RU + EN)" },
  { value: "gigaam-v4-ctc", label: "GigaAM-v4 CTC (быстрая RU + EN)" },
  { value: "gigaam-v3", label: "GigaAM-v3 RNN-T (RU)" },
  { value: "gigaam-v3-ctc", label: "GigaAM-v3 CTC (лёгкая RU)" },
  { value: "parakeet-tdt-v3", label: "Parakeet TDT v3 (25 языков)" },
  { value: "whisper-turbo-ru", label: "Whisper Turbo (русский fine-tune)" },
  { value: "whisper-turbo", label: "Whisper large-v3 turbo (99 языков)" },
  { value: "whisper-large-v3", label: "Whisper large-v3 (полный)" },
  { value: "whisper-medium", label: "Whisper medium (компактный)" },
];

const MULTILINGUAL_PRESETS = new Set<string>([
  "whisper-turbo-ru",
  "whisper-turbo",
  "whisper-large-v3",
  "whisper-medium",
]);

interface Props {
  settings: Settings;
  onPatch: (patch: Record<string, unknown>) => void;
}

export function RecognitionSettings({ settings, onPatch }: Props) {
  const qc = useQueryClient();
  const [dictOpen, setDictOpen] = useState(false);
  const [hotwordsDraft, setHotwordsDraft] = useState("");
  const [glossaryDraft, setGlossaryDraft] = useState("");
  const [newFind, setNewFind] = useState("");
  const [newReplace, setNewReplace] = useState("");
  const [enrollError, setEnrollError] = useState<string | null>(null);

  const { data: ownerVoice } = useQuery({
    queryKey: ["owner-voice"],
    queryFn: api.getOwnerVoice,
  });

  const { data: hotwords } = useQuery({
    queryKey: ["hotwords"],
    queryFn: api.getHotwords,
  });

  const { data: glossary } = useQuery({
    queryKey: ["glossary"],
    queryFn: api.getGlossary,
  });

  const { data: replacements = [] } = useQuery({
    queryKey: ["replacements"],
    queryFn: api.getReplacements,
  });

  const { data: models = [] } = useQuery({
    queryKey: ["models"],
    queryFn: api.listModels,
    staleTime: 10_000,
  });

  const selectedModel = models.find((m) => m.id === settings.asr.preset);
  const denoiserModel = models.find((m) => m.id === "gtcrn-denoiser");
  const showLanguagePicker = MULTILINGUAL_PRESETS.has(settings.asr.preset);
  const supportsDecodingMode =
    settings.asr.preset === "gigaam-v4" || settings.asr.preset === "gigaam-v3";
  const denoiseMode = settings.asr.denoise ?? "auto";
  const decodingMode = settings.asr.decoding_mode ?? "hybrid";

  useEffect(() => {
    if (hotwords !== undefined) setHotwordsDraft(hotwords);
  }, [hotwords]);

  useEffect(() => {
    if (glossary !== undefined) setGlossaryDraft(glossary);
  }, [glossary]);

  const enrollMut = useMutation({
    mutationFn: () => api.enrollOwnerVoice(5),
    onSuccess: (st) => {
      setEnrollError(null);
      qc.setQueryData(["owner-voice"], st);
    },
    onError: (e) => setEnrollError(String(e)),
  });

  const delOwnerMut = useMutation({
    mutationFn: api.deleteOwnerVoice,
    onSuccess: (st) => qc.setQueryData(["owner-voice"], st),
  });

  const saveHotwordsMut = useMutation({
    mutationFn: (text: string) => api.saveHotwords(text),
    onSuccess: () => qc.invalidateQueries({ queryKey: ["hotwords"] }),
  });

  const saveGlossaryMut = useMutation({
    mutationFn: (text: string) => api.saveGlossary(text),
    onSuccess: () => qc.invalidateQueries({ queryKey: ["glossary"] }),
  });

  const saveReplMut = useMutation({
    mutationFn: (rules: ReplacementRule[]) => api.saveReplacements(rules),
    onSuccess: () => qc.invalidateQueries({ queryKey: ["replacements"] }),
  });

  const addReplacement = () => {
    const f = newFind.trim();
    const r = newReplace.trim();
    if (!f || !r) return;
    saveReplMut.mutate([
      ...replacements,
      { find: f, replace: r, case_sensitive: false },
    ]);
    setNewFind("");
    setNewReplace("");
  };

  return (
    <div className="space-y-6">
      {/* Основные параметры распознавания */}
      <section className="overflow-hidden rounded-2xl border border-border/70 bg-surface-secondary/35">
        <div className="border-b border-separator/60 px-4 py-2.5 text-xs font-semibold text-foreground/90">
          Распознавание речи
        </div>
        <div className="divide-y divide-separator/50 px-4">
          <div className="flex items-center justify-between gap-4 py-3">
            <div>
              <div className="text-xs font-medium">Расшифровывать сразу после записи</div>
              <div className="text-[11px] text-muted">
                Автоматически превращать встречу в текст на вашем компьютере
              </div>
            </div>
            <Switch
              checked={settings.asr.auto_transcribe}
              onCheckedChange={(v) => onPatch({ asr: { auto_transcribe: v } })}
            />
          </div>

          <div className="space-y-2.5 py-3">
            <div className="flex items-center justify-between gap-4">
              <div>
                <div className="flex items-center gap-1.5 text-xs font-medium">
                  <span>Модель распознавания</span>
                  <InfoTip text="Все модели работают локально на компьютере без интернета. Для русских и ИТ-встреч лучше всего GigaAM-v4, для максимальной скорости — GigaAM-v4 CTC, для других языков — Parakeet TDT v3 или Whisper." />
                </div>
                <div className="text-[11px] text-muted">
                  Используется для расшифровки новых и повторных записей
                </div>
              </div>
              <SelectField
                aria-label="Модель по умолчанию"
                value={settings.asr.preset}
                onValueChange={(v) => onPatch({ asr: { preset: v } })}
                options={PRESET_OPTIONS}
                className="w-72"
              />
            </div>

            {selectedModel && !selectedModel.installed && (
              <div className="flex items-center justify-between gap-3 rounded-xl border border-amber-500/30 bg-amber-500/8 px-3 py-2 text-xs">
                <span className="text-amber-800 dark:text-amber-300">
                  Выбранная модель «{selectedModel.title}» ещё не скачана
                </span>
                <Button
                  size="sm"
                  variant="default"
                  className="h-7 shrink-0 gap-1.5 rounded-lg px-2.5 text-xs"
                  onClick={() => api.downloadModel(selectedModel.id)}
                >
                  <Download className="h-3.5 w-3.5" />
                  Скачать (
                  {selectedModel.size_mb >= 1024
                    ? `${(selectedModel.size_mb / 1024).toFixed(1)} ГБ`
                    : `${selectedModel.size_mb} МБ`}
                  )
                </Button>
              </div>
            )}
          </div>

          {showLanguagePicker && (
            <div className="flex items-center justify-between gap-4 py-3">
              <div>
                <div className="flex items-center gap-1.5 text-xs font-medium">
                  <span>Язык распознавания (Whisper)</span>
                  <InfoTip text="Укажите основной язык встреч или оставьте автоопределение, если на созвоне часто переходят с одного языка на другой." />
                </div>
                <div className="text-[11px] text-muted">
                  Помогает Whisper точнее выбирать алфавит и термины
                </div>
              </div>
              <SelectField
                aria-label="Язык распознавания"
                value={settings.asr.language}
                onValueChange={(v) => onPatch({ asr: { language: v } })}
                options={[
                  { value: "ru", label: "Русский" },
                  { value: "auto", label: "Автоопределение" },
                  { value: "en", label: "Английский" },
                ]}
                className="w-48"
              />
            </div>
          )}

          {supportsDecodingMode && (
            <div className="flex items-center justify-between gap-4 py-3">
              <div>
                <div className="flex items-center gap-1.5 text-xs font-medium">
                  <span>Режим точности декодирования</span>
                  <InfoTip text="Гибрид: быстрый проход + перепроверка сложных мест со словарём (почти качество Точного, в 2–3 раза быстрее). Точный: вся встреча в beam search (максимум терминов и пунктуации, в 3–4 раза медленнее Быстрого, выше нагрузка на CPU). Быстрый: только greedy, минимум времени и батареи." />
                </div>
                <div className="text-[11px] text-muted">
                  Гибрид держит баланс, Точный медленнее в 2–3 раза, Быстрый бережёт CPU
                </div>
              </div>
              <div className="inline-flex rounded-xl bg-surface p-0.5 text-xs">
                {(
                  [
                    ["hybrid", "Гибрид"],
                    ["beam", "Точный"],
                    ["fast", "Быстрый"],
                  ] as const
                ).map(([id, label]) => (
                  <button
                    key={id}
                    type="button"
                    onClick={() => onPatch({ asr: { decoding_mode: id } })}
                    className={`rounded-lg px-2.5 py-1 transition-colors ${
                      decodingMode === id
                        ? "bg-surface-secondary font-medium text-foreground shadow-2xs"
                        : "text-muted hover:text-foreground"
                    }`}
                  >
                    {label}
                  </button>
                ))}
              </div>
            </div>
          )}

          <div className="space-y-2.5 py-3">
            <div className="flex items-center justify-between gap-4">
              <div>
                <div className="flex items-center gap-1.5 text-xs font-medium">
                  <span>Нейрошумоподавление (GTCRN)</span>
                  <InfoTip text="Лёгкая локальная нейросеть (523 КБ, ~15 МБ ОЗУ) убирает вентилятор, гул и эхо комнаты. В режиме «Авто» на чистых записях не запускается вообще (0 мс), а на шумных добавляет ~15–25% ко времени расшифровки. Эта же модель используется для очистки звука при прослушивании в плеере." />
                </div>
                <div className="text-[11px] text-muted">
                  Авто не замедляет чистые звонки; также очищает звук при прослушивании в плеере
                </div>
              </div>
              <div className="inline-flex rounded-xl bg-surface p-0.5 text-xs">
                {(
                  [
                    ["auto", "Авто"],
                    ["always", "Всегда"],
                    ["off", "Выкл"],
                  ] as const
                ).map(([id, label]) => (
                  <button
                    key={id}
                    type="button"
                    onClick={() => onPatch({ asr: { denoise: id } })}
                    className={`rounded-lg px-2.5 py-1 transition-colors ${
                      denoiseMode === id
                        ? "bg-surface-secondary font-medium text-foreground shadow-2xs"
                        : "text-muted hover:text-foreground"
                    }`}
                  >
                    {label}
                  </button>
                ))}
              </div>
            </div>
            {denoiseMode !== "off" && denoiserModel && !denoiserModel.installed && (
              <div className="flex items-center justify-between gap-3 rounded-xl border border-amber-500/30 bg-amber-500/8 px-3 py-2 text-xs">
                <span className="text-amber-800 dark:text-amber-300">
                  Модель шумоподавления GTCRN (523 КБ) ещё не скачана
                </span>
                <Button
                  size="sm"
                  variant="default"
                  className="h-7 shrink-0 gap-1.5 rounded-lg px-2.5 text-xs"
                  onClick={() => api.downloadModel(denoiserModel.id)}
                >
                  <Download className="h-3.5 w-3.5" />
                  Скачать (1 МБ)
                </Button>
              </div>
            )}
          </div>

          <div className="flex items-center justify-between gap-4 py-3">
            <div>
              <div className="flex items-center gap-1.5 text-xs font-medium">
                <span>Нарезка аудио по смене спикеров</span>
                <InfoTip text="Сначала определяет смены говорящих в Pyannote, затем нарезает аудио строго по ним — меньше путаницы на стыках. На CPU без GPU почти не меняет скорость; на Mac с ANE расшифровка и диаризация идут по очереди вместо параллели (дольше на 30–50%)." />
              </div>
              <div className="text-[11px] text-muted">
                Точнее на стыках реплик, но отключает параллельную диаризацию на GPU/ANE
              </div>
            </div>
            <Switch
              checked={settings.asr.speaker_aware_chunking ?? true}
              onCheckedChange={(v) => onPatch({ asr: { speaker_aware_chunking: v } })}
            />
          </div>

          <div className="flex items-center justify-between gap-4 py-3">
            <div>
              <div className="flex items-center gap-1.5 text-xs font-medium">
                <span>Авто-вычитка терминов через ИИ</span>
                <InfoTip text="После расшифровки запускает фоновый проход через выбранный ИИ-провайдер: чинит термины и имена по вашему словарю, не меняя смысл. Идёт в фоне (текст не задерживает), но тратит токены ИИ." />
              </div>
              <div className="text-[11px] text-muted">
                Чинит термины и имена в фоне по словарю, тратит токены ИИ-провайдера
              </div>
            </div>
            <Switch
              checked={settings.llm.auto_improve}
              onCheckedChange={(v) => onPatch({ llm: { auto_improve: v } })}
            />
          </div>

          <div className="flex items-center justify-between gap-4 py-3">
            <div>
              <div className="text-xs font-medium">Ваше имя в расшифровке</div>
              <div className="text-[11px] text-muted">
                Как подписывать реплики с вашего микрофона
              </div>
            </div>
            <input
              defaultValue={settings.asr.owner_name}
              onBlur={(e) =>
                onPatch({ asr: { owner_name: e.target.value.trim() || "Вы" } })
              }
              className="w-40 rounded-xl bg-surface px-2.5 py-1.5 text-xs outline-none ring-1 ring-border/50 focus:ring-2 focus:ring-accent/50"
            />
          </div>

          <div className="flex items-center justify-between gap-4 py-3">
            <div>
              <div className="flex items-center gap-1.5 text-xs font-medium">
                <span>Различать голоса в одном микрофоне</span>
                <InfoTip text="Если в переговорной или рядом за столом говорят несколько человек в один микрофон, Meet разделит их на отдельных спикеров и сверит с базой голосов. С записанным образцом «Мой голос» точность выше, но разделение работает и без него." />
              </div>
              <div className="text-[11px] text-muted">
                Разделяет 2 и более участников при очной записи в комнате
              </div>
            </div>
            <Switch
              checked={settings.asr.mic_speakers ?? true}
              onCheckedChange={(v) => onPatch({ asr: { mic_speakers: v } })}
            />
          </div>

          <div className="flex items-center justify-between gap-4 py-3">
            <div>
              <div className="flex items-center gap-1.5 text-xs font-medium">
                <span>Убирать эхо колонок с микрофона</span>
                <InfoTip text="Если вы говорите без наушников, звук собеседников попадает в микрофон — эта опция убирает повторяющиеся реплики." />
              </div>
              <div className="text-[11px] text-muted">
                Удаляет дубли реплик собеседников
              </div>
            </div>
            <Switch
              checked={settings.asr.mic_dedupe}
              onCheckedChange={(v) => onPatch({ asr: { mic_dedupe: v } })}
            />
          </div>

          <div className="flex items-center justify-between gap-4 py-3">
            <div>
              <div className="flex items-center gap-1.5 text-xs font-medium">
                <span>Ускорение моделей (GPU / CPU)</span>
                <InfoTip text="«Авто» использует Apple Neural Engine / CoreML на Mac и CUDA на Windows с автоматическим откатом на CPU." />
              </div>
              <div className="text-[11px] text-muted">
                Если возникают ошибки видеодрайвера — переключите на CPU
              </div>
            </div>
            <div className="inline-flex rounded-xl bg-surface p-0.5 text-xs">
              {(
                [
                  ["auto", "Авто"],
                  ["gpu", "GPU"],
                  ["cpu", "CPU"],
                ] as const
              ).map(([id, label]) => (
                <button
                  key={id}
                  type="button"
                  onClick={() => onPatch({ asr: { accelerator: id } })}
                  className={`rounded-lg px-2.5 py-1 transition-colors ${
                    (settings.asr.accelerator ?? "auto") === id
                      ? "bg-surface-secondary font-medium text-foreground shadow-2xs"
                      : "text-muted hover:text-foreground"
                  }`}
                >
                  {label}
                </button>
              ))}
            </div>
          </div>

          <div className="flex items-center justify-between gap-4 py-3">
            <div>
              <div className="flex items-center gap-1.5 text-xs font-medium">
                <span>
                  Точность узнавания голосов ({Math.round(settings.asr.voice_threshold * 100)}%)
                </span>
                <InfoTip text="Если Meet путает разных людей — сдвиньте правее. Если не узнаёт уже знакомых коллег — левее." />
              </div>
              <div className="text-[11px] text-muted">
                Выше — строже, ниже — чаще узнаёт знакомые голоса
              </div>
            </div>
            <div className="w-40">
              <Slider
                aria-label="Порог узнавания голосов"
                min={0.55}
                max={0.88}
                step={0.01}
                value={[settings.asr.voice_threshold]}
                onValueChange={([val]) => {
                  if (typeof val === "number") {
                    onPatch({ asr: { voice_threshold: val } });
                  }
                }}
              />
            </div>
          </div>
        </div>
      </section>

      {/* Мой голос (OwnerVoice) */}
      <section className="overflow-hidden rounded-2xl border border-border/70 bg-surface-secondary/35">
        <div className="border-b border-separator/60 px-4 py-2.5 text-xs font-semibold text-foreground/90">
          Мой голос
        </div>
        <div className="space-y-2.5 p-4">
          <div className="flex items-center justify-between gap-4">
            <div className="min-w-0">
              <div className="flex items-center gap-2 text-xs font-medium">
                {ownerVoice?.enrolled ? (
                  <>
                    <CheckCircle2 className="h-3.5 w-3.5 text-emerald-500" />
                    <span>Образец записан (образцов: {ownerVoice.sample_count})</span>
                  </>
                ) : (
                  <span>Образец вашего голоса не записан</span>
                )}
              </div>
              <p className="mt-0.5 text-[11px] text-muted">
                Помогает отделять вас от коллег рядом в комнате и точнее определять эхо.
                Нажмите «Записать 5 с» и прочтите любую фразу обычным голосом.
              </p>
            </div>
            <div className="flex shrink-0 items-center gap-1.5">
              <Button
                size="sm"
                variant={ownerVoice?.enrolled ? "secondary" : "default"}
                disabled={enrollMut.isPending}
                onClick={() => enrollMut.mutate()}
              >
                <Mic className="h-3.5 w-3.5" />
                {enrollMut.isPending ? "Слушаю 5 с…" : "Записать 5 с"}
              </Button>
              {ownerVoice?.enrolled && (
                <Tooltip>
                  <TooltipTrigger asChild>
                    <Button
                      size="icon-sm"
                      variant="ghost"
                      aria-label="Удалить образец голоса"
                      onClick={() => delOwnerMut.mutate()}
                      className="text-muted hover:text-danger"
                    >
                      <Trash2 className="h-3.5 w-3.5" />
                    </Button>
                  </TooltipTrigger>
                  <TooltipContent side="bottom">Удалить образец голоса</TooltipContent>
                </Tooltip>
              )}
            </div>
          </div>
          {enrollError && (
            <div className="rounded-xl bg-danger/10 px-3 py-1.5 text-[11px] text-danger">
              {enrollError}
            </div>
          )}
        </div>
      </section>

      {/* Словарь терминов (Hotwords) и правила автозамен */}
      <section className="overflow-hidden rounded-2xl border border-border/70 bg-surface-secondary/35">
        <button
          type="button"
          onClick={() => setDictOpen((v) => !v)}
          className="flex w-full items-center justify-between px-4 py-3 text-left text-xs font-semibold text-foreground/90"
        >
          <span>
            Словарь терминов и автозамены ({replacements.length})
          </span>
          <ChevronDown
            className={`h-4 w-4 text-muted transition-transform ${
              dictOpen ? "rotate-180" : ""
            }`}
          />
        </button>

        {dictOpen && (
          <div className="space-y-4 border-t border-separator/60 p-4">
            <div className="space-y-1.5">
              <div className="flex items-center gap-1.5 text-xs font-medium">
                <span>Словарь редких слов и терминов</span>
                <InfoTip text="Эти слова подсказываются системе распознавания, чтобы она точнее писала названия проектов, имена коллег и аббревиатуры." />
              </div>
              <div className="text-[11px] text-muted">
                По одному слову или фразе на строку
              </div>
              <textarea
                rows={4}
                value={hotwordsDraft}
                onChange={(e) => setHotwordsDraft(e.target.value)}
                onBlur={() => saveHotwordsMut.mutate(hotwordsDraft)}
                placeholder={"Smart Monitor\nOpenSearch\nVolgaBlob\nKubernetes"}
                className="w-full rounded-xl bg-surface p-2.5 font-mono text-xs outline-none ring-1 ring-border/50 focus:ring-2 focus:ring-accent/50"
              />
            </div>

            <div className="space-y-1.5">
              <div className="flex items-center gap-1.5 text-xs font-medium">
                <span>Глоссарий терминов для ИИ (glossary.txt)</span>
                <InfoTip text="Передаётся в ассистент, живой помощник, сводки и улучшение расшифровки — объясните здесь внутренние сокращения, названия продуктов и роли команды." />
              </div>
              <div className="text-[11px] text-muted">
                Свободный формат: термин и краткое пояснение
              </div>
              <textarea
                rows={4}
                value={glossaryDraft}
                onChange={(e) => setGlossaryDraft(e.target.value)}
                onBlur={() => saveGlossaryMut.mutate(glossaryDraft)}
                placeholder={"SM — Smart Monitor, платформа наблюдаемости\nФабрика — команда контентных модулей"}
                className="w-full rounded-xl bg-surface p-2.5 font-mono text-xs outline-none ring-1 ring-border/50 focus:ring-2 focus:ring-accent/50"
              />
            </div>

            <div className="space-y-2">
              <div className="text-xs font-medium">Правила автозамен после расшифровки</div>
              {replacements.length > 0 && (
                <div className="divide-y divide-separator/50 rounded-xl bg-surface px-3">
                  {replacements.map((r, i) => (
                    <div
                      key={`${r.find}-${i}`}
                      className="flex items-center justify-between gap-2 py-2 text-xs"
                    >
                      <span className="truncate font-mono text-muted">
                        {r.find} → <strong className="text-foreground">{r.replace}</strong>
                      </span>
                      <button
                        type="button"
                        onClick={() =>
                          saveReplMut.mutate(replacements.filter((_, idx) => idx !== i))
                        }
                        className="text-muted hover:text-danger"
                      >
                        <Trash2 className="h-3.5 w-3.5" />
                      </button>
                    </div>
                  ))}
                </div>
              )}
              <div className="flex gap-1.5">
                <input
                  value={newFind}
                  onChange={(e) => setNewFind(e.target.value)}
                  placeholder="Было (например «конкарент»)"
                  className="flex-1 rounded-lg bg-surface px-2.5 py-1.5 text-xs outline-none ring-1 ring-border/50"
                />
                <input
                  value={newReplace}
                  onChange={(e) => setNewReplace(e.target.value)}
                  onKeyDown={(e) => e.key === "Enter" && addReplacement()}
                  placeholder="Стало («concurrent»)"
                  className="flex-1 rounded-lg bg-surface px-2.5 py-1.5 text-xs outline-none ring-1 ring-border/50"
                />
                <Button size="sm" variant="secondary" onClick={addReplacement}>
                  <Plus className="h-3.5 w-3.5" />
                  Добавить
                </Button>
              </div>
            </div>
          </div>
        )}
      </section>

      {/* Каталог ONNX-моделей */}
      <ModelsCatalog
        activePreset={settings.asr.preset}
        onSelectPreset={(preset) => onPatch({ asr: { preset } })}
      />
    </div>
  );
}
