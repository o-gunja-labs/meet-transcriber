import { create } from "zustand";
import type { DownloadProgress, JobInfo } from "./types";

interface JobsStore {
  jobs: Record<string, JobInfo>;
  downloads: Record<string, DownloadProgress>;
  upsertJob: (job: JobInfo) => void;
  setJobs: (list: JobInfo[]) => void;
  setDownload: (p: DownloadProgress) => void;
  clearDownload: (modelId: string) => void;
}

export const useJobsStore = create<JobsStore>((set) => ({
  jobs: {},
  downloads: {},
  upsertJob: (job) =>
    set((s) => ({
      jobs: { ...s.jobs, [job.recording_id]: job },
    })),
  setJobs: (list) =>
    set(() => {
      const jobs: Record<string, JobInfo> = {};
      for (const j of list) {
        jobs[j.recording_id] = j;
      }
      return { jobs };
    }),
  setDownload: (p) =>
    set((s) => ({
      downloads: { ...s.downloads, [p.model_id]: p },
    })),
  clearDownload: (modelId) =>
    set((s) => {
      const next = { ...s.downloads };
      delete next[modelId];
      return { downloads: next };
    }),
}));
