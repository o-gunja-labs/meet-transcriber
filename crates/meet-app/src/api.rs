//! Локальный HTTP API (127.0.0.1:8766) для автоматизаций, агентских скиллов и CLI.
//!
//! 100% обратная совместимость с 0.6.8:
//! - публикует `<data_dir>/daemon.json` (`{port, token, pid, version}`);
//! - принимает авторизацию и через `Authorization: Bearer <token>`, и через `?token=<token>`;
//! - поддерживает все маршруты как под `/api/...`, так и на корне `/...` (как в 0.6.8);
//! - включает полный набор эндпоинтов по спикерам (`/recordings/{id}/speakers`,
//!   `/speakers/relabel`, `/speakers/apply`, `/speakers/undo`), транскрипту, экспорту,
//!   ИИ-обработке, голосам, `hotwords` и `glossary`.

use crate::jobs::JobManager;
use crate::recorder::RecorderManager;
use axum::extract::{Path as AxumPath, Query, Request, State};
use axum::http::{header, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use meet_core::paths::write_atomic;
use meet_core::{AppPaths, LibraryQuery, Settings};
use meet_llm::{
    ask_assistant, generate_analysis, generate_summary, improve_transcript, LlmConfig,
};
use meet_store::Store;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, RwLock};
use tracing::{info, warn};
use uuid::Uuid;

#[derive(Clone)]
struct ApiState {
    paths: AppPaths,
    store: Arc<Store>,
    settings: Arc<RwLock<Settings>>,
    recorder: Arc<RecorderManager>,
    jobs: JobManager,
    port: u16,
}

#[derive(Deserialize)]
struct SearchParams {
    q: Option<String>,
    limit: Option<usize>,
}

#[derive(Deserialize)]
struct ExportQuery {
    format: Option<String>,
}

#[derive(Deserialize)]
struct PatchRecordingBody {
    title: Option<String>,
    category: Option<String>,
}

#[derive(Deserialize, Default)]
struct TranscribeBody {
    speakers: Option<i32>,
}

#[derive(Deserialize, Default)]
struct KbExportBody {
    force: Option<bool>,
}

#[derive(Deserialize)]
struct RelabelBody {
    #[serde(alias = "indices")]
    idx: Vec<usize>,
    #[serde(alias = "speaker", alias = "name")]
    to: String,
}

#[derive(Deserialize)]
struct AskBody {
    #[serde(alias = "question", alias = "text")]
    message: String,
    quote: Option<String>,
}

#[derive(Deserialize)]
struct VoiceRenameBody {
    #[serde(alias = "name", alias = "to")]
    new_name: String,
}

#[derive(Deserialize)]
struct VoiceMergeBody {
    #[serde(alias = "into", alias = "target")]
    to: String,
}

#[derive(Deserialize)]
struct TextBody {
    #[serde(alias = "content")]
    text: String,
}

/// Убедиться, что файл `api.token` существует; при отсутствии — сгенерировать токен
/// с правами `0600` (на Unix), чтобы локальный HTTP API никогда не оставался открытым без авторизации.
pub(crate) fn ensure_api_token(paths: &AppPaths) -> Option<String> {
    if let Some(existing) = read_api_token(paths) {
        return Some(existing);
    }
    let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    let token_path = paths.api_token_path();
    if let Some(parent) = token_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if write_atomic(&token_path, token.as_bytes()).is_ok() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&token_path, std::fs::Permissions::from_mode(0o600));
        }
        return Some(token);
    }
    None
}

/// Записать `<data_dir>/daemon.json` (`{port, token, pid, version}`) для CLI и скриптов 0.6.8.
fn write_daemon_json(paths: &AppPaths, port: u16, token: &str) {
    let payload = json!({
        "port": port,
        "token": token,
        "pid": std::process::id(),
        "version": crate::system::app_version(),
    });
    let path = paths.daemon_json_path();
    if let Ok(bytes) = serde_json::to_vec_pretty(&payload) {
        if write_atomic(&path, &bytes).is_ok() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
            }
        }
    }
}

