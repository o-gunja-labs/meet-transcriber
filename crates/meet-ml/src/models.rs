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

#[derive(Debug, Clone, Serialize)]
pub struct ModelSpec {
    pub id: &'static str,
    pub title: &'static str,
    pub group: &'static str,    // "asr" | "diarization" | "vad"
    pub family: &'static str,   // "gigaam" | "parakeet" | "whisper" | "system"
    pub language: &'static str, // "ru-en" | "ru" | "multi" | "any"
    pub speed: &'static str,    // "ultra" | "fast" | "balanced" | "accurate"
    pub tags: &'static [&'static str],
    pub description: &'static str,
    pub size_mb: u32,
    pub required: bool,
    pub url: &'static str,
    /// Если `true` — архив `.tar.bz2`, распаковывается в `models_dir`;
    /// если `false` — одиночный файл (`marker_rel`) и опциональные `extra_files`.
    pub is_tar_bz2: bool,
    /// Относительный путь файла-маркера внутри `models_dir`, по которому проверяем наличие модели.
    pub marker_rel: &'static str,
    /// Дополнительные файлы для мультифайловых ONNX-моделей с Hugging Face (пары `(rel_path, url)`).
    pub extra_files: &'static [(&'static str, &'static str)],
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelStatus {
    pub id: String,
    pub title: String,
    pub group: String,
    pub family: String,
    pub language: String,
    pub speed: String,
    pub tags: Vec<String>,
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
    #[error("Нельзя удалить обязательную базовую модель: {0}")]
    RequiredModel(String),
    #[error("Ошибка файловой системы: {0}")]
    Io(#[from] io::Error),
}

pub const MODEL_SILERO_VAD: &str = "silero-vad-v5";
pub const MODEL_GTCRN_DENOISER: &str = "gtcrn-denoiser";
pub const MODEL_GIGAAM_V4: &str = "gigaam-v4";
pub const MODEL_GIGAAM_V4_CTC: &str = "gigaam-v4-ctc";
pub const MODEL_GIGAAM_V3: &str = "gigaam-v3";
pub const MODEL_GIGAAM_V3_CTC: &str = "gigaam-v3-ctc";
pub const MODEL_PARAKEET_TDT_V3: &str = "parakeet-tdt-v3";
pub const MODEL_WHISPER_TURBO_RU: &str = "whisper-turbo-ru";
pub const MODEL_WHISPER_TURBO: &str = "whisper-turbo";
pub const MODEL_WHISPER_LARGE_V3: &str = "whisper-large-v3";
pub const MODEL_WHISPER_MEDIUM: &str = "whisper-medium";
pub const MODEL_PYANNOTE_SEG: &str = "pyannote-seg-3";
pub const MODEL_WESPEAKER_R34: &str = "wespeaker-r34";

/// Отобразить идентификатор пресета из настроек на идентификатор модели в каталоге.
pub fn preset_model_id(preset: &str) -> &'static str {
    match preset.trim() {
        "gigaam-v4-ctc" | "v4_ctc" => MODEL_GIGAAM_V4_CTC,
        "gigaam-v3" | "v3_e2e_rnnt" => MODEL_GIGAAM_V3,
        "gigaam-v3-ctc" | "v3_e2e_ctc" => MODEL_GIGAAM_V3_CTC,
        "parakeet-tdt-v3" => MODEL_PARAKEET_TDT_V3,
        "whisper-turbo-ru" => MODEL_WHISPER_TURBO_RU,
        "whisper-turbo" => MODEL_WHISPER_TURBO,
        "whisper-large-v3" => MODEL_WHISPER_LARGE_V3,
        "whisper-medium" => MODEL_WHISPER_MEDIUM,
        _ => MODEL_GIGAAM_V4,
    }
}

