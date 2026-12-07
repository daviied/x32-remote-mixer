//! Password login, session cookies and login throttling.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::extract::{ConnectInfo, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;

use crate::AppState;

const COOKIE: &str = "x32rm_session";
const SESSION_TTL: Duration = Duration::from_secs(12 * 3600);
const MAX_FAILS: u32 = 5;
const LOCKOUT: Duration = Duration::from_secs(15 * 60);
const MAX_SESSIONS: usize = 64;

pub struct Auth {
    password: String,
    sessions: Mutex<HashMap<String, Instant>>,
    fails: Mutex<HashMap<IpAddr, (u32, Instant)>>,
}

impl Auth {
    pub fn new(password: &str) -> anyhow::Result<Self> {
        anyhow::ensure!(
            !password.is_empty() && password != "change-me",
            "web password is not set: set X32RM_WEB_PASSWORD or web.password"
        );
        anyhow::ensure!(
            password.len() >= 8,
            "web password must have at least 8 characters"
        );
        Ok(Self {
            password: password.into(),
            sessions: Mutex::default(),
            fails: Mutex::default(),
        })
    }

    fn check_password(&self, given: &str) -> bool {
        // Constant time for equal lengths.
        let (a, b) = (self.password.as_bytes(), given.as_bytes());
        a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
    }

    fn locked(&self, ip: IpAddr) -> bool {
        let mut f = self.fails.lock().unwrap();
        match f.get(&ip) {
            Some(&(n, t)) if t.elapsed() >= LOCKOUT => {
                let _ = n;
                f.remove(&ip);
                false
            }
            Some(&(n, _)) => n >= MAX_FAILS,
            None => false,
        }
    }

    fn fail(&self, ip: IpAddr) {
        let mut f = self.fails.lock().unwrap();
        let e = f.entry(ip).or_insert((0, Instant::now()));
        e.0 += 1;
        e.1 = Instant::now();
    }

    fn new_session(&self) -> String {
        let mut b = [0u8; 32];
        getrandom::getrandom(&mut b).expect("OS random source");
        let token: String = b.iter().map(|x| format!("{x:02x}")).collect();
        let mut s = self.sessions.lock().unwrap();
        s.retain(|_, t| t.elapsed() < SESSION_TTL);
        if s.len() >= MAX_SESSIONS {
            if let Some(oldest) = s.iter().min_by_key(|(_, t)| **t).map(|(k, _)| k.clone()) {
                s.remove(&oldest);
            }
        }
        s.insert(token.clone(), Instant::now());
        token
    }

    pub fn valid(&self, token: &str) -> bool {
        let s = self.sessions.lock().unwrap();
        s.get(token).is_some_and(|t| t.elapsed() < SESSION_TTL)
    }

    fn end(&self, token: &str) {
        self.sessions.lock().unwrap().remove(token);
    }
}

fn session_token(h: &HeaderMap) -> Option<String> {
    h.get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|kv| kv.trim().split_once('='))
        .find(|(k, _)| *k == COOKIE)
        .map(|(_, v)| v.to_string())
}

pub async fn require_session(State(s): State<AppState>, req: Request, next: Next) -> Response {
    match session_token(req.headers()) {
        Some(t) if s.auth.valid(&t) => next.run(req).await,
        _ => crate::unauthorized(),
    }
}

#[derive(Deserialize)]
pub struct Login {
    password: String,
}

pub async fn login(
    State(s): State<AppState>,
    peer: Option<ConnectInfo<SocketAddr>>,
    headers: HeaderMap,
    Json(body): Json<Login>,
) -> Response {
    let ip = peer
        .map(|c| c.0.ip())
        .unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
    if s.auth.locked(ip) {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            Json(serde_json::json!({ "error": "too many attempts, wait 15 min" })),
        )
            .into_response();
    }
    if !s.auth.check_password(&body.password) {
        s.auth.fail(ip);
        log::warn!("web login failed from {ip}");
        tokio::time::sleep(Duration::from_millis(500)).await;
        return (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({ "error": "wrong password" })),
        )
            .into_response();
    }
    s.auth.fails.lock().unwrap().remove(&ip);
    let token = s.auth.new_session();
    let https = headers
        .get("x-forwarded-proto")
        .is_some_and(|v| v.as_bytes() == b"https");
    let cookie = format!(
        "{COOKIE}={token}; HttpOnly; SameSite=Strict; Path=/; Max-Age={}{}",
        SESSION_TTL.as_secs(),
        if https { "; Secure" } else { "" }
    );
    let mut res = Json(serde_json::json!({ "ok": true })).into_response();
    res.headers_mut()
        .insert(header::SET_COOKIE, HeaderValue::from_str(&cookie).unwrap());
    res
}

pub async fn logout(State(s): State<AppState>, headers: HeaderMap) -> Response {
    if let Some(t) = session_token(&headers) {
        s.auth.end(&t);
    }
    let mut res = Json(serde_json::json!({ "ok": true })).into_response();
    res.headers_mut().insert(
        header::SET_COOKIE,
        HeaderValue::from_static("x32rm_session=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0"),
    );
    res
}