pub(crate) fn build_api_router(
    paths: AppPaths,
    store: Arc<Store>,
    settings: Arc<RwLock<Settings>>,
    recorder: Arc<RecorderManager>,
    jobs: JobManager,
) -> Router {
    let port = settings.read().unwrap().developer.http_api_port;
    let _ = ensure_api_token(&paths);
    let state = ApiState {
        paths,
        store,
        settings,
        recorder,
        jobs,
        port,
    };

    let routes = Router::new()
        // Здоровье, состояние, задачи
        .route("/health", get(health))
        .route("/state", get(daemon_state))
        .route("/jobs", get(list_jobs))
        // Запись и живой режим
        .route("/recording/status", get(rec_status))
        .route("/recording/start", post(rec_start))
        .route("/recording/stop", post(rec_stop))
        .route("/recording/cancel", post(rec_cancel))
        .route("/recording/keep", post(rec_keep))
        .route("/live/stop", post(rec_stop))
        .route("/backup", post(run_backup))
        // Библиотека и карточка записи
        .route("/recordings", get(list_recordings))
        .route(
            "/recordings/{id}",
            get(get_recording)
                .patch(patch_recording)
                .delete(delete_recording),
        )
        .route("/recordings/{id}/transcript", get(get_transcript))
        .route("/recordings/{id}/words", get(get_words))
        .route("/recordings/{id}/export", get(export_recording))
        .route("/recordings/{id}/transcribe", post(start_transcribe))
        .route("/recordings/{id}/kb-export", post(kb_export))
        .route("/recordings/{id}/notes", post(kb_export))
        // Спикеры (100% совместимость с 0.6.8)
        .route(
            "/recordings/{id}/speakers",
            get(get_speakers).post(post_speakers),
        )
        .route("/recordings/{id}/speakers/relabel", post(relabel_speakers))
        .route("/recordings/{id}/speakers/apply", post(apply_speakers))
        .route("/recordings/{id}/speakers/undo", post(undo_speakers))
        // ИИ по записи
        .route(
            "/recordings/{id}/summary",
            get(get_summary).post(run_summary),
        )
        .route("/recordings/{id}/analysis", post(run_analysis))
        .route("/recordings/{id}/improve", post(run_improve))
        .route("/recordings/{id}/ask", post(run_ask))
        // Голоса и словари
        .route("/voices", get(list_voices))
        .route("/voices/{name}", delete(delete_voice))
        .route("/voices/{name}/rename", post(rename_voice))
        .route("/voices/{name}/merge", post(merge_voice))
        .route("/hotwords", get(get_hotwords).put(put_hotwords))
        .route("/glossary", get(get_glossary).put(put_glossary));

    // Регистрируем одинаково и на `/api/...`, и без префикса `/...` (обратная совместимость с 0.6.8)
    Router::new()
        .nest("/api", routes.clone())
        .merge(routes)
        .layer(middleware::from_fn_with_state(
            state.clone(),
            require_bearer_auth,
        ))
        .with_state(state)
}

/// Запустить локальный HTTP API на `127.0.0.1:<port>`, если включено в настройках разработчика.
pub async fn spawn_http_api(
    port: u16,
    store: Arc<Store>,
    settings: Arc<RwLock<Settings>>,
    recorder: Arc<RecorderManager>,
    jobs: JobManager,
) {
    let paths = AppPaths::discover();
    let token = ensure_api_token(&paths).unwrap_or_default();
    let app = build_api_router(paths.clone(), store, settings, recorder, jobs);

    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    match tokio::net::TcpListener::bind(addr).await {
        Ok(listener) => {
            let bound_port = listener.local_addr().map(|a| a.port()).unwrap_or(port);
            if !token.is_empty() {
                write_daemon_json(&paths, bound_port, &token);
            }
            info!(%addr, "Локальный HTTP API запущен");
            if let Err(e) = axum::serve(listener, app).await {
                warn!(error = %e, "Локальный HTTP API остановлен");
            }
        }
        Err(e) => {
            warn!(%addr, error = %e, "Не удалось занять порт для локального HTTP API");
        }
    }
}

fn read_api_token(paths: &AppPaths) -> Option<String> {
    let raw = std::fs::read_to_string(paths.api_token_path()).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn query_token(req: &Request) -> Option<String> {
    let q = req.uri().query()?;
    for pair in q.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == "token" && !v.trim().is_empty() {
                return Some(v.trim().to_string());
            }
        }
    }
    None
}

