import { useEffect, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  CheckCircle2,
  ChevronDown,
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
import type { ReplacementRule, Settings } from "../../lib/types";
import { ModelsCatalog } from "./ModelsCatalog";

interface Props {
  settings: Settings;
  onPatch: (patch: Record<string, unknown>) => void;
}

export function RecognitionSettings({ settings, onPatch }: Props) {
  const qc = useQueryClient();
  const [dictOpen, setDictOpen] = useState(false);
  const [hotwordsDraft, setHotwordsDraft] = useState("");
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

  const { data: replacements = [] } = useQuery({
    queryKey: ["replacements"],
    queryFn: api.getReplacements,
  });

  useEffect(() => {
    if (hotwords !== undefined) setHotwordsDraft(hotwords);
  }, [hotwords]);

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

          <div className="flex items-center justify-between gap-4 py-3">
            <div>
              <div className="flex items-center gap-1.5 text-xs font-medium">
                <span>Язык и модель</span>
                <InfoTip text="Обе модели работают прямо на вашем компьютере без интернета. Для русского лучше подходит GigaAM, для смешанных встреч — Whisper." />
              </div>
              <div className="text-[11px] text-muted">
                Для русских или мультиязычных встреч
              </div>
            </div>
            <SelectField
              aria-label="Модель по умолчанию"
              value={settings.asr.preset}
              onValueChange={(v) => onPatch({ asr: { preset: v } })}
              options={[
                { value: "gigaam-v4", label: "Русский (GigaAM-v4)" },
                { value: "whisper-turbo", label: "Мультиязычный (Whisper Turbo)" },
              ]}
              className="w-60"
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
      <ModelsCatalog />
    </div>
  );
}