pub const CATALOGUE: &[ModelSpec] = &[
    // ── Семейство GigaAM (русский + RU/EN, 70–100× быстрее реального времени) ──
    ModelSpec {
        id: MODEL_GIGAAM_V4,
        title: "GigaAM-v4 RNN-T",
        group: "asr",
        family: "gigaam",
        language: "ru-en",
        speed: "fast",
        tags: &["RU + EN", "Пунктуация", "Словарь терминов", "По умолчанию"],
        description: "Лучшее качество на русском и ИТ-терминах с пунктуацией, пословными таймкодами и поддержкой словаря терминов",
        size_mb: 248,
        required: true,
        url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-nemo-transducer-punct-giga-am-v4-ru-en-2026-11-28.tar.bz2",
        is_tar_bz2: true,
        marker_rel: "sherpa-onnx-nemo-transducer-punct-giga-am-v4-ru-en-2026-11-28/encoder.int8.onnx",
        extra_files: &[],
    },
    ModelSpec {
        id: MODEL_GIGAAM_V4_CTC,
        title: "GigaAM-v4 CTC",
        group: "asr",
        family: "gigaam",
        language: "ru-en",
        speed: "ultra",
        tags: &["RU + EN", "Ускоренная CTC", "Пунктуация"],
        description: "Ускоренная версия GigaAM-v4 без авторегрессивного декодера: пунктуация, цифры и русский с английским на максимальной скорости",
        size_mb: 230,
        required: false,
        url: "https://huggingface.co/Altushkins/GigaAM-v4-onnx/resolve/main/gigaam-v4-ru-en/model.int8.onnx",
        is_tar_bz2: false,
        marker_rel: "gigaam-v4-ctc/model.int8.onnx",
        extra_files: &[(
            "gigaam-v4-ctc/tokens.txt",
            "https://huggingface.co/Altushkins/GigaAM-v4-onnx/resolve/main/gigaam-v4-ru-en/tokens.txt",
        )],
    },
    ModelSpec {
        id: MODEL_GIGAAM_V3,
        title: "GigaAM-v3 RNN-T",
        group: "asr",
        family: "gigaam",
        language: "ru",
        speed: "fast",
        tags: &["Только RU", "Пунктуация", "Словарь терминов"],
        description: "Классическая модель из 0.6.8 для чисто русских встреч с пунктуацией и поддержкой словаря терминов",
        size_mb: 162,
        required: false,
        url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-nemo-transducer-punct-giga-am-v3-russian-2025-12-16.tar.bz2",
        is_tar_bz2: true,
        marker_rel: "sherpa-onnx-nemo-transducer-punct-giga-am-v3-russian-2025-12-16/encoder.int8.onnx",
        extra_files: &[],
    },
    ModelSpec {
        id: MODEL_GIGAAM_V3_CTC,
        title: "GigaAM-v3 CTC",
        group: "asr",
        family: "gigaam",
        language: "ru",
        speed: "ultra",
        tags: &["Только RU", "Самая лёгкая", "Пунктуация"],
        description: "Самая лёгкая и быстрая русская модель из 0.6.8 с пунктуацией для слабых ноутбуков",
        size_mb: 156,
        required: false,
        url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-nemo-ctc-punct-giga-am-v3-russian-2025-12-16.tar.bz2",
        is_tar_bz2: true,
        marker_rel: "sherpa-onnx-nemo-ctc-punct-giga-am-v3-russian-2025-12-16/model.int8.onnx",
        extra_files: &[],
    },

    // ── Семейство Parakeet (NVIDIA NeMo TDT v3) ──
    ModelSpec {
        id: MODEL_PARAKEET_TDT_V3,
        title: "Parakeet TDT 0.6B v3",
        group: "asr",
        family: "parakeet",
        language: "multi",
        speed: "fast",
        tags: &["25 языков", "RU + EN", "В 5–8× быстрее Whisper"],
        description: "Новое поколение мультиязычных моделей NVIDIA (25 языков, включая русский и английский) с пунктуацией и высокой скоростью на CPU",
        size_mb: 466,
        required: false,
        url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8.tar.bz2",
        is_tar_bz2: true,
        marker_rel: "sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8/encoder.int8.onnx",
        extra_files: &[],
    },

    // ── Семейство Whisper INT8 (нативный ONNX-аналог faster-whisper без Python) ──
    ModelSpec {
        id: MODEL_WHISPER_TURBO_RU,
        title: "Whisper large-v3 turbo (Русский fine-tune)",
        group: "asr",
        family: "whisper",
        language: "ru-en",
        speed: "balanced",
        tags: &["RU + EN", "Fine-tune", "INT8 ONNX"],
        description: "Русский fine-tune Whisper large-v3 turbo с поддержкой английских терминов (быстрая замена faster-whisper-russian из 0.6.8)",
        size_mb: 537,
        required: false,
        url: "https://huggingface.co/btolfa/sherpa-onnx-whisper-large-v3-turbo-russian-codeswitch-int8/resolve/main/sherpa-onnx-whisper-large-v3-turbo-russian-codeswitch-int8.tar.bz2",
        is_tar_bz2: true,
        marker_rel: "sherpa-onnx-whisper-large-v3-turbo-russian-codeswitch-int8/turbo-encoder.int8.onnx",
        extra_files: &[],
    },
    ModelSpec {
        id: MODEL_WHISPER_TURBO,
        title: "Whisper large-v3 turbo",
        group: "asr",
        family: "whisper",
        language: "multi",
        speed: "balanced",
        tags: &["99 языков", "Быстрый Whisper", "INT8 ONNX"],
        description: "Универсальный быстрый Whisper для международных встреч и смешанной речи",
        size_mb: 538,
        required: false,
        url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-whisper-turbo.tar.bz2",
        is_tar_bz2: true,
        marker_rel: "sherpa-onnx-whisper-turbo/turbo-encoder.int8.onnx",
        extra_files: &[],
    },
    ModelSpec {
        id: MODEL_WHISPER_LARGE_V3,
        title: "Whisper large-v3",
        group: "asr",
        family: "whisper",
        language: "multi",
        speed: "accurate",
        tags: &["99 языков", "Полный декодер", "INT8 ONNX"],
        description: "Флагманский стоковый Whisper из 0.6.8 с полным декодером для сложных акцентов и редких языков",
        size_mb: 1693,
        required: false,
        url: "https://huggingface.co/csukuangfj/sherpa-onnx-whisper-large-v3/resolve/main/large-v3-encoder.int8.onnx",
        is_tar_bz2: false,
        marker_rel: "sherpa-onnx-whisper-large-v3/large-v3-encoder.int8.onnx",
        extra_files: &[
            (
                "sherpa-onnx-whisper-large-v3/large-v3-decoder.int8.onnx",
                "https://huggingface.co/csukuangfj/sherpa-onnx-whisper-large-v3/resolve/main/large-v3-decoder.int8.onnx",
            ),
            (
                "sherpa-onnx-whisper-large-v3/large-v3-tokens.txt",
                "https://huggingface.co/csukuangfj/sherpa-onnx-whisper-large-v3/resolve/main/large-v3-tokens.txt",
            ),
        ],
    },
    ModelSpec {
        id: MODEL_WHISPER_MEDIUM,
        title: "Whisper medium",
        group: "asr",
        family: "whisper",
        language: "multi",
        speed: "balanced",
        tags: &["99 языков", "Компактный", "INT8 ONNX"],
        description: "Компактный мультиязычный Whisper из 0.6.8 (вдвое легче large-v3)",
        size_mb: 902,
        required: false,
        url: "https://huggingface.co/csukuangfj/sherpa-onnx-whisper-medium/resolve/main/medium-encoder.int8.onnx",
        is_tar_bz2: false,
        marker_rel: "sherpa-onnx-whisper-medium/medium-encoder.int8.onnx",
        extra_files: &[
            (
                "sherpa-onnx-whisper-medium/medium-decoder.int8.onnx",
                "https://huggingface.co/csukuangfj/sherpa-onnx-whisper-medium/resolve/main/medium-decoder.int8.onnx",
            ),
            (
                "sherpa-onnx-whisper-medium/medium-tokens.txt",
                "https://huggingface.co/csukuangfj/sherpa-onnx-whisper-medium/resolve/main/medium-tokens.txt",
            ),
        ],
    },

    // ── Системные модели (VAD и разделение спикеров) ──
    ModelSpec {
        id: MODEL_SILERO_VAD,
        title: "Silero VAD v5",
        group: "vad",
        family: "system",
        language: "any",
        speed: "ultra",
        tags: &["Базовая", "Отсечение тишины"],
        description: "Детектор речи для точной нарезки без тишины и шумовых галлюцинаций",
        size_mb: 2,
        required: true,
        url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/silero_vad_v5.onnx",
        is_tar_bz2: false,
        marker_rel: "silero_vad_v5.onnx",
        extra_files: &[],
    },
    ModelSpec {
        id: MODEL_GTCRN_DENOISER,
        title: "Шумоподавление речи (GTCRN)",
        group: "vad",
        family: "system",
        language: "any",
        speed: "ultra",
        tags: &["Шумодав", "523 КБ", "Адаптивный"],
        description: "Лёгкий нейросетевой шумодав: убирает гул, клавиатуру и эхо комнаты на шумных записях перед распознаванием",
        size_mb: 1,
        required: false,
        url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/speech-enhancement-models/gtcrn_simple.onnx",
        is_tar_bz2: false,
        marker_rel: "gtcrn_simple.onnx",
        extra_files: &[],
    },
    ModelSpec {
        id: MODEL_PYANNOTE_SEG,
        title: "Сегментация спикеров (Pyannote 3.0)",
        group: "diarization",
        family: "system",
        language: "any",
        speed: "fast",
        tags: &["Базовая", "Без токена HF"],
        description: "Определение границ реплик и нахлёстов без токена Hugging Face",
        size_mb: 7,
        required: true,
        url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/speaker-segmentation-models/sherpa-onnx-pyannote-segmentation-3-0.tar.bz2",
        is_tar_bz2: true,
        marker_rel: "sherpa-onnx-pyannote-segmentation-3-0/model.onnx",
        extra_files: &[],
    },
    ModelSpec {
        id: MODEL_WESPEAKER_R34,
        title: "Голоса спикеров (WeSpeaker ResNet34)",
        group: "diarization",
        family: "system",
        language: "any",
        speed: "fast",
        tags: &["Базовая", "Совместимо с 0.6.x"],
        description: "Разделение и узнавание знакомых голосов (100% совместимо с базой 0.6.x)",
        size_mb: 26,
        required: true,
        url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/speaker-recongition-models/wespeaker_en_voxceleb_resnet34_LM.onnx",
        is_tar_bz2: false,
        marker_rel: "wespeaker_en_voxceleb_resnet34_LM.onnx",
        extra_files: &[],
    },
];