async fn require_bearer_auth(State(st): State<ApiState>, req: Request, next: Next) -> Response {
    let path = req.uri().path();
    if path == "/api/health" || path == "/health" {
        return next.run(req).await;
    }
    let Some(expected) = read_api_token(&st.paths).or_else(|| ensure_api_token(&st.paths)) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let bearer = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| {
            let mut parts = s.splitn(2, char::is_whitespace);
            let scheme = parts.next()?;
            let token = parts.next()?.trim();
            if scheme.eq_ignore_ascii_case("bearer") && !token.is_empty() {
                Some(token.to_string())
            } else {
                None
            }
        });
    let provided = bearer.or_else(|| query_token(&req));
    let authorized = provided
        .as_deref()
        .map(|tok| constant_time_eq(tok.as_bytes(), expected.as_bytes()))
        .unwrap_or(false);
    if !authorized {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    next.run(req).await
}

async fn health(State(st): State<ApiState>) -> Json<Value> {
    Json(json!({
        "ok": true,
        "version": crate::system::app_version(),
        "recording": st.recorder.is_recording(),
    }))
}

async fn daemon_state(State(st): State<ApiState>) -> Json<Value> {
    let snap = st.recorder.snapshot();
    let watcher = st.recorder.watcher_snapshot();
    let jobs = st.jobs.list_jobs();
    Json(json!({
        "ok": true,
        "version": crate::system::app_version(),
        "port": st.port,
        "recording": snap.active,
        "snapshot": snap,
        "watcher": watcher,
        "jobs": jobs,
    }))
}

async fn list_jobs(State(st): State<ApiState>) -> Json<Value> {
    Json(json!(st.jobs.list_jobs()))
}

async fn rec_keep(State(st): State<ApiState>) -> Result<Json<Value>, (StatusCode, String)> {
    let recorder = st.recorder.clone();
    let snap = tokio::task::spawn_blocking(move || recorder.keep_temporary_recording())
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!(snap)))
}

async fn run_backup(State(st): State<ApiState>) -> Result<Json<Value>, (StatusCode, String)> {
    let paths = st.paths.clone();
    let settings = st.settings.read().unwrap().clone();
    let res = tokio::task::spawn_blocking(move || crate::system::create_backup(&paths, &settings, None))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!(res)))
}

async fn list_recordings(
    State(st): State<ApiState>,
    Query(p): Query<SearchParams>,
) -> Result<Json<Value>, StatusCode> {
    let list = st
        .store
        .list_recordings(&LibraryQuery {
            q: p.q,
            limit: p.limit.or(Some(50)),
            ..Default::default()
        })
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(json!(list)))
}

async fn get_recording(
    State(st): State<ApiState>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, StatusCode> {
    let detail = st
        .store
        .get_recording_detail(&id)
        .map_err(|_| StatusCode::NOT_FOUND)?;
    Ok(Json(json!(detail)))
}

async fn patch_recording(
    State(st): State<ApiState>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<PatchRecordingBody>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let mut last = None;
    if let Some(title) = body.title {
        last = Some(
            st.store
                .rename_recording(&id, &title)
                .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?,
        );
    }
    if let Some(cat) = body.category {
        let opt = (!cat.trim().is_empty()).then_some(cat);
        last = Some(
            st.store
                .set_category(&id, opt)
                .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?,
        );
    }
    if let Some(summary) = last {
        st.recorder.notify_library_updated(&id);
        Ok(Json(json!(summary)))
    } else {
        let detail = st
            .store
            .get_recording_detail(&id)
            .map_err(|e| (StatusCode::NOT_FOUND, e.to_string()))?;
        Ok(Json(json!(detail.summary)))
    }
}

async fn delete_recording(
    State(st): State<ApiState>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    st.store
        .delete_recording(&id)
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    st.recorder.notify_library_updated(&id);
    Ok(Json(json!({ "ok": true, "deleted": id })))
}

async fn get_transcript(
    State(st): State<ApiState>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, StatusCode> {
    let detail = st
        .store
        .get_recording_detail(&id)
        .map_err(|_| StatusCode::NOT_FOUND)?;
    match detail.transcript {
        Some(tr) => Ok(Json(json!(tr))),
        None => Err(StatusCode::NOT_FOUND),
    }
}

async fn get_words(
    State(st): State<ApiState>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, StatusCode> {
    let dir = st
        .store
        .recording_dir(&id)
        .map_err(|_| StatusCode::NOT_FOUND)?;
    let raw = std::fs::read_to_string(dir.join("words.json")).map_err(|_| StatusCode::NOT_FOUND)?;
    let val: Value = serde_json::from_str(&raw).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(val))
}

async fn export_recording(
    State(st): State<ApiState>,
    AxumPath(id): AxumPath<String>,
    Query(q): Query<ExportQuery>,
) -> Result<String, (StatusCode, String)> {
    let fmt = q.format.as_deref().unwrap_or("md");
    st.store
        .export_transcript_format(&id, fmt)
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))
}

