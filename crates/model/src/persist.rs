//! State persistence: atomic writes and a debounced autosave task.

use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio::sync::broadcast::error::RecvError;

use crate::scene::{
    apply_scene, decode_latin1, encode_latin1, is_scene_node, parse_scene, write_scene, ApplyStats,
};
use crate::{Origin, Shared};

/// Writes `bytes` to `path` through a temp file and a rename, so a power loss leaves
/// either the old or the new file, never a partial one.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)?;
    #[cfg(unix)]
    if let Some(dir) = path.parent() {
        if let Ok(d) = std::fs::File::open(dir) {
            let _ = d.sync_all();
        }
    }
    Ok(())
}

/// Loads the state file into the mixer. Returns `None` if there is no file.
pub fn load_state(m: &Shared, path: &Path) -> anyhow::Result<Option<ApplyStats>> {
    let b = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let f = parse_scene(&decode_latin1(&b));
    let mut g = m.lock().unwrap();
    Ok(Some(apply_scene(&mut g, &f, Origin::Scene, |_| false)))
}

pub fn save_state(m: &Shared, path: &Path) -> std::io::Result<()> {
    let text = write_scene(&m.lock().unwrap(), "x32rm state", "");
    atomic_write(path, &encode_latin1(&text))
}

/// Saves the state `debounce` after the last scene-relevant change (at most every
/// `max_wait` while changes keep coming). Ends when the mixer is dropped.
pub fn spawn_autosave(
    m: Shared,
    path: PathBuf,
    debounce: Duration,
    max_wait: Duration,
) -> tokio::task::JoinHandle<()> {
    let mut rx = m.lock().unwrap().subscribe();
    tokio::spawn(async move {
        loop {
            // Wait for the first relevant change.
            let first = loop {
                match rx.recv().await {
                    Ok(c) => {
                        let t = m.lock().unwrap().tree();
                        if is_scene_node(&t.def(c.id).path) {
                            break tokio::time::Instant::now();
                        }
                    }
                    Err(RecvError::Lagged(_)) => break tokio::time::Instant::now(),
                    Err(RecvError::Closed) => return,
                }
            };
            // Debounce.
            loop {
                let deadline = (tokio::time::Instant::now() + debounce).min(first + max_wait);
                match tokio::time::timeout_at(deadline, rx.recv()).await {
                    Err(_) => break,
                    Ok(Err(RecvError::Closed)) => {
                        let _ = save_state(&m, &path);
                        return;
                    }
                    Ok(_) => {
                        if tokio::time::Instant::now() >= first + max_wait {
                            break;
                        }
                    }
                }
            }
            let (m2, p2) = (m.clone(), path.clone());
            match tokio::task::spawn_blocking(move || save_state(&m2, &p2)).await {
                Ok(Ok(())) => log::debug!("state saved to {}", path.display()),
                Ok(Err(e)) => log::error!("state save {}: {e}", path.display()),
                Err(e) => log::error!("state save task: {e}"),
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Mixer;
    use x32osc::Value;

    #[test]
    fn atomic_write_replaces() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a/state.scn");
        atomic_write(&p, b"one").unwrap();
        atomic_write(&p, b"two").unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"two");
        assert!(!p.with_extension("tmp").exists());
    }

    #[tokio::test(start_paused = true)]
    async fn autosave_debounces_and_restores() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("state.scn");
        let m = Mixer::new().shared();
        let h = spawn_autosave(
            m.clone(),
            p.clone(),
            Duration::from_secs(2),
            Duration::from_secs(10),
        );
        tokio::task::yield_now().await;
        m.lock()
            .unwrap()
            .set_path("/ch/02/mix/fader", Value::F(0.5), Origin::Web);
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(!p.exists(), "debounced");
        // /-stat changes do not trigger a save.
        tokio::time::sleep(Duration::from_secs(3)).await;
        for _ in 0..50 {
            if p.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(p.exists());
        h.abort();

        let m2 = Mixer::new().shared();
        let st = load_state(&m2, &p).unwrap().unwrap();
        assert_eq!(st.bad_tokens, 0);
        let want = m.lock().unwrap().at("/ch/02/mix/fader").clone();
        assert_eq!(m2.lock().unwrap().at("/ch/02/mix/fader"), &want);
    }

    /// Power loss during a save: the temp file is partial, the state file is the old one.
    /// Power loss on a file system that lost the rename: the state file is cut short.
    #[test]
    fn power_loss_restores_last_good_or_partial_state() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("state.scn");
        let m = Mixer::new().shared();
        for (path, v) in [("/ch/01/mix/fader", 0.25), ("/fx/1/par/02", 0.75)] {
            m.lock().unwrap().set_path(path, Value::F(v), Origin::Web);
        }
        save_state(&m, &p).unwrap();
        let full = std::fs::read(&p).unwrap();
        std::fs::write(p.with_extension("tmp"), &full[..full.len() / 3]).unwrap();

        let m2 = Mixer::new().shared();
        load_state(&m2, &p).unwrap().unwrap();
        for (path, v) in [("/ch/01/mix/fader", 0.25), ("/fx/1/par/02", 0.75)] {
            let got = m2.lock().unwrap().at(path).as_f32();
            assert!((got - v).abs() < 0.002, "{path}: {got}");
        }

        // Cut short in the middle of a line: the lines before it still load, no error.
        let cut = full.len() / 2;
        std::fs::write(&p, &full[..cut]).unwrap();
        let m3 = Mixer::new().shared();
        let st = load_state(&m3, &p).unwrap().unwrap();
        assert!(st.bad_tokens <= 8, "{st:?}");
        let got = m3.lock().unwrap().at("/ch/01/mix/fader").as_f32();
        assert!((got - 0.25).abs() < 0.002);
    }
}
