//! Requests from an AI agent to the person at the computer, kept as files that connect mode writes and the Manager
//! answers.

use crate::browsers::write_private;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// A request that nobody has answered for this long is dropped.
pub const LIMIT: Duration = Duration::from_secs(15 * 60);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Request {
    /// The browser and the process that asks, so that each agent has one request per browser.
    pub id: String,
    pub browser: String,
    pub reason: String,
    /// Milliseconds since 1970. The oldest request is shown first.
    pub asked: u128,
    /// True for "Done", false for "I can't".
    pub done: Option<bool>,
}

fn now() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}

fn file(folder: &Path, id: &str) -> PathBuf {
    folder.join("ask").join(id)
}

/// The id comes from a window, so it is checked before it becomes part of a path.
pub fn read(folder: &Path, id: &str) -> Option<Request> {
    if !id.chars().all(|c| c.is_ascii_hexdigit() || c == '-') {
        return None;
    }
    serde_json::from_slice(&fs::read(file(folder, id)).ok()?).ok()
}

fn write(folder: &Path, request: &Request) -> Result<(), String> {
    let text = serde_json::to_vec(request).map_err(|error| error.to_string())?;
    write_private(&file(folder, &request.id), &text)
}

/// Each process that asks holds a lock on a file of its own. The system releases it however the process ends.
static HELD: Mutex<Vec<(PathBuf, fs::File)>> = Mutex::new(Vec::new());

fn proof_of_life(folder: &Path, id: &str) -> PathBuf {
    let process = id.rsplit('-').next().unwrap_or_default();
    folder.join("ask").join(format!("alive-{process}"))
}

fn hold(folder: &Path, id: &str) -> Result<(), String> {
    let path = proof_of_life(folder, id);
    let mut held = HELD.lock().unwrap_or_else(|error| error.into_inner());
    if held.iter().any(|(held, _)| *held == path) {
        return Ok(());
    }
    write_private(&path, b"")?;
    let file = fs::File::open(&path)
        .and_then(|file| file.lock().map(|()| file))
        .map_err(|error| format!("{} cannot be locked: {error}", path.display()))?;
    held.push((path, file));
    Ok(())
}

fn alive(folder: &Path, id: &str) -> bool {
    fs::File::open(proof_of_life(folder, id)).is_ok_and(|file| file.try_lock().is_err())
}

/// Asks, or goes on with the same question if this process has already asked it.
pub fn put(folder: &Path, browser: &str, reason: &str) -> Result<Request, String> {
    let id = format!("{browser}-{}", std::process::id());
    hold(folder, &id)?;
    if let Some(request) = read(folder, &id).filter(|r| r.reason == reason && !expired(r)) {
        return Ok(request);
    }
    let request = Request {
        id,
        browser: browser.into(),
        reason: reason.into(),
        asked: now(),
        done: None,
    };
    write(folder, &request)?;
    Ok(request)
}

pub fn expired(request: &Request) -> bool {
    now().saturating_sub(request.asked) >= LIMIT.as_millis()
}

/// The requests that wait for an answer, the oldest first. Those of processes that have ended are dropped.
pub fn waiting(folder: &Path) -> Vec<Request> {
    let mut requests: Vec<_> = fs::read_dir(folder.join("ask"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| read(folder, &entry.file_name().to_string_lossy()))
        .filter(|request| {
            let alive = alive(folder, &request.id);
            if !alive {
                remove(folder, &request.id);
                let _ = fs::remove_file(proof_of_life(folder, &request.id));
            }
            alive && request.done.is_none() && !expired(request)
        })
        .collect();
    requests.sort_by_key(|request| request.asked);
    requests
}

pub fn answer(folder: &Path, id: &str, done: bool) -> Result<(), String> {
    match read(folder, id) {
        Some(mut request) => {
            request.done = Some(done);
            write(folder, &request)
        }
        None => Ok(()),
    }
}

pub fn remove(folder: &Path, id: &str) {
    let _ = fs::remove_file(file(folder, id));
}

/// Drops the requests of this process, which ends.
pub fn forget(folder: &Path) {
    let own = format!("-{}", std::process::id());
    for request in waiting(folder) {
        if request.id.ends_with(&own) {
            remove(folder, &request.id);
        }
    }
}

/// Held by the Manager while it runs. None if it is running already.
pub fn manager_lock(folder: &Path) -> Option<fs::File> {
    fs::create_dir_all(folder).ok()?;
    let file = fs::File::create(folder.join("app.lock")).ok()?;
    file.try_lock().ok()?;
    Some(file)
}

/// For the Manager itself. Connect mode may be looking at the lock at this moment, so it tries for a while.
pub fn keep_manager_lock(folder: &Path) -> Option<fs::File> {
    for _ in 0..20 {
        if let Some(file) = manager_lock(folder) {
            return Some(file);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browsers::tests::Folder;

    #[test]
    fn keeps_one_request_per_agent_until_it_is_answered_or_old() {
        let folder = Folder::new();
        let first = put(&folder.0, "a1", "Sign in").unwrap();
        assert_eq!(put(&folder.0, "a1", "Sign in").unwrap(), first);
        let other = put(&folder.0, "b2", "Enter the code").unwrap();
        assert_eq!(waiting(&folder.0).len(), 2);
        answer(&folder.0, &first.id, true).unwrap();
        assert_eq!(waiting(&folder.0), std::slice::from_ref(&other));
        assert_eq!(put(&folder.0, "a1", "Sign in").unwrap().done, Some(true));
        assert_eq!(put(&folder.0, "a1", "Another").unwrap().done, None);
        write(&folder.0, &Request { asked: 0, ..other }).unwrap();
        assert_eq!(waiting(&folder.0).len(), 1);
        assert!(read(&folder.0, "../a1").is_none());

        let gone = Request {
            id: "c3-0".into(),
            asked: now(),
            done: None,
            ..first
        };
        write_private(&proof_of_life(&folder.0, &gone.id), b"").unwrap();
        write(&folder.0, &gone).unwrap();
        assert!(
            !waiting(&folder.0)
                .iter()
                .any(|request| request.id == gone.id)
        );
        assert!(read(&folder.0, &gone.id).is_none());
    }
}