async fn start_transcribe(
    State(st): State<ApiState>,
    AxumPath(id): AxumPath<String>,
    body: Option<Json<TranscribeBody>>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let dir = st
        .store
        .recording_dir(&id)
        .map_err(|e| (StatusCode::NOT_FOUND, e.to_string()))?;
    let settings = st.settings.read().unwrap().clone();
    let num_speakers = body.and_then(|b| b.0.speakers);
    let job = st
        .jobs
        .enqueue_transcribe_with_speakers(id, dir, &st.paths, &settings, num_speakers)
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!(job)))
}

async fn kb_export(
    State(st): State<ApiState>,
    AxumPath(id): AxumPath<String>,
    body: Option<Json<KbExportBody>>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let exp_settings = st.settings.read().unwrap().export.clone();
    let force = body.and_then(|b| b.0.force).unwrap_or(false);
    let res = st
        .store
        .export_to_kb(&id, &exp_settings, force)
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    st.recorder.notify_library_updated(&id);
    Ok(Json(json!(res)))
}

// ── Спикеры (полная совместимость с 0.6.8) ───────────────────────────────────

async fn get_speakers(
    State(st): State<ApiState>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let panel = st
        .store
        .list_recording_speakers(&id)
        .map_err(|e| (StatusCode::NOT_FOUND, e.to_string()))?;
    let threshold = st.settings.read().unwrap().asr.voice_threshold;
    Ok(Json(json!({
        "speakers": panel.speakers,
        "can_undo": panel.can_undo,
        "voice_threshold_default": threshold,
    })))
}

/// `POST /recordings/{id}/speakers` — совместим с 0.6.8:
/// принимает либо плоскую карту `{"Спикер 1": "Иван", "Спикер 2": "Ольга"}`,
/// либо объект `{"mapping": {...}, "remember": true}`.
async fn post_speakers(
    State(st): State<ApiState>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let (mapping, remember): (HashMap<String, String>, bool) =
        if let Some(m) = body.get("mapping").and_then(Value::as_object) {
            let rem = body
                .get("remember")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let pairs = m
                .iter()
                .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                .collect();
            (pairs, rem)
        } else if let Some(obj) = body.as_object() {
            let rem = obj
                .get("remember")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let pairs = obj
                .iter()
                .filter(|(k, _)| k.as_str() != "remember")
                .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                .collect();
            (pairs, rem)
        } else {
            return Err((
                StatusCode::BAD_REQUEST,
                "Ожидался JSON-объект {старое_имя: новое_имя}".into(),
            ));
        };

    let mut total_renamed = 0usize;
    let mut enrolled = Vec::new();
    for (old_name, new_name) in mapping {
        let updated = st
            .store
            .rename_recording_speaker(&id, &old_name, &new_name, remember)
            .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
        total_renamed += updated;
        if remember && updated > 0 {
            enrolled.push(new_name);
        }
    }
    let panel = st
        .store
        .list_recording_speakers(&id)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    if total_renamed > 0 {
        st.recorder.notify_library_updated(&id);
    }
    Ok(Json(json!({
        "ok": true,
        "renamed": total_renamed,
        "enrolled": enrolled,
        "speakers": panel.speakers,
        "can_undo": panel.can_undo,
    })))
}

/// `POST /recordings/{id}/speakers/relabel` — переназначить конкретные реплики спикеру `to`.
async fn relabel_speakers(
    State(st): State<ApiState>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<RelabelBody>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let changed = st
        .store
        .relabel_recording_segments(&id, &body.idx, &body.to)
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    let panel = st
        .store
        .list_recording_speakers(&id)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    if changed > 0 {
        st.recorder.notify_library_updated(&id);
    }
    Ok(Json(json!({
        "ok": true,
        "changed": changed,
        "speakers": panel.speakers,
        "can_undo": panel.can_undo,
    })))
}

