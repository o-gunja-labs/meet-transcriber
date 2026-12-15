//! Локальный HTTP-сервер стриминга аудиодорожек с поддержкой Range-запросов
//! (для мгновенной перемотки часовых записей в WKWebView и WebView2).

use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{Request, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use meet_store::Store;
use serde::Deserialize;
use std::sync::Arc;
use tokio::net::TcpListener;
use tower_http::cors::{Any, CorsLayer};
use tower_http::services::ServeFile;

#[derive(Clone)]
struct MediaState {
    store: Arc<Store>,
    token: String,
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

    let state = MediaState {
        store,
        token: token.clone(),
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
    let Ok(path) = state.store.resolve_audio_file(&id, &query.track) else {
        return StatusCode::NOT_FOUND.into_response();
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
