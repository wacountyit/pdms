// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 PDMS contributors
//! The worker's status port: `/healthz` for its container health check, and
//! `/metrics`, so the jobs' metrics reach Prometheus when the worker runs as
//! its own process (D-120). Without it, those metrics were recorded nowhere.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use metrics_exporter_prometheus::PrometheusHandle;
use pdms_core::jobs::WorkerStatus;
use tokio::sync::watch;

#[derive(Clone)]
struct Status {
    worker: Arc<WorkerStatus>,
    stale: Duration,
    metrics: Option<PrometheusHandle>,
}

/// How long the claim loop may go without a round before the worker counts as
/// stuck: ten poll intervals, and at least a minute.
pub fn stale_after(poll: Duration) -> Duration {
    (poll * 10).max(Duration::from_secs(60))
}

pub async fn serve(
    bind: SocketAddr,
    worker: Arc<WorkerStatus>,
    stale: Duration,
    metrics: Option<PrometheusHandle>,
    mut shutdown: watch::Receiver<bool>,
) -> anyhow::Result<()> {
    let app = Router::new()
        .route("/healthz", get(healthz))
        .route("/metrics", get(metrics_page))
        .with_state(Status {
            worker,
            stale,
            metrics,
        });
    let listener = tokio::net::TcpListener::bind(bind).await?;
    tracing::info!(%bind, "worker status port listening");
    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            let _ = shutdown.wait_for(|stop| *stop).await;
        })
        .await?;
    Ok(())
}

async fn healthz(State(s): State<Status>) -> Response {
    if s.worker.healthy(chrono::Utc::now(), s.stale) {
        (StatusCode::OK, "ok").into_response()
    } else {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "the worker's job loop has stopped",
        )
            .into_response()
    }
}

async fn metrics_page(State(s): State<Status>) -> Response {
    match &s.metrics {
        Some(h) => (
            [(header::CONTENT_TYPE, "text/plain; version=0.0.4")],
            h.render(),
        )
            .into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_is_ten_polls_and_at_least_a_minute() {
        assert_eq!(stale_after(Duration::from_secs(1)), Duration::from_secs(60));
        assert_eq!(
            stale_after(Duration::from_secs(30)),
            Duration::from_secs(300)
        );
    }
}
