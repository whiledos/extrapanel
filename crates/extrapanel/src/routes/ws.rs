//! Live updates: metrics every couple of seconds and job events as they
//! happen, over one WebSocket per browser tab.
//!
//! Frames are JSON text: `{"type":"hello"}`, `{"type":"metrics", ...}`, the
//! job events from `xp_jobs::JobEvent` (`type` = `job`/`step`/`log`) and
//! `{"type":"resync"}` when the client fell behind and should refetch.

use axum::extract::State;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::json;
use tokio::sync::broadcast::error::RecvError;
use xp_auth::{Level, Section};

use crate::error::ApiError;
use crate::session::{Authed, same_origin};
use crate::state::AppState;

pub async fn handler(State(state): State<AppState>, auth: Authed, headers: HeaderMap, ws: WebSocketUpgrade) -> Response {
    if !same_origin(&headers) {
        return ApiError::new(StatusCode::FORBIDDEN, "forbidden", "cross-origin WebSocket refused").into_response();
    }
    let metrics = auth.0.role.can(Section::Dashboard, Level::Read);
    let jobs = auth.0.role.can(Section::Jobs, Level::Read);
    ws.on_upgrade(move |socket| run(socket, state, metrics, jobs))
}

async fn run(mut socket: WebSocket, state: AppState, want_metrics: bool, want_jobs: bool) {
    let mut metrics_rx = state.metrics.subscribe();
    let mut jobs_rx = state.jobs.subscribe();

    if send(&mut socket, json!({ "type": "hello", "version": xp_core::VERSION })).await.is_err() {
        return;
    }
    // first paint without waiting for the next sample
    if want_metrics && send(&mut socket, metrics_frame(&state.metrics.latest())).await.is_err() {
        return;
    }

    loop {
        let frame = tokio::select! {
            m = metrics_rx.recv(), if want_metrics => match m {
                Ok(m) => Some(metrics_frame(&m)),
                Err(RecvError::Lagged(_)) => None,
                Err(RecvError::Closed) => return,
            },
            e = jobs_rx.recv(), if want_jobs => match e {
                Ok(event) => serde_json::to_value(&event).ok(),
                Err(RecvError::Lagged(_)) => Some(json!({ "type": "resync" })),
                Err(RecvError::Closed) => return,
            },
            incoming = socket.recv() => match incoming {
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => return,
                Some(Ok(_)) => None, // pings are answered by the library, other frames are ignored
            },
        };
        if let Some(frame) = frame {
            if send(&mut socket, frame).await.is_err() {
                return;
            }
        }
    }
}

fn metrics_frame(m: &crate::metrics::Metrics) -> serde_json::Value {
    let mut v = serde_json::to_value(m).unwrap_or_default();
    if let Some(obj) = v.as_object_mut() {
        obj.insert("type".into(), "metrics".into());
    }
    v
}

async fn send(socket: &mut WebSocket, value: serde_json::Value) -> Result<(), axum::Error> {
    socket.send(Message::Text(value.to_string().into())).await
}
