//! Web API backend: config read/save/apply, scenes, logs, restart.

use std::path::PathBuf;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex};

use model::scene::Library;
use model::{Origin, Shared};
use serde_json::{json, Value};

use crate::config::{Config, ENV_LINK_PSK, ENV_WEB_PASSWORD};
use crate::logring::LogRing;

/// Settings that apply at once. Everything else applies at the next start.
pub const LIVE: &[&str] = &["media.bandwidth"];
/// Settings that need a confirmation before the restart (audio stops, role changes).
pub const CONFIRM: &[&str] = &["role", "audio.sample_rate"];

pub struct Api {
    pub path: PathBuf,
    /// The config this process runs with (env secrets applied).
    pub running: Config,
    /// The last saved config (env secrets applied).
    pub saved: Mutex<Config>,
    pub logs: Arc<LogRing>,
    pub scenes: Option<(Arc<Library>, Shared)>,
    pub media_ctl: Option<Arc<proto::MediaCtl>>,
}

fn redact(c: &Config) -> Value {
    let mut v = serde_json::to_value(c).unwrap_or(Value::Null);
    for (sec, key) in [("link", "psk"), ("web", "password")] {
        if let Some(x) = v.get_mut(sec).and_then(|s| s.get_mut(key)) {
            let set = x.as_str().is_some_and(|s| !s.is_empty());
            *x = Value::String(if set {
                web::SECRET_SET.into()
            } else {
                String::new()
            });
        }
    }
    v
}

/// Leaf paths ("audio.sample_rate") whose values differ.
pub fn diff(a: &Value, b: &Value, prefix: &str, out: &mut Vec<String>) {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            let mut keys: Vec<&String> = x.keys().chain(y.keys()).collect();
            keys.sort();
            keys.dedup();
            for k in keys {
                let p = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}.{k}")
                };
                diff(
                    x.get(k).unwrap_or(&Value::Null),
                    y.get(k).unwrap_or(&Value::Null),
                    &p,
                    out,
                );
            }
        }
        _ if a != b => out.push(prefix.to_string()),
        _ => {}
    }
}

impl Api {
    pub fn pending_restart(&self) -> Vec<String> {
        let mut d = Vec::new();
        diff(
            &serde_json::to_value(&self.running).unwrap(),
            &serde_json::to_value(&*self.saved.lock().unwrap()).unwrap(),
            "",
            &mut d,
        );
        d.retain(|p| !LIVE.contains(&p.as_str()));
        d
    }

    pub fn config(&self) -> Value {
        json!({
            "config": redact(&self.saved.lock().unwrap()),
            "path": self.path.display().to_string(),
            "pending_restart": self.pending_restart(),
            "live": LIVE,
            "confirm": CONFIRM,
            "env": {
                "link.psk": std::env::var_os(ENV_LINK_PSK).is_some(),
                "web.password": std::env::var_os(ENV_WEB_PASSWORD).is_some(),
            },
        })
    }

    pub fn set_config(&self, v: Value) -> Result<Value, String> {
        let mut new: Config = serde_json::from_value(v).map_err(|e| format!("config: {e}"))?;
        // Secrets: the placeholder keeps the stored value. Stored = the file, not the env.
        let file = std::fs::read_to_string(&self.path)
            .ok()
            .and_then(|t| toml::from_str::<Config>(&t).ok())
            .unwrap_or_default();
        let saved = self.saved.lock().unwrap().clone();
        // A secret from the environment never goes into the file.
        let keep = |env: &str, file_v: &str, saved_v: &str| {
            if std::env::var_os(env).is_some() {
                file_v.to_string()
            } else {
                saved_v.to_string()
            }
        };
        if new.link.psk == web::SECRET_SET {
            new.link.psk = keep(ENV_LINK_PSK, &file.link.psk, &saved.link.psk);
        }
        if new.web.password == web::SECRET_SET {
            new.web.password = keep(ENV_WEB_PASSWORD, &file.web.password, &saved.web.password);
        }
        let mut eff = new.clone();
        eff.apply_env();
        eff.validate().map_err(|e| format!("{e:#}"))?;
        web::Auth::new(&eff.web.password).map_err(|e| format!("{e:#}"))?;
        let text = format!(
            "# x32rm config, saved from the web UI. Secrets: prefer {ENV_LINK_PSK} and {ENV_WEB_PASSWORD}.\n\n{}",
            toml::to_string_pretty(&new).map_err(|e| e.to_string())?
        );
        if let Some(d) = self.path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
        }
        let tmp = self.path.with_extension("toml.new");
        std::fs::write(&tmp, text).map_err(|e| format!("{}: {e}", tmp.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
        }
        std::fs::rename(&tmp, &self.path).map_err(|e| format!("{}: {e}", self.path.display()))?;
        // Live settings.
        let mut applied = Vec::new();
        let old = self.saved.lock().unwrap().clone();
        if eff.media.bandwidth != old.media.bandwidth {
            if let Some(c) = &self.media_ctl {
                c.selection.store(eff.media.bandwidth.code(), Relaxed);
                applied.push("media.bandwidth".to_string());
            }
        }
        *self.saved.lock().unwrap() = eff;
        let restart = self.pending_restart();
        log::info!(
            "config saved to {} (applied: {applied:?}; at restart: {restart:?})",
            self.path.display()
        );
        Ok(json!({ "applied": applied, "restart": restart }))
    }

