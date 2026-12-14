import { useCallback, useEffect, useState, useSyncExternalStore } from "react";
import { Alert } from "@heroui/react";
import { RefreshCw } from "lucide-react";
import {
  type Endpoint, type Model, type ModelsState, canDownloadModel, downloadModel, getModels, isGigaam, removeModel,
} from "../../lib/api";
import { errorText } from "../../lib/format";
import { inTauri, retryGigaamInstall } from "../../lib/shell";
import { jobActive, useTrackedJobs } from "../../state/useTrackedJob";
import type { Job } from "../../lib/types";
import { Button } from "../../ui/Button";
import { ConfirmDialog } from "../../ui/ConfirmDialog";
import { DownloadProgress } from "../../ui/DownloadProgress";
import { Icon } from "../../ui/Icon";
import { Loading } from "../../ui/Loading";
import { Tip } from "../../ui/Tip";
import { ModelsFolder } from "./ModelsFolder";
import { gbText, PathText, Row } from "./Section";

const GB = 1024 ** 3;

let modelsVersion = 0;
const modelsListeners = new Set<() => void>();

/** Сообщить блокам раздела «Распознавание», что каталог моделей на диске изменился. */
export function bumpModels(): void {
  modelsVersion += 1;
  modelsListeners.forEach((fn) => fn());
}

/** Версия каталога моделей: растёт после загрузки или удаления в любом блоке. */
export function useModelsTick(): number {
  return useSyncExternalStore(
    (fn) => {
      modelsListeners.add(fn);
      return () => modelsListeners.delete(fn);
    },
    () => modelsVersion,
  );
}

/** Короткая метка назначения или движка модели без склейки в общую строку. */
function modelTag(model: Model): string {
  if (model.kind === "diarization") return "Разделение на спикеров";
  if (model.kind === "align") return "Время слов";
  if (model.backend === "mlx-whisper") return "MLX";
  if (isGigaam(model)) return "GigaAM";
  return "Whisper";
}

/**
 * Почему «Скачать» сейчас недоступно — подсказкой на кнопке; null — доступно.
 * Другие загрузки не мешают: разные модели качаются одновременно.
 */
function downloadBlocked(model: Model, removing: boolean, canDownload: boolean): string | null {
  if (model.blocked) return "Нужен токен Hugging Face с принятыми условиями модели";
  if (!canDownload) return "Загрузчик моделей устанавливается вместе с движком";
  if (removing) return "Модель удаляется";
  return null;
}

/** Почему «Удалить…» сейчас недоступно; null — доступно. Мешает только загрузка этой же модели. */
function removeBlocked(downloading: boolean, removing: boolean): string | null {
  if (downloading) return "Модель скачивается — удалить её можно после загрузки";
  if (removing) return "Модель удаляется";
  return null;
}

function ModelRow({ model, job, removing, canDownload, usage, confirming, onDownload, onRemove,
  onConfirmRemove, onCancelRemove }: {
  model: Model; job: Job | null; removing: boolean; canDownload: boolean;
  /** Где модель выбрана в «Распознавании»; пусто — нигде. */
  usage: string[];
  confirming: boolean;
  onDownload: () => void; onRemove: () => void;
  onConfirmRemove: () => void; onCancelRemove: () => void;
}) {
  const selected = usage.length > 0;
  const mine = job && job.folder === model.id ? job : null;
  const loading = mine !== null && jobActive(mine);
  const blocked = downloadBlocked(model, removing, canDownload);
  const noRemove = removeBlocked(loading, removing);
  return (
    <div className="srow model-row" role="group" aria-label={model.title}>
      <div className="srow__text">
        <span className="srow__label">
          {model.title}
          {model.recommended && <span className="badge badge--info">рекомендуется</span>}
        </span>
        {model.note && <span className="srow__hint">{model.note}</span>}
        <div className="model-row__meta">
          <span className="model-row__tag">{modelTag(model)}</span>
          <span className="model-row__size num">{model.size_gb} ГБ</span>
          {model.downloaded && !isGigaam(model) && <span className="badge badge--fresh">На диске</span>}
          {model.blocked && <span className="badge badge--stale">нужен токен Hugging Face</span>}
          {!model.downloaded && model.removable && <span className="badge badge--stale">загрузка не завершена</span>}
        </div>
        <code className="model-row__id">{model.id}</code>
        {selected && <span className="srow__hint model-row__usage">Выбрана в «Распознавании»: {usage.join("; ")}</span>}
      </div>
      <div className="srow__control">
        {selected && (
          <Tip content="Модель выбрана в разделе «Распознавание»">
            <span className="badge badge--fresh">Выбрана</span>
          </Tip>
        )}
        {isGigaam(model) && model.downloaded ? (
          // GigaAM не обновляется: веса закреплены контрольной суммой.
          <span className="badge badge--plain">Скачана</span>
        ) : !loading && (
          <Tip content={blocked}>
            <Button variant={model.downloaded ? "ghost" : "secondary"} onClick={onDownload} disabled={blocked !== null}>
              {model.downloaded ? "Обновить" : "Скачать"}
            </Button>
          </Tip>
        )}
        {model.removable && (
          <Tip content={noRemove}>
            <Button variant="danger" onClick={onRemove} disabled={noRemove !== null}
              aria-label={`Удалить модель ${model.title}`}>
              Удалить…
            </Button>
          </Tip>
        )}
      </div>
      {loading && mine && (
        <div className="model-row__progress model-row__download">
          <DownloadProgress job={mine} ariaLabel={`Загрузка модели ${model.title}`} />
        </div>
      )}
      {mine?.state === "failed" && (
        <Alert status="danger" className="model-row__progress models-alert" role="alert">
          <Alert.Indicator />
          <Alert.Content>
            <Alert.Description>{mine.error}</Alert.Description>
          </Alert.Content>
        </Alert>
      )}
      {confirming && (
        <ConfirmDialog inline className="model-row__progress" title={`Удалить модель «${model.title}»?`}
          message={selected
            ? `Модель выбрана для распознавания — она скачается снова (${model.size_gb} ГБ) при следующей расшифровке.`
            : `Файлы модели (${model.size_gb} ГБ) будут удалены с диска; понадобится — скачайте снова.`}
          confirmLabel="Удалить" onConfirm={onConfirmRemove} onCancel={onCancelRemove} />
      )}
    </div>
  );
}