pub fn find_spec(id: &str) -> Option<&'static ModelSpec> {
    CATALOGUE.iter().find(|m| m.id == id)
}

fn is_spec_installed(models_dir: &Path, spec: &ModelSpec) -> bool {
    if !models_dir.join(spec.marker_rel).is_file() {
        return false;
    }
    spec.extra_files
        .iter()
        .all(|(rel, _)| models_dir.join(rel).is_file())
}

pub fn model_path(models_dir: &Path, id: &str) -> Result<PathBuf, ModelError> {
    let spec = find_spec(id).ok_or_else(|| ModelError::UnknownModel(id.into()))?;
    if is_spec_installed(models_dir, spec) {
        Ok(models_dir.join(spec.marker_rel))
    } else {
        Err(ModelError::NotInstalled(id.into()))
    }
}

pub fn list_models(models_dir: &Path) -> Vec<ModelStatus> {
    CATALOGUE
        .iter()
        .map(|m| {
            let marker = models_dir.join(m.marker_rel);
            let installed = is_spec_installed(models_dir, m);
            let disk_bytes = if installed {
                if m.is_tar_bz2 || !m.extra_files.is_empty() {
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
                family: m.family.to_string(),
                language: m.language.to_string(),
                speed: m.speed.to_string(),
                tags: m.tags.iter().map(|s| (*s).to_string()).collect(),
                description: m.description.to_string(),
                size_mb: m.size_mb,
                required: m.required,
                installed,
                disk_bytes,
            }
        })
        .collect()
}

/// Удалить необязательную скачанную модель с диска и вернуть количество освобождённых байт.
pub fn delete_model(models_dir: &Path, id: &str) -> Result<u64, ModelError> {
    let spec = find_spec(id).ok_or_else(|| ModelError::UnknownModel(id.into()))?;
    if spec.required {
        return Err(ModelError::RequiredModel(id.into()));
    }
    let marker = models_dir.join(spec.marker_rel);
    let target = if spec.is_tar_bz2 || !spec.extra_files.is_empty() {
        marker.parent().unwrap_or(&marker).to_path_buf()
    } else {
        marker
    };
    if !target.exists() {
        return Ok(0);
    }
    // Защита: никогда не удаляем сам корень `models_dir`
    if target == models_dir {
        return Ok(0);
    }
    let bytes = if target.is_dir() {
        let sz = dir_size(&target);
        fs::remove_dir_all(&target)?;
        sz
    } else {
        let sz = fs::metadata(&target).map(|m| m.len()).unwrap_or(0);
        fs::remove_file(&target)?;
        sz
    };
    Ok(bytes)
}

fn download_single_file<F>(
    url: &str,
    dst: &Path,
    model_id: &str,
    base_downloaded: u64,
    estimated_total: u64,
    on_progress: &mut F,
) -> Result<u64, ModelError>
where
    F: FnMut(DownloadProgress),
{
    let resp = ureq::get(url)
        .header("User-Agent", "meet-transcriber/1.0")
        .call()
        .map_err(|e| ModelError::Http(e.to_string()))?;

    let content_len = resp
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    let total = estimated_total.max(base_downloaded + content_len);

    let mut reader = resp.into_body().into_reader();
    let mut out_file = File::create(dst)?;
    let mut buf = vec![0u8; 128 * 1024];
    let mut file_downloaded = 0u64;
    let mut last_emit = 0u64;

    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        out_file.write_all(&buf[..n])?;
        file_downloaded += n as u64;
        let cur = base_downloaded + file_downloaded;
        if file_downloaded - last_emit >= 512 * 1024 || cur >= total {
            last_emit = file_downloaded;
            on_progress(DownloadProgress {
                model_id: model_id.to_string(),
                downloaded_bytes: cur,
                total_bytes: total.max(cur),
                stage: "downloading".to_string(),
            });
        }
    }
    out_file.flush()?;
    Ok(file_downloaded)
}