    pub fn scenes(&self) -> Option<Value> {
        let (lib, m) = self.scenes.as_ref()?;
        let g = m.lock().unwrap();
        let t = g.tree();
        let get = |p: String| {
            t.param(&p)
                .map(|id| g.get(id).as_str().to_string())
                .unwrap_or_default()
        };
        let list: Vec<Value> = (0..100)
            .map(|n| {
                json!({
                    "n": n,
                    "name": get(format!("/-show/showfile/scene/{n:03}/name")),
                    "note": get(format!("/-show/showfile/scene/{n:03}/notes")),
                    "used": lib.path(n).exists(),
                })
            })
            .collect();
        Some(Value::Array(list))
    }

    pub fn scene_cmd(&self, cmd: &str, n: usize, name: &str, note: &str) -> Result<(), String> {
        let (lib, m) = self.scenes.as_ref().ok_or("scenes: site role only")?;
        let mut g = m.lock().unwrap();
        let r = match cmd {
            "load" => lib.load(n, &mut g, Origin::Web).map(|_| ()),
            "save" => lib.save(n, &mut g, name, note),
            "delete" => lib.delete(n, &mut g),
            _ => return Err("unknown command".into()),
        };
        r.map_err(|e| format!("{e:#}"))
    }

    pub fn scene_file(&self, n: usize) -> Option<Vec<u8>> {
        let (lib, _) = self.scenes.as_ref()?;
        std::fs::read(lib.path(n)).ok()
    }

    pub fn scene_import(&self, n: usize, b: &[u8]) -> Result<(), String> {
        let (lib, m) = self.scenes.as_ref().ok_or("scenes: site role only")?;
        lib.import(n, b, &mut m.lock().unwrap())
            .map(|_| ())
            .map_err(|e| format!("{e:#}"))
    }

    pub fn restart(&self) -> Result<(), String> {
        log::warn!("restart requested from the web UI");
        std::thread::spawn(|| {
            std::thread::sleep(std::time::Duration::from_millis(500));
            // Non-zero: systemd (Restart=on-failure) starts the service again.
            std::process::exit(75);
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn api(dir: &std::path::Path) -> Api {
        let mut c = Config::default();
        c.web.password = "a-good-password-1".into();
        Api {
            path: dir.join("config.toml"),
            running: c.clone(),
            saved: Mutex::new(c),
            logs: Arc::default(),
            scenes: None,
            media_ctl: Some(Arc::default()),
        }
    }

    #[test]
    fn config_hides_secrets_and_saves_with_restart_list() {
        let d = tempfile::tempdir().unwrap();
        let a = api(d.path());
        let v = a.config();
        assert_eq!(v["config"]["web"]["password"], web::SECRET_SET);
        assert_eq!(v["config"]["link"]["psk"], "");
        // Change a live and a restart setting; keep the password placeholder.
        let mut c = v["config"].clone();
        c["media"]["bandwidth"] = json!("low");
        c["audio"]["sample_rate"] = json!(96000);
        let r = a.set_config(c).unwrap();
        assert_eq!(r["applied"], json!(["media.bandwidth"]));
        assert_eq!(r["restart"], json!(["audio.sample_rate"]));
        assert_eq!(a.media_ctl.as_ref().unwrap().selection.load(Relaxed), 0);
        let text = std::fs::read_to_string(d.path().join("config.toml")).unwrap();
        assert!(text.contains("sample_rate = 96000"));
        // The placeholder keeps the password.
        assert!(text.contains("password = \"a-good-password-1\""));
    }

    #[test]
    fn bad_config_is_refused_and_not_saved() {
        let d = tempfile::tempdir().unwrap();
        let a = api(d.path());
        let mut c = a.config()["config"].clone();
        c["audio"]["sample_rate"] = json!(12345);
        assert!(a.set_config(c).unwrap_err().contains("sample_rate"));
        assert!(!d.path().join("config.toml").exists());
        let mut c = a.config()["config"].clone();
        c["bogus"] = json!(1);
        assert!(a.set_config(c).is_err());
    }

    #[test]
    fn diff_lists_leaves() {
        let mut d = Vec::new();
        diff(
            &json!({"a": {"b": 1, "c": [1]}, "x": 1}),
            &json!({"a": {"b": 2, "c": [1]}, "x": 1, "y": 0}),
            "",
            &mut d,
        );
        assert_eq!(d, vec!["a.b", "y"]);
    }
}
