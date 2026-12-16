//! Каталог ONNX-моделей Meet 1.0 (без токена Hugging Face) и менеджер скачивания с прогрессом.

use bzip2::read::BzDecoder;
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use tar::Archive;
use thiserror::Error;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelSpec {
    pub id: &'static str,
    pub title: &'static str,
    pub group: &'static str, // "asr" | "diarization" | "vad"
    pub description: &'static str,
    pub size_mb: u32,
    pub required: bool,
    pub url: &'static str,
    /// Если `true` — архив `.tar.bz2`, распаковывается в `models_dir`;
    /// если `false` — одиночный `.onnx` файл, сохраняется в `models_dir / marker_rel`.
    pub is_tar_bz2: bool,
    /// Относительный путь файла-маркера внутри `models_dir`, по которому проверяем наличие модели.
    pub marker_rel: &'static str,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelStatus {
    pub id: String,
    pub title: String,
    pub group: String,
    pub description: String,
    pub size_mb: u32,
    pub required: bool,
    pub installed: bool,
    pub disk_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DownloadProgress {
    pub model_id: String,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub stage: String, // "downloading" | "extracting" | "done"
}

#[derive(Debug, Error)]
pub enum ModelError {
    #[error("Неизвестная модель: {0}")]
    UnknownModel(String),
    #[error("Модель не установлена: {0}")]
    NotInstalled(String),
    #[error("Ошибка сети при загрузке модели: {0}")]
    Http(String),
    #[error("Ошибка файловой системы: {0}")]
    Io(#[from] io::Error),
}

pub const MODEL_SILERO_VAD: &str = "silero-vad-v5";
pub const MODEL_GIGAAM_V4: &str = "gigaam-v4";
pub const MODEL_PYANNOTE_SEG: &str = "pyannote-seg-3";
pub const MODEL_WESPEAKER_R34: &str = "wespeaker-r34";
pub const MODEL_WHISPER_TURBO: &str = "whisper-turbo";

pub const CATALOGUE: &[ModelSpec] = &[
    ModelSpec {
        id: MODEL_GIGAAM_V4,
        title: "GigaAM-v4 (Русский + EN)",
        group: "asr",
        description: "Быстрая и точная модель с пунктуацией, таймкодами слов и поддержкой терминов",
        size_mb: 248,
        required: true,
        url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-nemo-transducer-punct-giga-am-v4-ru-en-2026-11-28.tar.bz2",
        is_tar_bz2: true,
        marker_rel: "sherpa-onnx-nemo-transducer-punct-giga-am-v4-ru-en-2026-11-28/encoder.int8.onnx",
    },
    ModelSpec {
        id: MODEL_WHISPER_TURBO,
        title: "Whisper large-v3 turbo (Мультиязычный)",
        group: "asr",
        description: "Для встреч на других языках и смешанной речи",
        size_mb: 564,
        required: false,
        url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-whisper-turbo.tar.bz2",
        is_tar_bz2: true,
        marker_rel: "sherpa-onnx-whisper-turbo/turbo-encoder.int8.onnx",
    },
    ModelSpec {
        id: MODEL_SILERO_VAD,
        title: "Silero VAD v5",
        group: "vad",
        description: "Детектор речи для точной нарезки без тишины и шумовых галлюцинаций",
        size_mb: 2,
        required: true,
        url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/silero_vad_v5.onnx",
        is_tar_bz2: false,
        marker_rel: "silero_vad_v5.onnx",
    },
    ModelSpec {
        id: MODEL_PYANNOTE_SEG,
        title: "Сегментация спикеров (Pyannote 3.0)",
        group: "diarization",
        description: "Определение границ реплик и нахлёстов без токена Hugging Face",
        size_mb: 7,
        required: true,
        url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/speaker-segmentation-models/sherpa-onnx-pyannote-segmentation-3-0.tar.bz2",
        is_tar_bz2: true,
        marker_rel: "sherpa-onnx-pyannote-segmentation-3-0/model.onnx",
    },
    ModelSpec {
        id: MODEL_WESPEAKER_R34,
        title: "Голоса спикеров (WeSpeaker ResNet34)",
        group: "diarization",
        description: "Разделение и узнавание знакомых голосов (100% совместимо с базой 0.6.x)",
        size_mb: 26,
        required: true,
        url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/speaker-recongition-models/wespeaker_en_voxceleb_resnet34_LM.onnx",
        is_tar_bz2: false,
        marker_rel: "wespeaker_en_voxceleb_resnet34_LM.onnx",
    },
];

pub fn find_spec(id: &str) -> Option<&'static ModelSpec> {
    CATALOGUE.iter().find(|m| m.id == id)
}

pub fn model_path(models_dir: &Path, id: &str) -> Result<PathBuf, ModelError> {
    let spec = find_spec(id).ok_or_else(|| ModelError::UnknownModel(id.into()))?;
    let p = models_dir.join(spec.marker_rel);
    if p.is_file() {
        Ok(p)
    } else {
        Err(ModelError::NotInstalled(id.into()))
    }
}

pub fn list_models(models_dir: &Path) -> Vec<ModelStatus> {
    CATALOGUE
        .iter()
        .map(|m| {
            let marker = models_dir.join(m.marker_rel);
            let installed = marker.is_file();
            let disk_bytes = if installed {
                if m.is_tar_bz2 {
                    marker
                        .parent()
                        .map(dir_size)
                        .unwrap_or(0)
                } else {
                    fs::metadata(&marker).map(|md| md.len()).unwrap_or(0)
                }
            } else {
                0
            };
            ModelStatus {
                id: m.id.to_string(),
                title: m.title.to_string(),
                group: m.group.to_string(),
                description: m.description.to_string(),
                size_mb: m.size_mb,
                required: m.required,
                installed,
                disk_bytes,
            }
        })
        .collect()
}

/// Скачать и атомарно установить модель из каталога.
pub fn download_model<F>(models_dir: &Path, id: &str, mut on_progress: F) -> Result<PathBuf, ModelError>
where
    F: FnMut(DownloadProgress),
{
    let spec = find_spec(id).ok_or_else(|| ModelError::UnknownModel(id.into()))?;
    fs::create_dir_all(models_dir)?;

    let marker = models_dir.join(spec.marker_rel);
    if marker.is_file() {
        on_progress(DownloadProgress {
            model_id: id.to_string(),
            downloaded_bytes: 1,
            total_bytes: 1,
            stage: "done".to_string(),
        });
        return Ok(marker);
    }

    let tmp_path = models_dir.join(format!(".download-{}-{}.tmp", id, Uuid::new_v4().simple()));
    let resp = ureq::get(spec.url)
        .header("User-Agent", "meet-transcriber/1.0")
        .call()
        .map_err(|e| ModelError::Http(e.to_string()))?;

    let total_bytes = resp
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or((spec.size_mb as u64) * 1_000_000);

    let mut reader = resp.into_body().into_reader();
    let mut out_file = File::create(&tmp_path)?;
    let mut buf = vec![0u8; 128 * 1024];
    let mut downloaded = 0u64;
    let mut last_emit = 0u64;

    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        out_file.write_all(&buf[..n])?;
        downloaded += n as u64;
        if downloaded - last_emit >= 512 * 1024 || downloaded >= total_bytes {
            last_emit = downloaded;
            on_progress(DownloadProgress {
                model_id: id.to_string(),
                downloaded_bytes: downloaded,
                total_bytes: total_bytes.max(downloaded),
                stage: "downloading".to_string(),
            });
        }
    }
    out_file.flush()?;
    drop(out_file);

    if spec.is_tar_bz2 {
        on_progress(DownloadProgress {
            model_id: id.to_string(),
            downloaded_bytes: downloaded,
            total_bytes: total_bytes.max(downloaded),
            stage: "extracting".to_string(),
        });
        // Распаковываем во временную папку и переносим целевую директорию модели атомарно,
        // чтобы обрыв на полпути не оставил битую модель, помеченную как установленную.
        let stage_dir = models_dir.join(format!(".extract-{}-{}", id, std::process::id()));
        if stage_dir.exists() {
            let _ = fs::remove_dir_all(&stage_dir);
        }
        fs::create_dir_all(&stage_dir)?;

        let unpack_res = (|| -> std::io::Result<()> {
            let f = File::open(&tmp_path)?;
            let dec = BzDecoder::new(f);
            let mut archive = Archive::new(dec);
            archive.unpack(&stage_dir)?;
            for entry in fs::read_dir(&stage_dir)? {
                let entry = entry?;
                let src = entry.path();
                let dst = models_dir.join(entry.file_name());
                if dst.exists() {
                    if dst.is_dir() {
                        fs::remove_dir_all(&dst)?;
                    } else {
                        fs::remove_file(&dst)?;
                    }
                }
                fs::rename(&src, &dst)?;
            }
            Ok(())
        })();
        let _ = fs::remove_dir_all(&stage_dir);
        let _ = fs::remove_file(&tmp_path);
        unpack_res?;
    } else {
        if let Some(parent) = marker.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::rename(&tmp_path, &marker)?;
    }

    on_progress(DownloadProgress {
        model_id: id.to_string(),
        downloaded_bytes: total_bytes.max(downloaded),
        total_bytes: total_bytes.max(downloaded),
        stage: "done".to_string(),
    });

    Ok(marker)
}

