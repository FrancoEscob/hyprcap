//! Hyprcap Share HTTP service: bearer upload + public player.
//!
//! Video bytes are streamed to disk; the MP4 is never collected into a `Vec<u8>`.

mod config;
mod handlers;
mod id;
mod storage;

pub use config::{Config, DEFAULT_LISTEN, DEFAULT_MAX_UPLOAD_BYTES};

use std::path::PathBuf;

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;

use config::clips_dir;

/// Shared process state (cloned into handlers).
#[derive(Debug, Clone)]
pub struct AppState {
    pub token: String,
    pub data_dir: PathBuf,
    pub public_base_url: String,
    pub max_upload_bytes: u64,
}

impl AppState {
    pub fn from_config(config: Config) -> Self {
        Self {
            token: config.token,
            data_dir: config.data_dir,
            public_base_url: config.public_base_url,
            max_upload_bytes: config.max_upload_bytes,
        }
    }

    pub fn clips_dir(&self) -> PathBuf {
        clips_dir(&self.data_dir)
    }
}

/// HTTP router used by the binary and by oneshot tests.
pub fn app(state: AppState) -> Router {
    Router::new()
        .route("/healthz", get(handlers::healthz))
        .route("/api/upload", post(handlers::upload))
        .route("/w/{id}", get(handlers::watch))
        .route("/v/{id}", get(handlers::video))
        .fallback(handlers::not_found)
        .with_state(state)
}

/// Handler-level errors mapped to SPEC status codes.
#[derive(Debug)]
pub enum AppError {
    Unauthorized,
    BadRequest(&'static str),
    PayloadTooLarge,
    NotFound,
    Internal(String),
}

impl AppError {
    pub fn io(err: std::io::Error) -> Self {
        Self::Internal(err.to_string())
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let (status, msg) = match &self {
            AppError::Unauthorized => (StatusCode::UNAUTHORIZED, "unauthorized"),
            AppError::BadRequest(m) => (StatusCode::BAD_REQUEST, *m),
            AppError::PayloadTooLarge => (StatusCode::PAYLOAD_TOO_LARGE, "payload too large"),
            AppError::NotFound => (StatusCode::NOT_FOUND, "not found"),
            AppError::Internal(e) => {
                tracing::error!("internal error: {e}");
                (StatusCode::INTERNAL_SERVER_ERROR, "internal error")
            }
        };
        (
            status,
            [(
                axum::http::header::CONTENT_TYPE,
                "text/plain; charset=utf-8",
            )],
            msg,
        )
            .into_response()
    }
}

#[cfg(test)]
mod tests;
