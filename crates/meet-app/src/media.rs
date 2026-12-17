//! Локальный HTTP-сервер стриминга аудиодорожек с поддержкой Range-запросов,
//! точным декодированием Opus в 24 кГц WAV (для идеальной перемотки в WKWebView на macOS)
//! и реальным сведением `sys + mic` для режима «Обе» без внешнего ffmpeg.

use crate::recorder::RecorderManager;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{Request, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use meet_store::Store;
use opus_pure::ogg::{OggOpusReader, Trim};
use opus_pure::OpusDecoder;
use serde::Deserialize;
use std::collections::{HashMap, VecDeque};
use std::fs::{self, File};
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::UNIX_EPOCH;
use tokio::net::TcpListener;
use tower_http::cors::{Any, CorsLayer};
use tower_http::services::ServeFile;

const PLAYBACK_RATE: i32 = 24_000;
const MIX_CHUNK_SAMPLES: usize = PLAYBACK_RATE as usize; // 1.0 с = 24 000 сэмплов (~96 КБ на дорожку)
const SOFT_LIMIT_THRESHOLD: f32 = 0.85;
const MAX_CACHE_FILES: usize = 8;

static CACHE_LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();

fn cache_lock_for(path: &Path) -> Arc<Mutex<()>> {
    let map = CACHE_LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = map.lock().unwrap_or_else(|e| e.into_inner());
    if guard.len() > 64 {
        guard.retain(|_, v| Arc::strong_count(v) > 1);
    }
    Arc::clone(
        guard
            .entry(path.to_path_buf())
            .or_insert_with(|| Arc::new(Mutex::new(()))),
    )
}

#[derive(Clone)]
struct MediaState {
    store: Arc<Store>,
    recorder: Arc<RecorderManager>,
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

pub async fn start_media_server(
    store: Arc<Store>,
    recorder: Arc<RecorderManager>,
) -> Result<MediaServer, std::io::Error> {
    let token = uuid::Uuid::new_v4().simple().to_string();
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let cache_dir = std::env::temp_dir().join("meet-playback-cache");
    let _ = fs::create_dir_all(&cache_dir);

    let state = MediaState {
        store,
        recorder,
        token: token.clone(),
        cache_dir,
    };

    let cors = CorsLayer::new().allow_origin(Any).allow_methods(Any);
    let app = Router::new()
        .route("/audio/{id}", get(serve_audio))
        .route("/voice-avatar/{name}", get(serve_voice_avatar))
        .route("/voice-sample/{name}", get(serve_voice_sample))
        .route("/slide/{id}/{filename}", get(serve_slide))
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
        "m4a" | "mp4" => "audio/mp4",
        "mov" => "video/quicktime",
        "mkv" => "video/x-matroska",
        "flac" => "audio/flac",
        _ => "application/octet-stream",
    };
    let svc = ServeFile::new_with_mime(path, &mime.parse().unwrap());
    match tower::ServiceExt::oneshot(svc, req).await {
        Ok(res) => res.into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

#[derive(Deserialize)]
struct TokenQuery {
    token: String,
}

async fn serve_voice_avatar(
    State(state): State<MediaState>,
    AxumPath(name): AxumPath<String>,
    Query(query): Query<TokenQuery>,
    req: Request<axum::body::Body>,
) -> Response {
    if query.token != state.token {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let Some(path) = state.store.voice_avatar_path(&name) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mime = match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        _ => "image/png",
    };
    let svc = ServeFile::new_with_mime(path, &mime.parse().unwrap());
    match tower::ServiceExt::oneshot(svc, req).await {
        Ok(mut res) => {
            res.headers_mut().insert(
                axum::http::header::CACHE_CONTROL,
                axum::http::HeaderValue::from_static("no-cache"),
            );
            res.into_response()
        }
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

async fn serve_voice_sample(
    State(state): State<MediaState>,
    AxumPath(name): AxumPath<String>,
    Query(query): Query<TokenQuery>,
    req: Request<axum::body::Body>,
) -> Response {
    if query.token != state.token {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let store = state.store.clone();
    let cache_dir = state.cache_dir.clone();
    let speaker_name = name.clone();
    let resolved = tokio::task::spawn_blocking(move || {
        prepare_voice_sample_wav(&store, &cache_dir, &speaker_name)
    })
    .await;

    let path = match resolved {
        Ok(Ok(p)) => p,
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    let svc = ServeFile::new_with_mime(path, &"audio/wav".parse().unwrap());
    match tower::ServiceExt::oneshot(svc, req).await {
        Ok(res) => res.into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

async fn serve_slide(
    State(state): State<MediaState>,
    AxumPath((id, filename)): AxumPath<(String, String)>,
    Query(query): Query<TokenQuery>,
    req: Request<axum::body::Body>,
) -> Response {
    if query.token != state.token {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    if filename.is_empty()
        || filename.contains(['/', '\\'])
        || filename == "."
        || filename == ".."
        || filename.contains("..")
    {
        return StatusCode::BAD_REQUEST.into_response();
    }

    let slides_dir = if id == "live" {
        state.recorder.active_slides_dir()
    } else if let Ok(dir) = state.store.recording_dir(&id) {
        Some(dir.join("slides"))
    } else {
        state.recorder.slides_dir_for(&id)
    };

    let Some(dir) = slides_dir else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let path = dir.join(&filename);
    if !path.is_file() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let mime = match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        _ => "image/png",
    };
    let svc = ServeFile::new_with_mime(path, &mime.parse().unwrap());
    match tower::ServiceExt::oneshot(svc, req).await {
        Ok(mut res) => {
            res.headers_mut().insert(
                axum::http::header::CACHE_CONTROL,
                axum::http::HeaderValue::from_static("private, max-age=3600"),
            );
            res.into_response()
        }
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

/// Вырезать короткий чистый образец голоса спикера (2–7 с, 16 кГц WAV) из библиотеки для прослушивания.
fn prepare_voice_sample_wav(
    store: &Store,
    cache_dir: &Path,
    speaker_name: &str,
) -> Result<PathBuf, String> {
    let list = store
        .list_recordings(&meet_core::LibraryQuery {
            speaker: Some(speaker_name.to_string()),
            limit: Some(15),
            ..Default::default()
        })
        .map_err(|e| e.to_string())?;

    let mut chosen: Option<(String, PathBuf, String, f64, f64)> = None;
    let mut best_score = f64::NEG_INFINITY;

    for rec in list {
        let Ok(detail) = store.get_recording_detail(&rec.id) else {
            continue;
        };
        let Ok(dir) = store.recording_dir(&rec.id) else {
            continue;
        };
        let Some(tr) = detail.transcript else {
            continue;
        };
        for seg in tr.segments {
            if seg.speaker != speaker_name {
                continue;
            }
            let dur = (seg.end - seg.start).max(0.0);
            if dur < 1.0 {
                continue;
            }
            let clean_bonus = if seg.overlap { 0.0 } else { 10.0 };
            // Идеальная длительность образца — около 4–5 секунд
            let dur_score = 6.0 - (dur.min(8.0) - 4.5).abs();
            let score = clean_bonus + dur_score;
            if score > best_score {
                let track = seg.track.unwrap_or_else(|| "sys".into());
                let audio = resolve_track_audio_file(&dir, &track);
                if let Some(audio_path) = audio {
                    best_score = score;
                    chosen = Some((rec.id.clone(), audio_path, track, seg.start, seg.end));
                }
            }
        }
        if best_score >= 15.0 {
            break;
        }
    }

    let (rec_id, audio_path, track, start, end) =
        chosen.ok_or_else(|| "Не найден подходящий фрагмент речи для прослушивания".to_string())?;

    let clip_end = end.min(start + 7.0).max(start + 1.0);
    let safe_id: String = rec_id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    let cache_path = cache_dir.join(format!(
        "vsample_{safe_id}_{track}_{}_{}.wav",
        (start * 100.0) as u64,
        (clip_end * 100.0) as u64
    ));
    let lock = cache_lock_for(&cache_path);
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    if cache_path.is_file() {
        return Ok(cache_path);
    }

    let pcm = meet_ml::audio::decode_to_mono_16k(&audio_path).map_err(|e| e.to_string())?;
    let i0 = ((start * 16_000.0).round() as usize).min(pcm.len());
    let i1 = ((clip_end * 16_000.0).round() as usize).min(pcm.len());
    if i1 <= i0 + 1600 {
        return Err("Аудиофрагмент оказался слишком коротким".into());
    }

    let tmp_path = cache_path.with_extension("wav.tmp");
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 16_000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(&tmp_path, spec).map_err(|e| e.to_string())?;
    for &s in &pcm[i0..i1] {
        let clamped = (s * 32767.0).clamp(-32768.0, 32767.0) as i16;
        writer.write_sample(clamped).map_err(|e| e.to_string())?;
    }
    writer.finalize().map_err(|e| e.to_string())?;
    fs::rename(&tmp_path, &cache_path).map_err(|e| e.to_string())?;
    Ok(cache_path)
}

fn resolve_track_audio_file(dir: &Path, track: &str) -> Option<PathBuf> {
    let primary = if track == "mic" {
        dir.join("mic.opus")
    } else {
        dir.join("sys.opus")
    };
    if primary.is_file() {
        return Some(primary);
    }
    for cand in ["sys.opus", "mic.opus", "sys.wav", "mic.wav"] {
        let p = dir.join(cand);
        if p.is_file() {
            return Some(p);
        }
    }
    if let Ok(entries) = fs::read_dir(dir) {
        for ent in entries.flatten() {
            let p = ent.path();
            if p.file_stem().and_then(|s| s.to_str()) == Some("source") && p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// Прочитать сдвиг дорожки микрофона относительно `sys` (для старых записей 0.6.x).
fn read_mic_track_offset_s(dir: &Path) -> f64 {
    if let Ok(raw) = fs::read_to_string(dir.join("transcript.json")) {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
            if let Some(off) = val.get("track_offset_applied_s").and_then(|v| v.as_f64()) {
                if off.is_finite() && off.abs() <= 30.0 {
                    return off;
                }
            }
        }
    }
    if let Ok(raw) = fs::read_to_string(dir.join("meta.json")) {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
            if let Some(off) = val.get("track_offset").and_then(|v| v.as_f64()) {
                if off.is_finite() && off.abs() <= 30.0 {
                    return off;
                }
            }
        }
    }
    0.0
}

fn prepare_playable_file(
    store: &Store,
    cache_dir: &Path,
    id: &str,
    track: &str,
) -> Result<PathBuf, String> {
    let dir = store.recording_dir(id).map_err(|e| e.to_string())?;
    let sys_opus = dir.join("sys.opus");
    let mic_opus = dir.join("mic.opus");
    let mic_offset_s = read_mic_track_offset_s(&dir);
    let off_ms = (mic_offset_s * 1000.0).round() as i64;

    if track == "both" && sys_opus.is_file() && mic_opus.is_file() {
        let key = format!(
            "{}_both_{}_{}_off{}.wav",
            sanitize(id),
            file_stamp(&sys_opus),
            file_stamp(&mic_opus),
            off_ms
        );
        let out = cache_dir.join(key);
        if out.is_file() {
            return Ok(out);
        }
        stream_mix_both_to_wav(&sys_opus, &mic_opus, mic_offset_s, &out)?;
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
        let apply_off = if track == "mic" { mic_offset_s } else { 0.0 };
        let apply_off_ms = (apply_off * 1000.0).round() as i64;
        let key = format!(
            "{}_{}_{}_off{}.wav",
            sanitize(id),
            sanitize(track),
            file_stamp(&raw_path),
            apply_off_ms
        );
        let out = cache_dir.join(key);
        if out.is_file() {
            return Ok(out);
        }
        if stream_single_opus_to_wav(&raw_path, apply_off, &out).is_ok() {
            prune_cache(cache_dir);
            return Ok(out);
        }
    }

    Ok(raw_path)
}

/// Потоковый декодер Ogg/Opus в 24 кГц моно без загрузки всего файла в память.
struct OpusMonoStream {
    reader: OggOpusReader<BufReader<File>>,
    decoder: OpusDecoder,
    trim: Trim,
    ch: usize,
    max_frame: usize,
    decode_buf: Vec<f32>,
    pending: VecDeque<f32>,
    prepend_silence: usize,
    skip_samples: usize,
    eof: bool,
}

impl OpusMonoStream {
    fn open(path: &Path) -> Result<Self, String> {
        Self::open_with_offset(path, 0.0)
    }

    fn open_with_offset(path: &Path, offset_s: f64) -> Result<Self, String> {
        let file = File::open(path).map_err(|e| e.to_string())?;
        let reader = OggOpusReader::new(BufReader::new(file)).map_err(|e| format!("{e:?}"))?;
        let head = reader.head().clone();
        let ch = head.channel_count.max(1) as usize;
        let decoder = head
            .decoder(PLAYBACK_RATE)
            .map_err(|e| format!("{e:?}"))?;
        let trim = Trim::new(&head, PLAYBACK_RATE, ch).map_err(|e| format!("{e:?}"))?;
        let max_frame = (PLAYBACK_RATE as usize / 1000) * 120;
        let shift = (offset_s * PLAYBACK_RATE as f64).round() as isize;
        let (prepend_silence, skip_samples) = if shift > 0 {
            (shift as usize, 0)
        } else {
            (0, (-shift) as usize)
        };
        Ok(Self {
            reader,
            decoder,
            trim,
            ch,
            max_frame,
            decode_buf: vec![0.0f32; max_frame * ch],
            pending: VecDeque::with_capacity(max_frame * 2),
            prepend_silence,
            skip_samples,
            eof: false,
        })
    }

    fn read_chunk(&mut self, dst: &mut Vec<f32>, max_samples: usize) -> Result<usize, String> {
        dst.clear();
        while self.prepend_silence > 0 && dst.len() < max_samples {
            let take = self.prepend_silence.min(max_samples - dst.len());
            dst.resize(dst.len() + take, 0.0);
            self.prepend_silence -= take;
        }
        while dst.len() < max_samples {
            while let Some(s) = self.pending.pop_front() {
                if self.skip_samples > 0 {
                    self.skip_samples -= 1;
                    continue;
                }
                dst.push(s);
                if dst.len() >= max_samples {
                    return Ok(dst.len());
                }
            }
            if self.eof {
                break;
            }
            match self.reader.read_packet().map_err(|e| format!("{e:?}"))? {
                Some(pkt) => {
                    let n = self
                        .decoder
                        .decode(&pkt.data, self.max_frame, &mut self.decode_buf)
                        .map_err(|e| format!("{e:?}"))?;
                    let kept = self.trim.keep(&pkt, &self.decode_buf[..n * self.ch]);
                    if self.ch == 1 {
                        self.pending.extend(kept.iter().copied());
                    } else {
                        let inv = 1.0 / self.ch as f32;
                        for frame in kept.chunks_exact(self.ch) {
                            let sum: f32 = frame.iter().copied().sum();
                            self.pending.push_back(sum * inv);
                        }
                    }
                }
                None => {
                    self.eof = true;
                }
            }
        }
        Ok(dst.len())
    }
}

/// Потоковый расчёт активного RMS дорожки (O(1) по памяти) для выравнивания громкости микрофона.
fn measure_active_rms_opus(path: &Path) -> Result<f32, String> {
    let mut stream = OpusMonoStream::open(path)?;
    let mut chunk = Vec::with_capacity(MIX_CHUNK_SAMPLES);
    let mut sum_sq = 0.0f64;
    let mut count = 0usize;
    // Берём каждый 4-й сэмпл (6 кГц) — точно и в 4 раза быстрее без потерь на RMS
    const STRIDE: usize = 4;

    loop {
        let n = stream.read_chunk(&mut chunk, MIX_CHUNK_SAMPLES)?;
        if n == 0 {
            break;
        }
        let mut i = 0usize;
        while i < n {
            let v = chunk[i].abs();
            if v > 0.01 {
                sum_sq += (v as f64) * (v as f64);
                count += 1;
            }
            i += STRIDE;
        }
    }
    if count == 0 {
        Ok(0.0)
    } else {
        Ok((sum_sq / count as f64).sqrt() as f32)
    }
}

/// Чистое линейное сведение в диапазоне `|x| <= 0.85` и плавный C1 soft-knee лимитер выше `0.85`
/// (без гармонических искажений `tanh` на обычной громкости речи).
fn soft_limit(x: f32) -> f32 {
    if !x.is_finite() {
        return 0.0;
    }
    let ax = x.abs();
    if ax <= SOFT_LIMIT_THRESHOLD {
        return x;
    }
    let headroom = 1.0 - SOFT_LIMIT_THRESHOLD;
    let excess = ax - SOFT_LIMIT_THRESHOLD;
    let limited = SOFT_LIMIT_THRESHOLD + headroom * (excess / headroom).tanh();
    limited.copysign(x)
}

fn wav_spec_24k() -> hound::WavSpec {
    hound::WavSpec {
        channels: 1,
        sample_rate: PLAYBACK_RATE as u32,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    }
}

fn unique_tmp_path(out: &Path) -> PathBuf {
    let name = out
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("audio.wav");
    out.with_file_name(format!("{name}.tmp.{}", uuid::Uuid::new_v4().simple()))
}

fn stream_mix_both_to_wav(
    sys_opus: &Path,
    mic_opus: &Path,
    mic_offset_s: f64,
    out: &Path,
) -> Result<(), String> {
    let lock = cache_lock_for(out);
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    if out.is_file() {
        return Ok(());
    }

    let sys_rms = measure_active_rms_opus(sys_opus)?;
    let mic_rms = measure_active_rms_opus(mic_opus)?;
    let target_sys = sys_rms.max(0.06);
    let raw_gain = if mic_rms < 0.002 {
        1.0
    } else {
        (target_sys / mic_rms).clamp(0.8, 3.5)
    };
    let mic_gain = if (raw_gain - 1.0).abs() > 0.12 {
        raw_gain
    } else {
        1.0
    };

    let tmp = unique_tmp_path(out);
    let write_res = (|| -> Result<(), String> {
        let mut sys_stream = OpusMonoStream::open(sys_opus)?;
        let mut mic_stream = OpusMonoStream::open_with_offset(mic_opus, mic_offset_s)?;
        let mut writer = hound::WavWriter::create(&tmp, wav_spec_24k()).map_err(|e| e.to_string())?;
        let mut sys_chunk = Vec::with_capacity(MIX_CHUNK_SAMPLES);
        let mut mic_chunk = Vec::with_capacity(MIX_CHUNK_SAMPLES);

        loop {
            let ns = sys_stream.read_chunk(&mut sys_chunk, MIX_CHUNK_SAMPLES)?;
            let nm = mic_stream.read_chunk(&mut mic_chunk, MIX_CHUNK_SAMPLES)?;
            let n = ns.max(nm);
            if n == 0 {
                break;
            }
            for i in 0..n {
                let s = sys_chunk.get(i).copied().unwrap_or(0.0);
                let m = (mic_chunk.get(i).copied().unwrap_or(0.0) * mic_gain).clamp(-0.98, 0.98);
                let mixed = soft_limit(s + m);
                let sample_i16 = (mixed.clamp(-1.0, 1.0) * 32767.0) as i16;
                writer.write_sample(sample_i16).map_err(|e| e.to_string())?;
            }
        }
        writer.finalize().map_err(|e| e.to_string())?;
        fs::rename(&tmp, out).map_err(|e| e.to_string())?;
        Ok(())
    })();

    if write_res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    write_res
}

fn stream_single_opus_to_wav(
    raw_path: &Path,
    offset_s: f64,
    out: &Path,
) -> Result<(), String> {
    let lock = cache_lock_for(out);
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    if out.is_file() {
        return Ok(());
    }

    let tmp = unique_tmp_path(out);
    let write_res = (|| -> Result<(), String> {
        let mut stream = OpusMonoStream::open_with_offset(raw_path, offset_s)?;
        let mut writer = hound::WavWriter::create(&tmp, wav_spec_24k()).map_err(|e| e.to_string())?;
        let mut chunk = Vec::with_capacity(MIX_CHUNK_SAMPLES);

        loop {
            let n = stream.read_chunk(&mut chunk, MIX_CHUNK_SAMPLES)?;
            if n == 0 {
                break;
            }
            for &s in &chunk[..n] {
                let sample_i16 = (s.clamp(-1.0, 1.0) * 32767.0) as i16;
                writer.write_sample(sample_i16).map_err(|e| e.to_string())?;
            }
        }
        writer.finalize().map_err(|e| e.to_string())?;
        fs::rename(&tmp, out).map_err(|e| e.to_string())?;
        Ok(())
    })();

    if write_res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    write_res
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn soft_limit_is_linear_up_to_085_and_bounded_above() {
        for &v in &[-0.85f32, -0.5, 0.0, 0.25, 0.84, 0.85] {
            assert_eq!(soft_limit(v), v);
        }
        let hi = soft_limit(1.2);
        assert!(hi > 0.85 && hi < 1.0, "unexpected limited value: {hi}");
        let lo = soft_limit(-1.8);
        assert!(lo < -0.85 && lo > -1.0, "unexpected limited value: {lo}");
    }
}
