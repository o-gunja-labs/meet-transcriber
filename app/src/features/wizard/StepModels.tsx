/**
 * Шаг 4 «Модели»: каталог `/models` с группировкой, размерами и скачиванием
 * задачей резидента. Скачивать необязательно — выбранная модель и так скачается
 * при первой расшифровке; здесь — чтобы первая встреча не ждала гигабайты.
 */

import { useCallback, useEffect, useState } from "react";
import { Alert } from "@heroui/react";
import {
  type Endpoint, type Model, type ModelsState, canDownloadModel, downloadModel, getModels, isGigaam,
} from "../../lib/api";
import { errorText } from "../../lib/format";
import { jobActive, useTrackedJobs } from "../../state/useTrackedJob";
import type { Job } from "../../lib/types";
import { Button } from "../../ui/Button";
import { DownloadProgress } from "../../ui/DownloadProgress";
import { Loading } from "../../ui/Loading";
import { gb } from "./gate";

function modelTag(model: Model): string {
  if (model.kind === "diarization") return "Спикеры";
  if (model.kind === "align") return "Время слов";
  if (model.backend === "mlx-whisper") return "MLX";
  if (isGigaam(model)) return "GigaAM";
  return "Whisper";
}

function ModelItem({ model, job, canDownload, onDownload }: {
  model: Model; job: Job | null; canDownload: boolean; onDownload: () => void;
}) {
  const mine = job && job.folder === model.id ? job : null;
  const loading = mine !== null && jobActive(mine);
  return (
    <div role="group" aria-label={model.title} className="wizard__model">
      <div className="wizard__model-text">
        <span className="wizard__model-head">
          <span className="wizard__model-title">{model.title}</span>
          {model.recommended && <span className="badge badge--info">рекомендуется</span>}
        </span>
        <div className="wizard__model-meta">
          <span className="wizard__model-tag">{modelTag(model)}</span>
          <span className="wizard__model-size num">{gb(model.size_gb)} ГБ</span>
          {model.downloaded && <span className="badge badge--fresh">На диске</span>}
          {model.blocked && <span className="badge badge--stale">нужен токен Hugging Face</span>}
        </div>
        {loading && mine && (
          <div className="wizard__model-progress">
            <DownloadProgress job={mine} ariaLabel={`Загрузка модели ${model.title}`} />
          </div>
        )}
        {mine?.state === "failed" && (
          <Alert status="danger" role="alert">
            <Alert.Indicator />
            <Alert.Content>
              <Alert.Description>{mine.error}</Alert.Description>
            </Alert.Content>
          </Alert>
        )}
      </div>
      {loading ? null : (
        <Button variant={model.downloaded ? "ghost" : "secondary"} onClick={onDownload}
          disabled={model.blocked || !canDownload || model.downloaded}>
          {model.downloaded ? "Скачана" : "Скачать"}
        </Button>
      )}
    </div>
  );
}

export function StepModels({ endpoint, onNext }: { endpoint: Endpoint; onNext: () => void }) {
  const [models, setModels] = useState<ModelsState | null>(null);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(async () => {
    try {
      setModels(await getModels(endpoint));
      setError(null);
    } catch (cause) {
      setError(`Каталог моделей не загрузился: ${errorText(cause)}`);
    }
  }, [endpoint]);

  useEffect(() => { void load(); }, [load]);
  // Разные модели качаются одновременно — у каждой свой ход.
  const [jobs, track] = useTrackedJobs(endpoint, "download-model", load);

  const download = async (id: string) => {
    try {
      track(await downloadModel(endpoint, id));
    } catch (cause) {
      setError(errorText(cause));
    }
  };

  const asr = (models?.items ?? []).filter((m) => m.kind === "asr");
  const aux = (models?.items ?? []).filter((m) => m.kind !== "asr");
  const groups = [
    { key: "asr", title: "Распознавание речи", items: asr },
    { key: "aux", title: "Спикеры и время слов", items: aux },
  ].filter((g) => g.items.length > 0);

  return (
    <>
      <p className="muted">
        Модели можно скачать сейчас, чтобы первая расшифровка не ждала загрузки. Окно можно
        закрыть — скачивание продолжится.
      </p>
      {error && (
        <Alert status="danger" role="alert">
          <Alert.Indicator />
          <Alert.Content>
            <Alert.Description>{error}</Alert.Description>
          </Alert.Content>
        </Alert>
      )}
      {!models && !error && <Loading label="Загружаю каталог моделей…" />}
      {models && !models.can_download && (
        <Alert status="warning">
          <Alert.Indicator />
          <Alert.Content>
            <Alert.Description>
              Загрузчик моделей ещё не готов — модели скачаются при первой расшифровке.
            </Alert.Description>
          </Alert.Content>
        </Alert>
      )}
      {models && (
        <div className="wizard__models">
          {groups.map((g) => (
            <div key={g.key} className="wizard__group">
              <h2 className="wizard__group-title">{g.title}</h2>
              {g.items.map((m) => (
                <ModelItem key={m.id} model={m} job={jobs[m.id] ?? null} canDownload={canDownloadModel(models, m)}
                  onDownload={() => void download(m.id)} />
              ))}
            </div>
          ))}
        </div>
      )}
      <div className="wizard__bar">
        <Button variant="primary" onClick={onNext}>Далее</Button>
      </div>
    </>
  );
}