/// `POST /recordings/{id}/speakers/apply` — батч операций (`ops: [{op: "rename"|"relabel", ...}]`).
async fn apply_speakers(
    State(st): State<ApiState>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let remember_map = body.get("remember").and_then(Value::as_object);
    let mut total_changed = 0usize;
    if let Some(ops) = body.get("ops").and_then(Value::as_array) {
        for op in ops {
            let kind = op.get("op").and_then(Value::as_str).unwrap_or("rename");
            match kind {
                "relabel" => {
                    let indices: Vec<usize> = op
                        .get("idx")
                        .or_else(|| op.get("indices"))
                        .and_then(Value::as_array)
                        .map(|a| {
                            a.iter()
                                .filter_map(|v| v.as_u64().map(|n| n as usize))
                                .collect()
                        })
                        .unwrap_or_default();
                    let to = op.get("to").and_then(Value::as_str).unwrap_or("");
                    total_changed += st
                        .store
                        .relabel_recording_segments(&id, &indices, to)
                        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
                }
                _ => {
                    let from = op
                        .get("from")
                        .or_else(|| op.get("old"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let to = op
                        .get("to")
                        .or_else(|| op.get("new"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let save_voice = op
                        .get("remember")
                        .and_then(Value::as_bool)
                        .or_else(|| {
                            remember_map
                                .and_then(|m| m.get(from).or_else(|| m.get(to)))
                                .and_then(Value::as_bool)
                        })
                        .unwrap_or(true);
                    if !from.is_empty() && !to.is_empty() {
                        total_changed += st
                            .store
                            .rename_recording_speaker(&id, from, to, save_voice)
                            .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
                    }
                }
            }
        }
    }
    let panel = st
        .store
        .list_recording_speakers(&id)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    if total_changed > 0 {
        st.recorder.notify_library_updated(&id);
    }
    Ok(Json(json!({
        "ok": true,
        "changed": total_changed,
        "speakers": panel.speakers,
        "can_undo": panel.can_undo,
    })))
}

async fn undo_speakers(
    State(st): State<ApiState>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let ok = st
        .store
        .undo_speaker_edit(&id)
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    let panel = st
        .store
        .list_recording_speakers(&id)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    if ok {
        st.recorder.notify_library_updated(&id);
    }
    Ok(Json(json!({
        "ok": ok,
        "speakers": panel.speakers,
        "can_undo": panel.can_undo,
    })))
}

// ── ИИ по записи ─────────────────────────────────────────────────────────────

async fn get_summary(
    State(st): State<ApiState>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, StatusCode> {
    let detail = st
        .store
        .get_recording_detail(&id)
        .map_err(|_| StatusCode::NOT_FOUND)?;
    Ok(Json(json!({ "summary": detail.summary_md })))
}

async fn run_summary(
    State(st): State<ApiState>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let dir = st
        .store
        .recording_dir(&id)
        .map_err(|e| (StatusCode::NOT_FOUND, e.to_string()))?;
    let settings = st.settings.read().unwrap().clone();
    let cfg = LlmConfig::from(&settings.llm);
    let folder = dir.clone();
    let md = tokio::task::spawn_blocking(move || generate_summary(&folder, &cfg))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    let _ = st.store.reindex_id(&id);
    let title = st
        .store
        .get_recording_detail(&id)
        .ok()
        .and_then(|d| d.meta.title);
    let _ = crate::hooks::fire_hook(
        &st.paths,
        &settings,
        crate::hooks::HookEvent::PostSummary,
        &dir,
        &id,
        title.as_deref(),
        false,
    );
    st.recorder.notify_library_updated(&id);
    Ok(Json(json!({ "ok": true, "summary": md })))
}

async fn run_analysis(
    State(st): State<ApiState>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let dir = st
        .store
        .recording_dir(&id)
        .map_err(|e| (StatusCode::NOT_FOUND, e.to_string()))?;
    let cfg = LlmConfig::from(&st.settings.read().unwrap().llm);
    let analysis = tokio::task::spawn_blocking(move || generate_analysis(&dir, &cfg))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    let _ = st.store.reindex_id(&id);
    st.recorder.notify_library_updated(&id);
    Ok(Json(json!(analysis)))
}

async fn run_improve(
    State(st): State<ApiState>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let dir = st
        .store
        .recording_dir(&id)
        .map_err(|e| (StatusCode::NOT_FOUND, e.to_string()))?;
    let cfg = LlmConfig::from(&st.settings.read().unwrap().llm);
    let data_dir = st.paths.data_dir.clone();
    let edited = tokio::task::spawn_blocking(move || {
        let gloss = meet_llm::load_lexicon_for_llm(&data_dir);
        improve_transcript(&dir, &cfg, gloss.as_deref())
    })
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    let _ = st.store.reindex_id(&id);
    st.recorder.notify_library_updated(&id);
    Ok(Json(json!({ "ok": true, "edited_segments": edited })))
}

async fn run_ask(
    State(st): State<ApiState>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<AskBody>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let dir = st
        .store
        .recording_dir(&id)
        .map_err(|e| (StatusCode::NOT_FOUND, e.to_string()))?;
    let (cfg, profile, autonomy, kb_exclude) = {
        let s = st.settings.read().unwrap();
        (
            LlmConfig::from(&s.llm),
            s.assist.profile.clone(),
            s.assist.autonomy.clone(),
            s.assist.kb_exclude.clone(),
        )
    };
    let (_u, reply) = tokio::task::spawn_blocking(move || {
        ask_assistant(
            &dir,
            &cfg,
            &profile,
            &autonomy,
            &kb_exclude,
            &body.message,
            body.quote.as_deref(),
        )
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
    .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(json!(reply)))
}

// ── Голоса и словари ─────────────────────────────────────────────────────────

async fn list_voices(State(st): State<ApiState>) -> Result<Json<Value>, StatusCode> {
    let list = st
        .store
        .list_voices()
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(json!(list)))
}

async fn delete_voice(
    State(st): State<ApiState>,
    AxumPath(name): AxumPath<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    st.store
        .delete_voice(&name)
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    st.recorder.notify_library_updated("voices");
    Ok(Json(json!({ "ok": true })))
}

async fn rename_voice(
    State(st): State<ApiState>,
    AxumPath(name): AxumPath<String>,
    Json(body): Json<VoiceRenameBody>,
) -> Result<Json<Value>, (StatusCode, String)> {
    st.store
        .rename_voice(&name, &body.new_name)
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    st.recorder.notify_library_updated("voices");
    Ok(Json(json!({ "ok": true })))
}

async fn merge_voice(
    State(st): State<ApiState>,
    AxumPath(name): AxumPath<String>,
    Json(body): Json<VoiceMergeBody>,
) -> Result<Json<Value>, (StatusCode, String)> {
    st.store
        .merge_voices(&name, &body.to)
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    st.recorder.notify_library_updated("voices");
    Ok(Json(json!({ "ok": true })))
}

async fn get_hotwords(State(st): State<ApiState>) -> Json<Value> {
    let text = crate::system::read_hotwords(&st.paths);
    Json(json!({ "text": text }))
}

async fn put_hotwords(
    State(st): State<ApiState>,
    Json(body): Json<TextBody>,
) -> Result<Json<Value>, (StatusCode, String)> {
    write_atomic(&st.paths.hotwords_path(), body.text.as_bytes())
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({ "ok": true })))
}

async fn get_glossary(State(st): State<ApiState>) -> Json<Value> {
    let text = std::fs::read_to_string(st.paths.glossary_path()).unwrap_or_default();
    Json(json!({ "text": text }))
}

async fn put_glossary(
    State(st): State<ApiState>,
    Json(body): Json<TextBody>,
) -> Result<Json<Value>, (StatusCode, String)> {
    write_atomic(&st.paths.glossary_path(), body.text.as_bytes())
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({ "ok": true })))
}

// ── Управление записью ───────────────────────────────────────────────────────

async fn rec_status(State(st): State<ApiState>) -> Json<Value> {
    Json(json!(st.recorder.snapshot()))
}

async fn rec_start(State(st): State<ApiState>) -> Result<Json<Value>, (StatusCode, String)> {
    let recorder = st.recorder.clone();
    let snap = tokio::task::spawn_blocking(move || recorder.start_recording(None, false, true))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map_err(|e| (StatusCode::CONFLICT, e))?;
    Ok(Json(json!(snap)))
}

async fn rec_stop(State(st): State<ApiState>) -> Result<Json<Value>, (StatusCode, String)> {
    let recorder = st.recorder.clone();
    let fin = tokio::task::spawn_blocking(move || recorder.stop_recording(false))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!(fin)))
}

