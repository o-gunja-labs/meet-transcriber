import { Button } from "../../components/ui/button";
import { Spinner } from "../../components/ui/spinner";
import { useQuery } from "@tanstack/react-query";
import { CheckCircle2, Download } from "lucide-react";
import { api } from "../../lib/ipc";
import { useJobsStore } from "../../lib/jobsStore";

export function ModelsCatalog() {
  const { data: models = [], isLoading } = useQuery({
    queryKey: ["models"],
    queryFn: api.listModels,
    staleTime: 10_000,
  });
  const downloads = useJobsStore((s) => s.downloads);

  const missingRequired = models.filter((m) => m.required && !m.installed);
  const installedCount = models.filter((m) => m.installed).length;
  const totalMbOnDisk = Math.round(
    models.reduce((acc, m) => acc + m.disk_bytes, 0) / 1_000_000,
  );

  if (isLoading) {
    return (
      <div className="flex justify-center py-6">
        <Spinner size="sm" />
      </div>
    );
  }

  return (
    <div className="space-y-3">
      <div className="flex flex-wrap items-center justify-between gap-2 rounded-2xl bg-surface-secondary/55 px-4 py-3">
        <div className="text-xs text-muted">
          Установлено моделей: <strong className="text-foreground">{installedCount}</strong> из{" "}
          {models.length}, на диске <strong className="text-foreground">{totalMbOnDisk} МБ</strong>
        </div>
        {missingRequired.length > 0 && (
          <Button
            size="sm"
            variant="default"
            className="h-7 gap-1.5 rounded-lg px-3 text-xs"
            onClick={() => api.downloadDefaultModels()}
          >
            <Download className="h-3.5 w-3.5" />
            Скачать базовый комплект (
            {missingRequired.reduce((s, m) => s + m.size_mb, 0)} МБ)
          </Button>
        )}
      </div>

      <div className="divide-y divide-separator/60 rounded-2xl bg-surface-secondary/55 px-4">
        {models.map((m) => {
          const dl = downloads[m.id];
          const pct =
            dl && dl.total_bytes > 0
              ? Math.min(100, Math.round((dl.downloaded_bytes * 100) / dl.total_bytes))
              : 0;

          return (
            <div key={m.id} className="flex flex-col gap-2 py-3">
              <div className="flex items-center justify-between gap-4">
                <div className="min-w-0">
                  <div className="flex items-center gap-2">
                    <span className="text-[13px] font-medium text-foreground">
                      {m.title}
                    </span>
                    <span className="rounded-md bg-surface px-1.5 py-0.5 text-[10px] tabular-nums text-muted">
                      {m.size_mb} МБ
                    </span>
                  </div>
                  <p className="mt-0.5 text-xs text-muted">{m.description}</p>
                </div>

                <div className="shrink-0">
                  {m.installed ? (
                    <span className="inline-flex items-center gap-1 rounded-lg bg-emerald-500/15 px-2.5 py-1 text-xs font-medium text-emerald-600 dark:text-emerald-400">
                      <CheckCircle2 className="h-3.5 w-3.5" />
                      Готова
                    </span>
                  ) : dl ? (
                    <span className="text-xs font-medium tabular-nums text-accent">
                      {dl.stage === "extracting" ? "Распаковка…" : `${pct}%`}
                    </span>
                  ) : (
                    <Button
                      size="sm"
                      variant="secondary"
                      className="h-7 gap-1.5 rounded-lg px-2.5 text-xs"
                      onClick={() => api.downloadModel(m.id)}
                    >
                      <Download className="h-3.5 w-3.5" />
                      Скачать
                    </Button>
                  )}
                </div>
              </div>

              {dl && (
                <div className="h-1.5 w-full overflow-hidden rounded-full bg-surface-tertiary">
                  <div
                    style={{ width: `${dl.stage === "extracting" ? 100 : pct}%` }}
                    className={`h-full rounded-full bg-accent transition-all ${
                      dl.stage === "extracting" ? "animate-pulse" : ""
                    }`}
                  />
                </div>
              )}
            </div>
          );
        })}
      </div>
    </div>
  );
}
