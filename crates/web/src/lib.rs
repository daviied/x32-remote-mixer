//! Web UI server. Static files are embedded in the binary. LAN/VPN only: bind to the
//! configured addresses. Password login with a session cookie.

mod auth;

use std::net::SocketAddr;
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};

pub use auth::Auth;

/// The application behind the API. Called off the audio thread. Only `status` is required;
/// the rest answer "not available" by default.
pub trait StatusSource: Send + Sync + 'static {
    fn status(&self) -> serde_json::Value;

    /// Current config, secrets replaced by `SECRET_SET` (or "" when unset).
    fn config(&self) -> Option<serde_json::Value> {
        None
    }

    /// Validates, saves and applies a config. Ok: `{ "applied": [..], "restart": [..] }`.
    fn set_config(&self, _v: serde_json::Value) -> Result<serde_json::Value, String> {
        Err("config changes are not available".into())
    }

    /// Scene slots: `[{ "n", "name", "note", "used" }]`.
    fn scenes(&self) -> Option<serde_json::Value> {
        None
    }

    /// `load`, `save` (with name, note) or `delete` slot `n`.
    fn scene_cmd(&self, _cmd: &str, _n: usize, _name: &str, _note: &str) -> Result<(), String> {
        Err("scenes are not available".into())
    }

    /// The `.scn` file of slot `n`.
    fn scene_file(&self, _n: usize) -> Option<Vec<u8>> {
        None
    }

    fn scene_import(&self, _n: usize, _bytes: &[u8]) -> Result<(), String> {
        Err("scenes are not available".into())
    }

    /// Recent log lines, oldest first.
    fn logs(&self) -> Vec<String> {
        Vec::new()
    }

    /// Restart the service (the process exits; systemd starts it again).
    fn restart(&self) -> Result<(), String> {
        Err("restart is not available".into())
    }
}

/// Placeholder for a secret that is set (never sent to the browser).
pub const SECRET_SET: &str = "********";

/// Mutating API calls must carry this header. A cross-site form cannot set it, and a
/// cross-site script cannot send it without a CORS preflight, which this server never allows.
pub const CSRF_HEADER: &str = "x-x32rm";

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
                [
                    (header::CONTENT_TYPE, $mime),
                    (header::CACHE_CONTROL, "no-cache"),
                ],
                include_str!(concat!("../../../web/", $path)),
            )
        })
    };
}

pub fn router(state: AppState) -> Router {
    let api = Router::new()
        .route("/api/status", get(status))
        .route("/api/config", get(get_config).put(put_config))
        .route("/api/scenes", get(get_scenes))
        .route("/api/scenes/:n/:cmd", post(post_scene))
        .route(
            "/api/scenes/:n/file",
            get(get_scene_file).put(put_scene_file),
        )
        .route("/api/logs", get(get_logs))
        .route("/api/restart", post(post_restart))
        .route("/api/logout", post(auth::logout))
        .route_layer(middleware::from_fn(csrf_check))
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

fn bad(msg: impl Into<String>) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(serde_json::json!({ "error": msg.into() })),
    )
        .into_response()
}

fn not_found() -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(serde_json::json!({ "error": "not available" })),
    )
        .into_response()
}

async fn csrf_check(req: axum::extract::Request, next: Next) -> Response {
    let m = req.method();
    if m != axum::http::Method::GET
        && m != axum::http::Method::HEAD
        && !req.headers().contains_key(CSRF_HEADER)
    {
        return (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({ "error": "missing x-x32rm header" })),
        )
            .into_response();
    }
    next.run(req).await
}

async fn get_config(State(s): State<AppState>) -> Response {
    match s.status.config() {
        Some(v) => Json(v).into_response(),
        None => not_found(),
    }
}

async fn put_config(State(s): State<AppState>, Json(v): Json<serde_json::Value>) -> Response {
    let st = s.status.clone();
    match tokio::task::spawn_blocking(move || st.set_config(v)).await {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(e)) => bad(e),
        Err(e) => bad(e.to_string()),
    }
}

async fn get_scenes(State(s): State<AppState>) -> Response {
    match s.status.scenes() {
        Some(v) => Json(v).into_response(),
        None => not_found(),
    }
}

#[derive(serde::Deserialize, Default)]
struct SceneBody {
    #[serde(default)]
    name: String,
    #[serde(default)]
    note: String,
}

async fn post_scene(
    State(s): State<AppState>,
    Path((n, cmd)): Path<(usize, String)>,
    body: Option<Json<SceneBody>>,
) -> Response {
    if n > 99 || !matches!(cmd.as_str(), "load" | "save" | "delete") {
        return bad("scene slot 0..=99; command load, save or delete");
    }
    let b = body.map(|b| b.0).unwrap_or_default();
    match s.status.scene_cmd(&cmd, n, &b.name, &b.note) {
        Ok(()) => Json(serde_json::json!({ "ok": true })).into_response(),
        Err(e) => bad(e),
    }
}

async fn get_scene_file(State(s): State<AppState>, Path(n): Path<usize>) -> Response {
    match s.status.scene_file(n) {
        Some(b) => (
            [
                (header::CONTENT_TYPE, "application/octet-stream".to_string()),
                (
                    header::CONTENT_DISPOSITION,
                    format!("attachment; filename=\"scene{n:03}.scn\""),
                ),
            ],
            b,
        )
            .into_response(),
        None => not_found(),
    }
}

async fn put_scene_file(
    State(s): State<AppState>,
    Path(n): Path<usize>,
    body: axum::body::Bytes,
) -> Response {
    if n > 99 {
        return bad("scene slot 0..=99");
    }
    match s.status.scene_import(n, &body) {
        Ok(()) => Json(serde_json::json!({ "ok": true })).into_response(),
        Err(e) => bad(e),
    }
}

async fn get_logs(State(s): State<AppState>) -> Json<serde_json::Value> {
    Json(serde_json::json!({ "lines": s.status.logs() }))
}

async fn post_restart(State(s): State<AppState>) -> Response {
    match s.status.restart() {
        Ok(()) => (
            StatusCode::ACCEPTED,
            Json(serde_json::json!({ "ok": true })),
        )
            .into_response(),
        Err(e) => bad(e),
    }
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