async fn rec_cancel(State(st): State<ApiState>) -> Result<Json<Value>, (StatusCode, String)> {
    let recorder = st.recorder.clone();
    let fin = tokio::task::spawn_blocking(move || recorder.stop_recording(true))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!(fin)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use tower::ServiceExt;

    #[tokio::test]
    async fn http_api_auto_generates_token_and_enforces_bearer_auth() {
        let dir = std::env::temp_dir().join(format!("meet-api-test-{}", Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let paths = AppPaths::from_data_dir(&dir);
        let settings = Arc::new(RwLock::new(Settings::default()));
        let store = Arc::new(Store::open(&paths, &settings.read().unwrap()).unwrap());
        let jobs = JobManager::start(store.clone(), settings.clone());
        let recorder = RecorderManager::new(
            paths.clone(),
            settings.clone(),
            store.clone(),
            jobs.clone(),
            Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        );

        let app = build_api_router(paths.clone(), store, settings, recorder, jobs);

        let tok = std::fs::read_to_string(paths.api_token_path()).unwrap();
        assert!(tok.trim().len() >= 32);

        // /api/health и /health доступны без токена
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/health")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        // Без токена — 401
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/recordings")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

        // С ?token= (совместимость с 0.6.8) — 200
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/state?token={}", tok.trim()))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        // С Bearer-токеном — 200
        let resp = app
            .oneshot(
                Request::builder()
                    .uri("/api/recordings")
                    .header(header::AUTHORIZATION, format!("Bearer {}", tok.trim()))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn http_api_speakers_rename_relabel_and_undo_work_on_068_paths() {
        let dir =
            std::env::temp_dir().join(format!("meet-api-spk-test-{}", Uuid::new_v4().simple()));
        let rec_dir = dir.join("recordings").join("2026-12-16_12-00");
        std::fs::create_dir_all(&rec_dir).unwrap();
        let tr = json!({
            "version": 1,
            "speakers": { "SPEAKER_00": "Спикер 1" },
            "segments": [
                { "start": 0.0, "end": 2.0, "speaker": "Спикер 1", "text": "Привет" },
                { "start": 2.5, "end": 5.0, "speaker": "Спикер 1", "text": "Как дела" }
            ]
        });
        std::fs::write(
            rec_dir.join("transcript.json"),
            serde_json::to_vec_pretty(&tr).unwrap(),
        )
        .unwrap();

        let paths = AppPaths::from_data_dir(&dir);
        let settings = Arc::new(RwLock::new(Settings::default()));
        let store = Arc::new(Store::open(&paths, &settings.read().unwrap()).unwrap());
        store.sync().unwrap();
        let jobs = JobManager::start(store.clone(), settings.clone());
        let recorder = RecorderManager::new(
            paths.clone(),
            settings.clone(),
            store.clone(),
            jobs.clone(),
            Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        );
        let app = build_api_router(paths.clone(), store.clone(), settings, recorder, jobs);
        let tok = std::fs::read_to_string(paths.api_token_path())
            .unwrap()
            .trim()
            .to_string();

        // 1. POST /recordings/<id>/speakers (0.6.8 плоская карта)
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/recordings/2026-12-16_12-00/speakers")
                    .header(header::AUTHORIZATION, format!("Bearer {tok}"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"Спикер 1": "Иван"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let d = store.get_recording_detail("2026-12-16_12-00").unwrap();
        assert_eq!(d.transcript.as_ref().unwrap().segments[0].speaker, "Иван");
        assert!(rec_dir.join("2026-12-16_transcript.md").is_file());

        // 2. POST /recordings/<id>/speakers/relabel
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/recordings/2026-12-16_12-00/speakers/relabel")
                    .header(header::AUTHORIZATION, format!("Bearer {tok}"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"idx": [1], "to": "Ольга"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let d2 = store.get_recording_detail("2026-12-16_12-00").unwrap();
        assert_eq!(d2.transcript.as_ref().unwrap().segments[0].speaker, "Иван");
        assert_eq!(d2.transcript.as_ref().unwrap().segments[1].speaker, "Ольга");

        // 3. POST /recordings/<id>/speakers/undo
        let resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/recordings/2026-12-16_12-00/speakers/undo")
                    .header(header::AUTHORIZATION, format!("Bearer {tok}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let d3 = store.get_recording_detail("2026-12-16_12-00").unwrap();
        assert_eq!(d3.transcript.as_ref().unwrap().segments[1].speaker, "Иван");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
