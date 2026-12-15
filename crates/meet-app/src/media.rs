//! Локальный HTTP-сервер стриминга аудиодорожек с поддержкой Range-запросов,
//! точным декодированием Opus в 24 кГц WAV (для идеальной перемотки в WKWebView на macOS)
//! и реальным сведением `sys + mic` для режима «Обе» без внешнего ffmpeg.

use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{Request, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use meet_store::Store;
use opus_pure::ogg::{OggOpusReader, Trim};
use serde::Deserialize;
use std::fs::{self, File};
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;
use tokio::net::TcpListener;
use tower_http::cors::{Any, CorsLayer};
use tower_http::services::ServeFile;

const PLAYBACK_RATE: i32 = 24_000;
const MAX_CACHE_FILES: usize = 8;

#[derive(Clone)]
struct MediaState {
    store: Arc<Store>,
    token: String,
    cache_dir: PathBuf,
}

#[derive(Deserialize)]
struct AudioQuery {
    token: String,
    #[serde(default = "default_track")]
    track: String,
}

fn default_track() -> String {
    "both".to_string()
}

pub struct MediaServer {
    pub port: u16,
    pub token: String,
}

pub async fn start_media_server(store: Arc<Store>) -> Result<MediaServer, std::io::Error> {
    let token = uuid::Uuid::new_v4().simple().to_string();
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let cache_dir = std::env::temp_dir().join("meet-playback-cache");
    let _ = fs::create_dir_all(&cache_dir);

    let state = MediaState {
        store,
        token: token.clone(),
        cache_dir,
    };

    let cors = CorsLayer::new().allow_origin(Any).allow_methods(Any);
    let app = Router::new()
        .route("/audio/{id}", get(serve_audio))
        .layer(cors)
        .with_state(state);

    tokio::spawn(async move {
        if let Err(e) = axum::serve(listener, app).await {
            tracing::error!("Ошибка медиа-сервера: {e}");
        }
    });

    Ok(MediaServer { port, token })
}

async fn serve_audio(
    State(state): State<MediaState>,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<AudioQuery>,
    req: Request<axum::body::Body>,
) -> Response {
    if query.token != state.token {
        return StatusCode::UNAUTHORIZED.into_response();
    }

    let store = state.store.clone();
    let cache_dir = state.cache_dir.clone();
    let rec_id = id.clone();
    let track = query.track.clone();

    let resolved = tokio::task::spawn_blocking(move || {
        prepare_playable_file(&store, &cache_dir, &rec_id, &track)
    })
    .await;

    let path = match resolved {
        Ok(Ok(p)) => p,
        _ => return StatusCode::NOT_FOUND.into_response(),
    };

    let mime = match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "webm" => "audio/webm",
        "opus" | "ogg" => "audio/ogg",
        "wav" => "audio/wav",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "flac" => "audio/flac",
        _ => "application/octet-stream",
    };
    let svc = ServeFile::new_with_mime(path, &mime.parse().unwrap());
    match tower::ServiceExt::oneshot(svc, req).await {
        Ok(res) => res.into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

/// Подготовить аудиофайл, который WKWebView (macOS) и WebView2 (Windows) гарантированно играют
/// с точным позиционированием до миллисекунды:
/// - Для `track=both` при наличии `sys.opus` и `mic.opus` сводит обе дорожки в 24 кГц WAV с выравниванием микрофона;
/// - Для одиночных `.opus` декодирует в 24 кГц WAV (WKWebView на macOS искажает время Ogg/Opus);
/// - Для `.wav`/`.mp3`/`.m4a`/`.webm` отдаёт исходный файл напрямую.
fn prepare_playable_file(
    store: &Store,
    cache_dir: &Path,
    id: &str,
    track: &str,
) -> Result<PathBuf, String> {
    let dir = store.recording_dir(id).map_err(|e| e.to_string())?;
    let sys_opus = dir.join("sys.opus");
    let mic_opus = dir.join("mic.opus");

    if track == "both" && sys_opus.is_file() && mic_opus.is_file() {
        let key = format!(
            "{}_both_{}_{}.wav",
            sanitize(id),
            file_stamp(&sys_opus),
            file_stamp(&mic_opus)
        );
        let out = cache_dir.join(key);
        if out.is_file() {
            return Ok(out);
        }
        let sys_pcm = decode_opus_24k(&sys_opus)?;
        let mut mic_pcm = decode_opus_24k(&mic_opus)?;
        normalize_mic_gain(&mut mic_pcm, &sys_pcm);
        let len = sys_pcm.len().max(mic_pcm.len());
        let mut mixed = Vec::with_capacity(len);
        for i in 0..len {
            let s = sys_pcm.get(i).copied().unwrap_or(0.0);
            let m = mic_pcm.get(i).copied().unwrap_or(0.0);
            // Мягкий лимитер tanh предотвращает клиппинг при наложении реплик
            mixed.push((s + m).tanh());
        }
        write_wav_24k(&out, &mixed)?;
        prune_cache(cache_dir);
        return Ok(out);
    }

    let raw_path = store
        .resolve_audio_file(id, track)
        .map_err(|e| e.to_string())?;
    let ext = raw_path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    if ext == "opus" || ext == "ogg" {
        let key = format!(
            "{}_{}_{}.wav",
            sanitize(id),
            sanitize(track),
            file_stamp(&raw_path)
        );
        let out = cache_dir.join(key);
        if out.is_file() {
            return Ok(out);
        }
        if let Ok(pcm) = decode_opus_24k(&raw_path) {
            write_wav_24k(&out, &pcm)?;
            prune_cache(cache_dir);
            return Ok(out);
        }
    }

    Ok(raw_path)
}

fn decode_opus_24k(path: &Path) -> Result<Vec<f32>, String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    let mut reader = OggOpusReader::new(BufReader::new(file)).map_err(|e| format!("{e:?}"))?;
    let head = reader.head().clone();
    let ch = head.channel_count.max(1) as usize;
    let mut decoder = head
        .decoder(PLAYBACK_RATE)
        .map_err(|e| format!("{e:?}"))?;
    let mut trim = Trim::new(&head, PLAYBACK_RATE, ch).map_err(|e| format!("{e:?}"))?;
    let max_frame = (PLAYBACK_RATE as usize / 1000) * 120;
    let mut buf = vec![0.0f32; max_frame * ch];
    let mut mono = Vec::new();

    while let Some(pkt) = reader.read_packet().map_err(|e| format!("{e:?}"))? {
        let n = decoder
            .decode(&pkt.data, max_frame, &mut buf)
            .map_err(|e| format!("{e:?}"))?;
        let kept = trim.keep(&pkt, &buf[..n * ch]);
        if ch == 1 {
            mono.extend_from_slice(kept);
        } else {
            let inv = 1.0 / ch as f32;
            for frame in kept.chunks_exact(ch) {
                let sum: f32 = frame.iter().copied().sum();
                mono.push(sum * inv);
            }
        }
    }
    Ok(mono)
}

/// Мягкое выравнивание тихого микрофона до уровня дорожки собеседников (ограничение усиления до 3.5×).
fn normalize_mic_gain(mic: &mut [f32], sys: &[f32]) {
    let mic_rms = active_rms(mic);
    let sys_rms = active_rms(sys).max(0.06);
    if mic_rms < 0.002 {
        return;
    }
    let gain = (sys_rms / mic_rms).clamp(0.8, 3.5);
    if (gain - 1.0).abs() > 0.12 {
        for s in mic.iter_mut() {
            *s = (*s * gain).clamp(-0.98, 0.98);
        }
    }
}

fn active_rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let step = (samples.len() / 20_000).max(1);
    let mut sum_sq = 0.0f64;
    let mut count = 0usize;
    let mut i = 0;
    while i < samples.len() {
        let v = samples[i].abs();
        if v > 0.01 {
            sum_sq += (v as f64) * (v as f64);
            count += 1;
        }
        i += step;
    }
    if count == 0 {
        0.0
    } else {
        (sum_sq / count as f64).sqrt() as f32
    }
}

