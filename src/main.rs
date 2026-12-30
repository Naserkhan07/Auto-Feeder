mod config;
mod core;
mod deploy;
mod github;
mod orchestrator;
mod roles;
mod state;

use axum::{
    extract::{Request, State},
    http::{header::AUTHORIZATION, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use config::AppConfig;
use orchestrator::{Orchestrator, TriggerOptions};
use serde::Deserialize;
use serde_json::json;
use state::Track;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::sleep;
use tracing::{info, warn};

struct AppState {
    config: AppConfig,
    orchestrator: Orchestrator,
}

#[derive(Debug, Default, Deserialize)]
struct TriggerBody {
    track: Option<Track>,
    resume_run_id: Option<String>,
    #[serde(default)]
    resume_latest: bool,
}

async fn auth_middleware(
    State(state): State<Arc<AppState>>,
    req: Request,
    next: Next,
) -> Response {
    let expected = format!("Bearer {}", state.config.agent_secret);
    let provided = req
        .headers()
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");

    if provided != expected {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "Unauthorized" })),
        )
            .into_response();
    }
    next.run(req).await
}

async fn health(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    Json(json!({
        "status": "ok",
        "service": "multi-agent-factory",
        "running": state.orchestrator.is_running()
    }))
}

async fn status(State(state): State<Arc<AppState>>) -> Response {
    match state.orchestrator.github().load_checkpoint(None).await {
        Some(checkpoint) => Json(json!({
            "running": state.orchestrator.is_running(),
            "latest": checkpoint
        }))
        .into_response(),
        None => Json(json!({
            "running": state.orchestrator.is_running(),
            "latest": null
        }))
        .into_response(),
    }
}

async fn trigger(
    State(state): State<Arc<AppState>>,
    body: Option<Json<TriggerBody>>,
) -> Response {
    if !state.orchestrator.try_acquire_run() {
        return (
            StatusCode::CONFLICT,
            Json(json!({
                "status": "already_running",
                "message": "A build pipeline is already active."
            })),
        )
            .into_response();
    }

    let payload = body.map(|b| b.0).unwrap_or_default();
    let opts = TriggerOptions {
        track: payload.track,
        resume_run_id: payload.resume_run_id,
        resume_latest: payload.resume_latest,
    };

    let bg_state = state.clone();
    tokio::spawn(async move {
        if let Err(err) = bg_state.orchestrator.run_pipeline(opts).await {
            warn!(error = %err, "Background factory pipeline finished with error");
        }
    });

    (
        StatusCode::ACCEPTED,
        Json(json!({
            "status": "accepted",
            "message": "Autonomous factory pipeline started in background."
        })),
    )
        .into_response()
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info".into()),
        )
        .init();

    let config = AppConfig::from_env().expect("Configuration error");
    let port = config.port;
    let self_url = config.self_url.clone();

    let state = Arc::new(AppState {
        orchestrator: Orchestrator::new(config.clone()),
        config,
    });

    // Keep Render free-tier awake ONLY while an active build/CI poll is in flight
    if let Some(url) = self_url {
        let keepalive_state = state.clone();
        tokio::spawn(async move {
            let client = reqwest::Client::new();
            loop {
                sleep(Duration::from_secs(240)).await;
                if keepalive_state.orchestrator.is_running() {
                    let _ = client.get(format!("{url}/health")).send().await;
                }
            }
        });
    }

    let protected = Router::new()
        .route("/trigger", post(trigger))
        .route("/status", get(status))
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            auth_middleware,
        ));

    let app = Router::new()
        .route("/health", get(health))
        .merge(protected)
        .with_state(state);

    let addr = format!("0.0.0.0:{port}");
    info!("multi-agent-factory listening on http://{addr}");
    let listener = tokio::net::TcpListener::bind(&addr)
        .await
        .expect("Failed to bind TCP listener");
    axum::serve(listener, app).await.unwrap();
}