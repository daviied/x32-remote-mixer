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
                .header(crate::CSRF_HEADER, "1")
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

async fn session_cookie(app: &axum::Router) -> String {
    let r = app
        .clone()
        .oneshot(login_req("test-password"))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let c = r
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap();
    c.split(';').next().unwrap().to_string()
}

#[tokio::test]
async fn mutating_calls_need_the_csrf_header() {
    let app = app();
    let cookie = session_cookie(&app).await;
    let req = |h: bool| {
        let mut b = Request::post("/api/restart").header(header::COOKIE, &cookie);
        if h {
            b = b.header(crate::CSRF_HEADER, "1");
        }
        b.body(Body::empty()).unwrap()
    };
    assert_eq!(
        app.clone().oneshot(req(false)).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    // With the header it reaches the backend (which has no restart: 400).
    assert_eq!(
        app.clone().oneshot(req(true)).await.unwrap().status(),
        StatusCode::BAD_REQUEST
    );
    // GET needs no header; config is "not available" in this fixture.
    let r = app
        .clone()
        .oneshot(
            Request::get("/api/config")
                .header(header::COOKIE, &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::NOT_FOUND);
    let r = app
        .clone()
        .oneshot(
            Request::get("/api/logs")
                .header(header::COOKIE, &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let b = r.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(&b[..], br#"{"lines":[]}"#);
    // Without a session: 401 before the CSRF check.
    let r = app
        .clone()
        .oneshot(Request::post("/api/restart").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn scene_routes_check_their_input() {
    let app = app();
    let cookie = session_cookie(&app).await;
    let post = |uri: &str| {
        Request::post(uri)
            .header(header::COOKIE, &cookie)
            .header(crate::CSRF_HEADER, "1")
            .body(Body::empty())
            .unwrap()
    };
    assert_eq!(
        app.clone()
            .oneshot(post("/api/scenes/100/load"))
            .await
            .unwrap()
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        app.clone()
            .oneshot(post("/api/scenes/3/explode"))
            .await
            .unwrap()
            .status(),
        StatusCode::BAD_REQUEST
    );
}
