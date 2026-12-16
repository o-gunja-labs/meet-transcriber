//! Локальный HTTP API (127.0.0.1:8765/8766) для автоматизаций, CLI и интеграций.

use crate::recorder::RecorderManager;
use axum::extract::{Path as AxumPath, Query, Request, State};
use axum::http::{header, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use meet_core::{AppPaths, LibraryQuery, Settings};
use meet_store::Store;
use serde::Deserialize;
use std::net::SocketAddr;
use std::sync::{Arc, RwLock};
use tracing::{info, warn};

#[derive(Clone)]
struct ApiState {
    paths: AppPaths,
    store: Arc<Store>,
    settings: Arc<RwLock<Settings>>,
    recorder: Arc<RecorderManager>,
}

#[derive(Deserialize)]
struct SearchParams {
    q: Option<String>,
    limit: Option<usize>,
}

/// Запустить локальный HTTP API на `127.0.0.1:<port>`, если включено в настройках разработчика.
pub async fn spawn_http_api(
    port: u16,
    store: Arc<Store>,
    settings: Arc<RwLock<Settings>>,
    recorder: Arc<RecorderManager>,
) {
    let state = ApiState {
        paths: AppPaths::discover(),
        store,
        settings,
        recorder,
    };

    let app = Router::new()
        .route("/api/health", get(health))
        .route("/api/recordings", get(list_recordings))
        .route("/api/recordings/{id}", get(get_recording))
        .route("/api/recordings/{id}/kb-export", post(kb_export))
        .route("/api/recording/status", get(rec_status))
        .route("/api/recording/start", post(rec_start))
        .route("/api/recording/stop", post(rec_stop))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            require_bearer_auth,
        ))
        .with_state(state);

    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    match tokio::net::TcpListener::bind(addr).await {
        Ok(listener) => {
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
    let raw = std::fs::read_to_string(paths.data_dir.join("api.token")).ok()?;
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

async fn require_bearer_auth(State(st): State<ApiState>, req: Request, next: Next) -> Response {
    if req.uri().path() == "/api/health" {
        return next.run(req).await;
    }
    if let Some(expected) = read_api_token(&st.paths) {
        let provided = req
            .headers()
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| {
                let mut parts = s.splitn(2, char::is_whitespace);
                let scheme = parts.next()?;
                let token = parts.next()?.trim();
                if scheme.eq_ignore_ascii_case("bearer") && !token.is_empty() {
                    Some(token)
                } else {
                    None
                }
            });
        let authorized = provided
            .map(|tok| constant_time_eq(tok.as_bytes(), expected.as_bytes()))
            .unwrap_or(false);
        if !authorized {
            return StatusCode::UNAUTHORIZED.into_response();
        }
    }
    next.run(req).await
}

async fn health(State(st): State<ApiState>) -> Json<serde_json::Value> {
    Json(serde_json::json!({
        "ok": true,
        "version": crate::system::app_version(),
        "recording": st.recorder.is_recording(),
    }))
}

async fn list_recordings(
    State(st): State<ApiState>,
    Query(p): Query<SearchParams>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    let list = st
        .store
        .list_recordings(&LibraryQuery {
            q: p.q,
            limit: p.limit.or(Some(50)),
            ..Default::default()
        })
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(serde_json::json!(list)))
}

async fn get_recording(
    State(st): State<ApiState>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    let detail = st
        .store
        .get_recording_detail(&id)
        .map_err(|_| StatusCode::NOT_FOUND)?;
    Ok(Json(serde_json::json!(detail)))
}

async fn kb_export(
    State(st): State<ApiState>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let exp_settings = st.settings.read().unwrap().export.clone();
    let res = st
        .store
        .export_to_kb(&id, &exp_settings, false)
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(serde_json::json!(res)))
}

async fn rec_status(State(st): State<ApiState>) -> Json<serde_json::Value> {
    Json(serde_json::json!(st.recorder.snapshot()))
}

async fn rec_start(
    State(st): State<ApiState>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let recorder = st.recorder.clone();
    let snap = tokio::task::spawn_blocking(move || recorder.start_recording(None, false))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map_err(|e| (StatusCode::CONFLICT, e))?;
    Ok(Json(serde_json::json!(snap)))
}

async fn rec_stop(
    State(st): State<ApiState>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let recorder = st.recorder.clone();
    let fin = tokio::task::spawn_blocking(move || recorder.stop_recording(false))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    Ok(Json(serde_json::json!(fin)))
}