fn write_wav_24k(path: &Path, samples: &[f32]) -> Result<(), String> {
    let tmp = path.with_extension("wav.tmp");
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: PLAYBACK_RATE as u32,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(&tmp, spec).map_err(|e| e.to_string())?;
    for &s in samples {
        let i = (s.clamp(-1.0, 1.0) * 32767.0) as i16;
        writer.write_sample(i).map_err(|e| e.to_string())?;
    }
    writer.finalize().map_err(|e| e.to_string())?;
    fs::rename(&tmp, path).map_err(|e| e.to_string())?;
    Ok(())
}

fn file_stamp(path: &Path) -> String {
    let Ok(meta) = fs::metadata(path) else {
        return "0".into();
    };
    let len = meta.len();
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("{len}-{mtime}")
}

fn sanitize(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect()
}

fn prune_cache(cache_dir: &Path) {
    let Ok(entries) = fs::read_dir(cache_dir) else {
        return;
    };
    let mut files: Vec<(PathBuf, u64)> = entries
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            if p.extension().and_then(|x| x.to_str()) != Some("wav") {
                return None;
            }
            let t = e
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|m| m.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            Some((p, t))
        })
        .collect();
    if files.len() <= MAX_CACHE_FILES {
        return;
    }
    files.sort_by_key(|(_, t)| *t);
    for (p, _) in files.iter().take(files.len() - MAX_CACHE_FILES) {
        let _ = fs::remove_file(p);
    }
}
