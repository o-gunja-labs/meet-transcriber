//! Локальный HTTP API (127.0.0.1:8765/8766) для автоматизаций, CLI и интеграций.

use crate::recorder::RecorderManager;
use axum::extract::{Path as AxumPath, Query, Request, State};
use axum::http::{header, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use meet_core::paths::write_atomic;
use meet_core::{AppPaths, LibraryQuery, Settings};
use meet_store::Store;
use serde::Deserialize;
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
}

#[derive(Deserialize)]
struct SearchParams {
    q: Option<String>,
    limit: Option<usize>,
}

/// Убедиться, что файл `api.token` существует; при отсутствии — сгенерировать токен
/// с правами `0600` (на Unix), чтобы локальный HTTP API никогда не оставался открытым без авторизации.
pub(crate) fn ensure_api_token(paths: &AppPaths) -> Option<String> {
    if let Some(existing) = read_api_token(paths) {
        return Some(existing);
    }
    let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    let token_path = paths.data_dir.join("api.token");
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

pub(crate) fn build_api_router(
    paths: AppPaths,
    store: Arc<Store>,
    settings: Arc<RwLock<Settings>>,
    recorder: Arc<RecorderManager>,
) -> Router {
    let _ = ensure_api_token(&paths);
    let state = ApiState {
        paths,
        store,
        settings,
        recorder,
    };

    Router::new()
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
        .with_state(state)
}

/// Запустить локальный HTTP API на `127.0.0.1:<port>`, если включено в настройках разработчика.
pub async fn spawn_http_api(
    port: u16,
    store: Arc<Store>,
    settings: Arc<RwLock<Settings>>,
    recorder: Arc<RecorderManager>,
) {
    let app = build_api_router(AppPaths::discover(), store, settings, recorder);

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
    // Fail-closed: если токен отсутствует или не читается — доступ запрещён (401).
    let Some(expected) = read_api_token(&st.paths).or_else(|| ensure_api_token(&st.paths)) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::JobManager;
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
        let recorder = RecorderManager::new(paths.clone(), settings.clone(), store.clone(), jobs);

        let app = build_api_router(paths.clone(), store, settings, recorder);

        // 1. Токен должен сгенерироваться автоматически
        let token = read_api_token(&paths).expect("api.token should be auto-generated");
        assert!(token.len() >= 32);

        // 2. /api/health доступен без токена
        let res_health = app
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .uri("/api/health")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res_health.status(), StatusCode::OK);

        // 3. /api/recordings без Authorization -> 401 UNAUTHORIZED (fail-closed)
        let res_no_auth = app
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .uri("/api/recordings")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res_no_auth.status(), StatusCode::UNAUTHORIZED);

        // 4. /api/recordings с неверным токеном -> 401 UNAUTHORIZED
        let res_bad_auth = app
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .uri("/api/recordings")
                    .header(header::AUTHORIZATION, "Bearer wrong-token")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res_bad_auth.status(), StatusCode::UNAUTHORIZED);

        // 5. /api/recordings с правильным токеном -> 200 OK
        let res_ok = app
            .oneshot(
                axum::http::Request::builder()
                    .uri("/api/recordings")
                    .header(header::AUTHORIZATION, format!("Bearer {token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res_ok.status(), StatusCode::OK);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
