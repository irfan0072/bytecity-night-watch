//! HTTP layer: GET /health and POST /decide. Every body is parsed as JSON whatever its Content-Type.

use crate::session::manager::{now_ms, Manager};
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

fn reply(status: u16, body: Value) -> Response {
    (StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR), Json(body)).into_response()
}

async fn health() -> Response {
    reply(200, json!({ "status": "ok" }))
}

async fn decide(State(m): State<Arc<Manager>>, body: Bytes) -> Response {
    let parsed: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => return reply(400, json!({ "error": "MALFORMED_JSON" })),
    };
    let r = m.decide(parsed).await;
    reply(r.status, r.body)
}

pub fn router(manager: Arc<Manager>) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/decide", post(decide))
        .layer(DefaultBodyLimit::max(5 * 1024 * 1024))
        .with_state(manager)
}

/// Background tasks: batched snapshot flush and the cleanup sweep.
pub fn spawn_background(manager: Arc<Manager>, flush_every: Duration) {
    let m = manager.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(flush_every);
        loop {
            tick.tick().await;
            let m2 = m.clone();
            let _ = tokio::task::spawn_blocking(move || m2.flush()).await;
        }
    });
    let every = manager.cleanup.sweep_interval_ms;
    if every > 0 {
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_millis(every));
            tick.tick().await;
            loop {
                tick.tick().await;
                let m2 = manager.clone();
                let _ = tokio::task::spawn_blocking(move || m2.sweep(now_ms())).await;
            }
        });
    }
}
