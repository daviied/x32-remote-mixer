use std::sync::Arc;

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use http_body_util::BodyExt;
use tower::ServiceExt;

use crate::{router, AppState, Auth, StatusSource};

struct Fixed;
impl StatusSource for Fixed {
    fn status(&self) -> serde_json::Value {
        serde_json::json!({ "role": "site" })
    }
}

fn app() -> axum::Router {
    router(AppState {
        auth: Arc::new(Auth::new("test-password").unwrap()),
        status: Arc::new(Fixed),
    })
}

fn login_req(pw: &str) -> Request<Body> {
    Request::post("/api/login")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            serde_json::json!({ "password": pw }).to_string(),
        ))
        .unwrap()
}

#[test]
fn rejects_weak_passwords() {
    assert!(Auth::new("").is_err());
    assert!(Auth::new("change-me").is_err());
    assert!(Auth::new("short").is_err());
}

#[tokio::test]
async fn status_needs_login() {
    let app = app();
    let r = app
        .clone()
        .oneshot(Request::get("/api/status").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);

    let r = app
        .clone()
        .oneshot(login_req("wrong-password"))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);

    let r = app
        .clone()
        .oneshot(login_req("test-password"))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let cookie = r.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    assert!(cookie.starts_with("x32rm_session="));

    let r = app
        .clone()
        .oneshot(
            Request::get("/api/status")
                .header(header::COOKIE, &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let body = r.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(&body[..], br#"{"role":"site"}"#);

    let r = app
        .clone()
        .oneshot(
            Request::post("/api/logout")
                .header(header::COOKIE, &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let r = app
        .oneshot(
            Request::get("/api/status")
                .header(header::COOKIE, &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn lockout_after_failures() {
    let app = app();
    for _ in 0..5 {
        let r = app.clone().oneshot(login_req("nope-nope")).await.unwrap();
        assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
    }
    let r = app.oneshot(login_req("test-password")).await.unwrap();
    assert_eq!(r.status(), StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn static_files_and_headers() {
    for (path, mime) in [
        ("/", "text/html"),
        ("/manifest.webmanifest", "application/manifest+json"),
        ("/sw.js", "text/javascript"),
    ] {
        let r = app()
            .oneshot(Request::get(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK, "{path}");
        assert!(r.headers()[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with(mime));
        assert_eq!(r.headers()["x-frame-options"], "DENY");
    }
}