/// Скачать и атомарно установить модель из каталога.
pub fn download_model<F>(models_dir: &Path, id: &str, mut on_progress: F) -> Result<PathBuf, ModelError>
where
    F: FnMut(DownloadProgress),
{
    let spec = find_spec(id).ok_or_else(|| ModelError::UnknownModel(id.into()))?;
    fs::create_dir_all(models_dir)?;

    let marker = models_dir.join(spec.marker_rel);
    if is_spec_installed(models_dir, spec) {
        on_progress(DownloadProgress {
            model_id: id.to_string(),
            downloaded_bytes: 1,
            total_bytes: 1,
            stage: "done".to_string(),
        });
        return Ok(marker);
    }

    let estimated_total = (spec.size_mb as u64) * 1_048_576;

    if !spec.is_tar_bz2 && !spec.extra_files.is_empty() {
        // Мультифайловая ONNX-модель (например GigaAM-v4 CTC, Whisper large-v3/medium INT8):
        // скачиваем все файлы во временную папку и переносим в целевую папку атомарно.
        let stage_dir = models_dir.join(format!(".dl-stage-{}-{}", id, Uuid::new_v4().simple()));
        fs::create_dir_all(&stage_dir)?;
        let mut downloaded_total = 0u64;

        let mut all_files: Vec<(&str, &str)> = Vec::with_capacity(1 + spec.extra_files.len());
        all_files.push((spec.marker_rel, spec.url));
        all_files.extend_from_slice(spec.extra_files);

        let dl_res = (|| -> Result<(), ModelError> {
            for (rel, url) in &all_files {
                let tmp_file = stage_dir.join(
                    Path::new(rel)
                        .file_name()
                        .unwrap_or_else(|| std::ffi::OsStr::new("file.bin")),
                );
                let got = download_single_file(
                    url,
                    &tmp_file,
                    id,
                    downloaded_total,
                    estimated_total,
                    &mut on_progress,
                )?;
                downloaded_total += got;
            }
            for (rel, _) in &all_files {
                let src = stage_dir.join(
                    Path::new(rel)
                        .file_name()
                        .unwrap_or_else(|| std::ffi::OsStr::new("file.bin")),
                );
                let dst = models_dir.join(rel);
                if let Some(parent) = dst.parent() {
                    fs::create_dir_all(parent)?;
                }
                if dst.exists() {
                    let _ = fs::remove_file(&dst);
                }
                fs::rename(&src, &dst)?;
            }
            Ok(())
        })();
        let _ = fs::remove_dir_all(&stage_dir);
        dl_res?;

        on_progress(DownloadProgress {
            model_id: id.to_string(),
            downloaded_bytes: downloaded_total.max(estimated_total),
            total_bytes: downloaded_total.max(estimated_total),
            stage: "done".to_string(),
        });
        return Ok(marker);
    }

    let tmp_path = models_dir.join(format!(".download-{}-{}.tmp", id, Uuid::new_v4().simple()));
    let downloaded = download_single_file(
        spec.url,
        &tmp_path,
        id,
        0,
        estimated_total,
        &mut on_progress,
    )?;
    let total_bytes = estimated_total.max(downloaded);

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

/// Быстрая проверка реальной доступности CUDA EP на Windows/Linux.
/// Важно: одного системного `nvcuda.dll` недостаточно — если сборка использует CPU-only
/// `onnxruntime.dll` (без `onnxruntime_providers_cuda.dll`), sherpa-onnx тихо откатится на CPU,
/// а ложное `provider = "cuda"` зажмёт CPU-потоки до GPU-лимитов (2–4× замедление).
pub fn has_cuda_driver() -> bool {
    *HAS_CUDA.get_or_init(|| {
        #[cfg(target_os = "windows")]
        {
            let sys_root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
            let has_driver = Path::new(&sys_root)
                .join("System32")
                .join("nvcuda.dll")
                .is_file();
            if !has_driver {
                return false;
            }
            std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(|d| d.join("onnxruntime_providers_cuda.dll")))
                .is_some_and(|p| p.is_file())
        }
        #[cfg(target_os = "linux")]
        {
            let has_driver = [
                "/usr/lib/x86_64-linux-gnu/libcuda.so.1",
                "/usr/lib/aarch64-linux-gnu/libcuda.so.1",
                "/usr/lib64/libcuda.so.1",
                "/usr/lib/libcuda.so.1",
            ]
            .iter()
            .any(|p| Path::new(p).is_file());
            if !has_driver {
                return false;
            }
            std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(|d| d.join("libonnxruntime_providers_cuda.so")))
                .is_some_and(|p| p.is_file())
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

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn catalogue_covers_all_asr_families_and_maps_presets() {
        assert_eq!(preset_model_id("gigaam-v4"), MODEL_GIGAAM_V4);
        assert_eq!(preset_model_id("gigaam-v4-ctc"), MODEL_GIGAAM_V4_CTC);
        assert_eq!(preset_model_id("v4_ctc"), MODEL_GIGAAM_V4_CTC);
        assert_eq!(preset_model_id("gigaam-v3"), MODEL_GIGAAM_V3);
        assert_eq!(preset_model_id("gigaam-v3-ctc"), MODEL_GIGAAM_V3_CTC);
        assert_eq!(preset_model_id("parakeet-tdt-v3"), MODEL_PARAKEET_TDT_V3);
        assert_eq!(preset_model_id("whisper-turbo-ru"), MODEL_WHISPER_TURBO_RU);
        assert_eq!(preset_model_id("whisper-turbo"), MODEL_WHISPER_TURBO);
        assert_eq!(preset_model_id("whisper-large-v3"), MODEL_WHISPER_LARGE_V3);
        assert_eq!(preset_model_id("whisper-medium"), MODEL_WHISPER_MEDIUM);

        let dir = tempdir().unwrap();
        let list = list_models(dir.path());
        assert_eq!(list.len(), 13);
        assert!(list.iter().any(|m| m.id == MODEL_GIGAAM_V4_CTC && m.family == "gigaam"));
        assert!(list.iter().any(|m| m.id == MODEL_PARAKEET_TDT_V3 && m.family == "parakeet"));
        assert!(list.iter().any(|m| m.id == MODEL_WHISPER_TURBO_RU && m.family == "whisper"));
        assert!(list.iter().any(|m| m.id == MODEL_GTCRN_DENOISER && m.family == "system"));
    }

    #[test]
    fn multifile_model_requires_all_files_and_delete_protects_required() {
        let dir = tempdir().unwrap();
        let ctc_dir = dir.path().join("gigaam-v4-ctc");
        fs::create_dir_all(&ctc_dir).unwrap();
        fs::write(ctc_dir.join("model.int8.onnx"), vec![1u8; 2048]).unwrap();

        // Без tokens.txt мультифайловая модель НЕ считается установленной
        assert!(model_path(dir.path(), MODEL_GIGAAM_V4_CTC).is_err());

        fs::write(ctc_dir.join("tokens.txt"), b"<blk> 145\n").unwrap();
        assert!(model_path(dir.path(), MODEL_GIGAAM_V4_CTC).is_ok());

        // Удаление необязательной модели освобождает место
        let freed = delete_model(dir.path(), MODEL_GIGAAM_V4_CTC).unwrap();
        assert!(freed >= 2048);
        assert!(!ctc_dir.exists());

        // Удаление обязательной базовой модели запрещено
        assert!(matches!(
            delete_model(dir.path(), MODEL_SILERO_VAD),
            Err(ModelError::RequiredModel(_))
        ));
    }
}
