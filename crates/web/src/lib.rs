//! Web UI server. Static files are embedded in the binary. LAN/VPN only: bind to the
//! configured addresses. Password login with a session cookie.

mod auth;

use std::net::SocketAddr;
use std::sync::Arc;

use axum::extract::State;
use axum::http::{header, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};

pub use auth::Auth;

/// Supplies the JSON for `/api/status`. Called off the audio thread.
pub trait StatusSource: Send + Sync + 'static {
    fn status(&self) -> serde_json::Value;
}

#[derive(Clone, Debug)]
pub struct WebConfig {
    pub bind: Vec<SocketAddr>,
    pub password: String,
}

#[derive(Clone)]
pub struct AppState {
    pub auth: Arc<Auth>,
    pub status: Arc<dyn StatusSource>,
}

macro_rules! asset {
    ($path:literal, $mime:literal) => {
        get(|| async {
            (
                [(header::CONTENT_TYPE, $mime)],
                include_str!(concat!("../../../web/", $path)),
            )
        })
    };
}

pub fn router(state: AppState) -> Router {
    let api = Router::new()
        .route("/api/status", get(status))
        .route("/api/logout", post(auth::logout))
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            auth::require_session,
        ));
    Router::new()
        .route("/", asset!("index.html", "text/html; charset=utf-8"))
        .route(
            "/app.js",
            asset!("app.js", "text/javascript; charset=utf-8"),
        )
        .route("/style.css", asset!("style.css", "text/css; charset=utf-8"))
        .route("/sw.js", asset!("sw.js", "text/javascript; charset=utf-8"))
        .route(
            "/manifest.webmanifest",
            asset!("manifest.webmanifest", "application/manifest+json"),
        )
        .route("/icon.svg", asset!("icon.svg", "image/svg+xml"))
        .route("/api/login", post(auth::login))
        .merge(api)
        .layer(middleware::from_fn(security_headers))
        .with_state(state)
}

async fn status(State(s): State<AppState>) -> Json<serde_json::Value> {
    Json(s.status.status())
}

async fn security_headers(req: axum::extract::Request, next: Next) -> Response {
    let mut res = next.run(req).await;
    let h = res.headers_mut();
    h.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    h.insert("x-frame-options", HeaderValue::from_static("DENY"));
    h.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    h.insert(
        "content-security-policy",
        HeaderValue::from_static(
            "default-src 'self'; img-src 'self' data:; frame-ancestors 'none'",
        ),
    );
    res
}

/// Serves until `shutdown` resolves. Fails if no address can be bound or the password is unset.
pub async fn serve(
    cfg: WebConfig,
    status: Arc<dyn StatusSource>,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> anyhow::Result<()> {
    let auth = Arc::new(Auth::new(&cfg.password)?);
    let app = router(AppState { auth, status }).into_make_service_with_connect_info::<SocketAddr>();
    let (tx, _) = tokio::sync::broadcast::channel::<()>(1);
    let mut tasks = Vec::new();
    for addr in &cfg.bind {
        let l = tokio::net::TcpListener::bind(addr)
            .await
            .map_err(|e| anyhow::anyhow!("web bind {addr}: {e}"))?;
        log::info!("web UI on http://{addr}");
        let mut rx = tx.subscribe();
        let app = app.clone();
        tasks.push(tokio::spawn(async move {
            axum::serve(l, app)
                .with_graceful_shutdown(async move {
                    let _ = rx.recv().await;
                })
                .await
        }));
    }
    anyhow::ensure!(!tasks.is_empty(), "web.bind is empty");
    shutdown.await;
    let _ = tx.send(());
    for t in tasks {
        t.await??;
    }
    Ok(())
}

/// Unauthorized JSON response.
pub(crate) fn unauthorized() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        Json(serde_json::json!({ "error": "login required" })),
    )
        .into_response()
}

#[cfg(test)]
mod tests;