type ModelFilter = "all" | "downloaded";

/**
 * Модели: сводка, группировка по назначению, загрузка, удаление и папки хранения.
 * Выбирают модель в «Распознавании»; здесь видно, где она выбрана (`usage`).
 */
export function ModelsPane({ endpoint, usage = {} }: {
  endpoint: Endpoint;
  /** id модели → где она выбрана («видеокарта», «процессор — записи не на русском»). */
  usage?: Record<string, string[]>;
}) {
  const [models, setModels] = useState<ModelsState | null>(null);
  const [tried, setTried] = useState(false);
  const [refreshing, setRefreshing] = useState(false);
  const [filter, setFilter] = useState<ModelFilter>("all");
  const [error, setError] = useState<string | null>(null);
  /** Какая модель сейчас удаляется (запрос идёт); null — никакая. */
  const [removing, setRemoving] = useState<string | null>(null);
  // Удаление — после подтверждения в строке модели: это гигабайты повторной загрузки.
  const [confirmRemove, setConfirmRemove] = useState<string | null>(null);
  const [retrying, setRetrying] = useState(false);
  const tick = useModelsTick();

  const load = useCallback(async () => {
    try { setModels(await getModels(endpoint)); setError(null); }
    catch (e) { setModels(null); setError(`Каталог моделей не загрузился: ${errorText(e)}`); }
    finally { setTried(true); }
  }, [endpoint]);

  const onSettled = useCallback(() => {
    void load();
    bumpModels();
  }, [load]);

  useEffect(() => { void load(); }, [load, tick]);
  const [jobs, track] = useTrackedJobs(endpoint, "download-model", onSettled);

  const refresh = async () => {
    setRefreshing(true);
    try { await load(); } finally { setRefreshing(false); }
  };

  const download = async (id: string) => {
    try { track(await downloadModel(endpoint, id)); } catch (e) { setError(errorText(e)); }
  };
  const remove = async (id: string) => {
    setConfirmRemove(null);
    setRemoving(id);
    try {
      const result = await removeModel(endpoint, id);
      await load();
      bumpModels();
      if (!result.ok) setError(result.error ?? "Модель не удалена");
    } catch (e) { setError(errorText(e)); }
    finally { setRemoving(null); }
  };

  /** «Повторить» необязательную установку GigaAM: её делает оболочка (uv). */
  const retryGigaam = async () => {
    setRetrying(true);
    try { await retryGigaamInstall(); setError(null); }
    catch (e) { setError(`GigaAM не установилась: ${errorText(e)}`); }
    finally { setRetrying(false); await load(); bumpModels(); }
  };

  if (!models) {
    return (
      <>
        {error && (
          <Alert status="danger" className="models-alert" role="alert">
            <Alert.Indicator />
            <Alert.Content>
              <Alert.Description>{error}</Alert.Description>
            </Alert.Content>
          </Alert>
        )}
        {tried ? <p className="muted">Нет данных.</p> : <Loading label="Загружаю каталог моделей…" />}
      </>
    );
  }

  const downloadedCount = models.items.filter((m) => m.downloaded).length;
  const activeCount = Object.values(jobs).filter(jobActive).length;
  const diskBytes = models.items.reduce((sum, m) => sum + (m.size_on_disk > 0 ? m.size_on_disk : 0), 0);
  const downloadedGb = diskBytes > 0
    ? diskBytes / GB
    : models.items.filter((m) => m.downloaded).reduce((sum, m) => sum + m.size_gb, 0);

  const visible = filter === "downloaded"
    ? models.items.filter((m) => m.downloaded || jobActive(jobs[m.id]))
    : models.items;
  const asrModels = visible.filter((m) => m.kind === "asr");
  const auxModels = visible.filter((m) => m.kind !== "asr");
  const groups = [
    { key: "asr", title: "Распознавание речи", items: asrModels },
    { key: "aux", title: "Спикеры и время слов", items: auxModels },
  ].filter((g) => g.items.length > 0);
  const done = Object.values(jobs).filter((j) => j.state === "done").map((j) => j.result);

  const renderRow = (m: Model) => (
    <ModelRow
      key={m.id} model={m} job={jobs[m.id] ?? null} removing={removing === m.id}
      canDownload={canDownloadModel(models, m)}
      usage={m.kind === "asr" ? usage[m.id] ?? [] : []} confirming={confirmRemove === m.id}
      onDownload={() => void download(m.id)}
      onRemove={() => setConfirmRemove(m.id)}
      onConfirmRemove={() => void remove(m.id)} onCancelRemove={() => setConfirmRemove(null)}
    />
  );

  return (
    <>
      {error && (
        <Alert status="danger" className="models-alert" role="alert">
          <Alert.Indicator />
          <Alert.Content>
            <Alert.Description>{error}</Alert.Description>
          </Alert.Content>
        </Alert>
      )}
      {models.gigaam_install_error && (
        <Alert status="warning" className="models-alert" role="status">
          <Alert.Indicator />
          <Alert.Content>
            <Alert.Description>
              {models.gigaam_install_error}
              {inTauri() && (
                <div className="models-alert__act">
                  <Button variant="secondary" onClick={() => void retryGigaam()} disabled={retrying}>
                    {retrying ? "Устанавливаю…" : "Повторить"}
                  </Button>
                </div>
              )}
            </Alert.Description>
          </Alert.Content>
        </Alert>
      )}
      {!models.can_download && (
        <Alert status="warning" className="models-alert">
          <Alert.Indicator />
          <Alert.Content>
            <Alert.Description>
              Загрузчик моделей устанавливается вместе с движком. После установки движка модели можно скачать
              здесь; выбранная модель распознавания скачается и при первой расшифровке.
            </Alert.Description>
          </Alert.Content>
        </Alert>
      )}
      {models.items.length > 0 && (
        <div className="models-summary">
          <div className="models-summary__stats">
            <span className="models-summary__item">
              Скачано: <strong className="num">{downloadedCount} из {models.items.length}</strong>
            </span>
            {downloadedGb > 0 && (
              <span className="models-summary__item">
                На диске: <strong className="num">{gbText(downloadedGb)}</strong>
              </span>
            )}
            {activeCount > 0 && (
              <span className="badge badge--info">Скачивается: {activeCount}</span>
            )}
          </div>
          <div className="models-summary__controls">
            <div className="models-filter" role="group" aria-label="Фильтр моделей">
              <button type="button" className="models-filter__btn" aria-pressed={filter === "all"}
                onClick={() => setFilter("all")}>
                Все
              </button>
              <button type="button" className="models-filter__btn" aria-pressed={filter === "downloaded"}
                onClick={() => setFilter("downloaded")}>
                Скачанные
              </button>
            </div>
            <Tip content="Обновить список моделей">
              <Button variant="ghost" aria-label="Обновить список моделей" busy={refreshing}
                onClick={() => void refresh()}>
                <Icon as={RefreshCw} size="sm" />
              </Button>
            </Tip>
          </div>
        </div>
      )}
      {models.items.length > 0 && visible.length === 0 ? (
        <div className="models-empty">
          <span className="muted">Пока нет скачанных моделей.</span>
          <Button variant="link" onClick={() => setFilter("all")}>Показать все</Button>
        </div>
      ) : (
        groups.map((g) => (
          <div key={g.key} className="models-group">
            <div className="models-group__head">
              <h4 className="models-group__title">{g.title}</h4>
              <span className="models-group__count num">{g.items.length}</span>
            </div>
            {g.items.map(renderRow)}
          </div>
        ))
      )}
      {done.length > 0 && (
        <Alert status="success" className="models-alert" role="status">
          <Alert.Indicator />
          <Alert.Content>
            <Alert.Description>Скачано: {done.join(", ")}</Alert.Description>
          </Alert.Content>
        </Alert>
      )}
      <div className="models-group models-group--storage">
        <div className="models-group__head">
          <h4 className="models-group__title">Папки хранения</h4>
        </div>
        <ModelsFolder cache={models.cache} />
        {models.gigaam_cache && (
          <Row label="Папка моделей GigaAM" stack hint="Внутри папки моделей; после загрузки работает без сети">
            <span className="folder"><PathText path={models.gigaam_cache} /></span>
          </Row>
        )}
      </div>
    </>
  );
}
