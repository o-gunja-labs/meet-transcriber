//! Локальный HTTP API (127.0.0.1:8765) для автоматизаций, CLI и интеграций.

use crate::recorder::RecorderManager;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use meet_core::{LibraryQuery, Settings};
use meet_store::Store;
use serde::Deserialize;
use std::net::SocketAddr;
use std::sync::{Arc, RwLock};
use tracing::{info, warn};

#[derive(Clone)]
struct ApiState {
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

async fn health(State(st): State<ApiState>) -> Json<serde_json::Value> {
    Json(serde_json::json!({
        "ok": true,
        "version": env!("CARGO_PKG_VERSION"),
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
    let snap = st
        .recorder
        .start_recording(None, false)
        .map_err(|e| (StatusCode::CONFLICT, e))?;
    Ok(Json(serde_json::json!(snap)))
}

async fn rec_stop(
    State(st): State<ApiState>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let fin = st
        .recorder
        .stop_recording(false)
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    Ok(Json(serde_json::json!(fin)))
}