static PERF_CORES: OnceLock<i32> = OnceLock::new();
static LOGICAL_CORES: OnceLock<i32> = OnceLock::new();
static HAS_CUDA: OnceLock<bool> = OnceLock::new();

/// Быстрая проверка наличия драйвера NVIDIA CUDA на Windows/Linux без запуска внешних процессов.
pub fn has_cuda_driver() -> bool {
    *HAS_CUDA.get_or_init(|| {
        #[cfg(target_os = "windows")]
        {
            let sys_root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
            Path::new(&sys_root)
                .join("System32")
                .join("nvcuda.dll")
                .is_file()
        }
        #[cfg(target_os = "linux")]
        {
            [
                "/usr/lib/x86_64-linux-gnu/libcuda.so.1",
                "/usr/lib/aarch64-linux-gnu/libcuda.so.1",
                "/usr/lib64/libcuda.so.1",
                "/usr/lib/libcuda.so.1",
            ]
            .iter()
            .any(|p| Path::new(p).is_file())
        }
        #[cfg(not(any(target_os = "windows", target_os = "linux")))]
        {
            false
        }
    })
}

/// Общее число логических потоков CPU на текущей машине (macOS / Windows / Linux).
pub fn logical_cores() -> i32 {
    *LOGICAL_CORES.get_or_init(|| {
        std::thread::available_parallelism()
            .map(|n| (n.get() as i32).clamp(1, 32))
            .unwrap_or(4)
    })
}

/// Оптимальное число производительных ядер CPU:
/// - на Apple Silicon — число P-ядер (`hw.perflevel0.physicalcpu`);
/// - на Windows / Linux / Intel Mac — половина логических потоков (физические ядра) в диапазоне 2..=8.
pub fn perf_cores() -> i32 {
    *PERF_CORES.get_or_init(|| {
        #[cfg(target_os = "macos")]
        {
            if let Ok(out) = std::process::Command::new("sysctl")
                .args(["-n", "hw.perflevel0.physicalcpu"])
                .output()
            {
                if let Ok(s) = std::str::from_utf8(&out.stdout) {
                    if let Ok(n) = s.trim().parse::<i32>() {
                        if n > 0 {
                            return n.clamp(2, 12);
                        }
                    }
                }
            }
        }
        let logical = logical_cores();
        if logical >= 8 {
            (logical / 2).clamp(4, 8)
        } else {
            logical.clamp(2, 8)
        }
    })
}

fn dir_size(path: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(path) else {
        return 0;
    };
    let mut total = 0u64;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            total += dir_size(&p);
        } else if let Ok(md) = entry.metadata() {
            total += md.len();
        }
    }
    total
}
