//! Downloads the TabKoala browser into ~/.tabkoala/browsers, where the SDK also looks and installs, so that one
//! copy serves both.

use crate::browsers::write_private;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{RecvTimeoutError, sync_channel};
use std::thread::spawn;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use std::{env, fs};

pub const MANIFEST: &str = "https://tabkoala.com/browser.json";
pub const NOT_RELEASED: &str = "The TabKoala browser is not released yet. To test with another Chromium-based browser, set TABKOALA_BROWSER_PATH to its executable.";
const AGENT: &str = concat!("tabkoala-manager/", env!("CARGO_PKG_VERSION"));
const ARCHIVE: &str = "download.tar.gz";
const RETRY: &str = "Try again, or set TABKOALA_BROWSER_PATH to a browser you already have.";
const SILENCE: Duration = Duration::from_secs(60);

pub fn folder() -> PathBuf {
    env::home_dir()
        .unwrap_or_default()
        .join(".tabkoala")
        .join("browsers")
}

fn current(folder: &Path) -> Value {
    fs::read(folder.join("current.json"))
        .ok()
        .and_then(|text| serde_json::from_slice(&text).ok())
        .unwrap_or_default()
}

/// The browser that was installed last, if its program is there.
pub fn installed(folder: &Path) -> Option<PathBuf> {
    let program = folder.join(current(folder)["executable"].as_str()?);
    program.is_file().then_some(program)
}

/// The system name as Node.js writes it, for the program that is running.
fn system() -> String {
    let os = match env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        other => other,
    };
    let arch = match env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        other => other,
    };
    format!("{os}-{arch}")
}

struct Package {
    version: String,
    url: String,
    sha256: String,
    size: u64,
    executable: String,
}

/// The limit is for the whole request. The download has none: it has its own watch for silence.
fn agent(redirects: u32, limit: Option<Duration>) -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        .user_agent(AGENT)
        .max_redirects(redirects)
        .timeout_global(limit)
        .timeout_connect(Some(SILENCE))
        .timeout_recv_response(Some(SILENCE));
    config.build().into()
}

fn is_local(address: &str) -> bool {
    tauri::Url::parse(address).is_ok_and(|url| url.host_str() == Some("127.0.0.1"))
}

/// Nothing in the list is trusted before it is checked.
fn package(manifest: &str) -> Result<Package, String> {
    let unreachable = |why: String| {
        format!("The list of browsers could not be loaded from {manifest} ({why}). {RETRY}")
    };
    let mut reply = match agent(0, Some(SILENCE)).get(manifest).call() {
        Err(ureq::Error::StatusCode(404)) => return Err(NOT_RELEASED.into()),
        Err(error) => return Err(unreachable(error.to_string())),
        Ok(reply) if reply.status() != 200 => {
            return Err(unreachable(format!("status {}", reply.status())));
        }
        Ok(reply) => reply,
    };
    let list: Value = reply
        .body_mut()
        .read_json()
        .map_err(|error| unreachable(error.to_string()))?;
    let system = system();
    let file = &list["files"][&system];
    if file.is_null() {
        return Err(format!("There is no TabKoala browser for {system} yet."));
    }
    let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
    let package = Package {
        version: text(&list["version"]),
        url: text(&file["url"]),
        sha256: text(&file["sha256"]).to_ascii_lowercase(),
        size: file["size"].as_u64().unwrap_or(0),
        executable: text(&file["executable"]),
    };
    let version = !package.version.is_empty()
        && package
            .version
            .chars()
            .all(|c| c.is_ascii_digit() || c == '.');
    let executable = !package.executable.is_empty()
        && package
            .executable
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || " ._-/".contains(c))
        && !package.executable.contains("..")
        && Path::new(&package.executable)
            .components()
            .all(|part| matches!(part, Component::Normal(_) | Component::CurDir));
    let url = package.url.starts_with("https://")
        || (is_local(manifest) && package.url.starts_with("http://"));
    if !(version && executable && url) {
        return Err(format!(
            "The list of browsers from {manifest} is not valid, so nothing was downloaded."
        ));
    }
    Ok(package)
}

/// Installs the newest browser and returns its program. Progress is the share that has arrived, in percent.
pub fn install(folder: &Path, manifest: &str, progress: impl FnMut(u8)) -> Result<PathBuf, String> {
    let package = package(manifest)?;
    if current(folder)["version"] == package.version.as_str()
        && let Some(program) = installed(folder)
    {
        return Ok(program);
    }
    remove_leftovers(folder);
    let random = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_nanos());
    let name = format!("{}-{:x}-{:x}", package.version, std::process::id(), random);
    let target = folder.join(&name);
    fs::create_dir_all(&target)
        .map_err(|error| format!("{} could not be made: {error}", target.display()))?;
    let result = fill(&target, &package, progress).and_then(|()| {
        // Only this makes the new browser the one in use.
        let current = json!({ "version": package.version, "executable": format!("{name}/{}", package.executable) });
        write_private(&folder.join("current.json"), current.to_string().as_bytes())
    });
    if result.is_err() {
        let _ = fs::remove_dir_all(&target);
    }
    result.map(|()| target.join(&package.executable))
}

fn fill(target: &Path, package: &Package, progress: impl FnMut(u8)) -> Result<(), String> {
    let archive = target.join(ARCHIVE);
    save(&archive, package, progress)?;
    // Windows has its own tar. The one of Git Bash does not know drive letters.
    let tar = match env::var_os("SystemRoot").filter(|_| cfg!(windows)) {
        Some(root) => PathBuf::from(root).join("System32").join("tar.exe"),
        None => "tar".into(),
    };
    let mut command = Command::new(tar);
    command.arg("-xf").arg(ARCHIVE).current_dir(target);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000); // No console window.
    let unpacked = command
        .status()
        .map_err(|error| format!("The browser could not be unpacked: {error}"))?;
    // First, so that the download itself cannot pass for the program.
    fs::remove_file(archive)
        .map_err(|error| format!("The download could not be removed: {error}"))?;
    if !unpacked.success() || !target.join(&package.executable).is_file() {
        return Err("The downloaded file does not hold the browser.".into());
    }
    Ok(())
}

fn save(archive: &Path, package: &Package, mut progress: impl FnMut(u8)) -> Result<(), String> {
    let stopped = |why: &str| format!("The download of the browser stopped ({why}). {RETRY}");
    // The bytes have to arrive as they are, or their checksum is another one.
    let reply = agent(5, None)
        .get(&package.url)
        .header("accept-encoding", "identity")
        .call()
        .map_err(|error| stopped(&error.to_string()))?;
    // ureq has no limit for silence, so another thread reads and this one waits for it with a limit.
    let (send, receive) = sync_channel(4);
    spawn(move || {
        let mut body = reply.into_body().into_reader();
        loop {
            let mut part = vec![0; 1 << 16];
            let read = body.read(&mut part).map(|length| {
                part.truncate(length);
                part
            });
            let more = read.as_ref().is_ok_and(|part| !part.is_empty());
            if send.send(read).is_err() || !more {
                break;
            }
        }
    });

    let failed =
        |error: std::io::Error| format!("{} could not be written: {error}", archive.display());
    let mut file = fs::File::create(archive).map_err(failed)?;
    let mut hash = Sha256::new();
    let mut done = 0;
    loop {
        let part = match receive.recv_timeout(SILENCE) {
            Ok(Ok(part)) => part,
            Ok(Err(error)) => return Err(stopped(&error.to_string())),
            Err(RecvTimeoutError::Timeout) => return Err(stopped("no data for 60 seconds")),
            Err(RecvTimeoutError::Disconnected) => return Err(stopped("the connection ended")),
        };
        if part.is_empty() {
            break;
        }
        hash.update(&part);
        file.write_all(&part).map_err(failed)?;
        done += part.len() as u64;
        if let Some(share) = (done * 100).checked_div(package.size) {
            progress(share.min(100) as u8);
        }
    }
    let got: String = hash
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    if got != package.sha256 {
        return Err(format!(
            "The downloaded browser is damaged or not the one in the list, so it was deleted. {RETRY}"
        ));
    }
    Ok(())
}

/// An install that was killed leaves its folder behind, with the download still in it.
fn remove_leftovers(folder: &Path) {
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let changed =
            fs::metadata(entry.path().join(ARCHIVE)).and_then(|metadata| metadata.modified());
        if changed
            .ok()
            .and_then(|time| time.elapsed().ok())
            .is_some_and(|age| age > Duration::from_secs(3600))
        {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browsers::tests::Folder;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    type Files = Arc<Mutex<Vec<(&'static str, &'static str, Vec<u8>)>>>;

    /// A website that answers each path with a status and a body, and keeps what was asked of it. It claims that its
    /// files are compressed, as a server that is set up carelessly does with a .gz file.
    fn website(files: Files, asked: Arc<Mutex<Vec<String>>>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut lines = BufReader::new(stream.try_clone().unwrap())
                    .lines()
                    .map_while(Result::ok);
                let first = lines.next().unwrap_or_default();
                let headers: Vec<_> = lines
                    .take_while(|line| !line.is_empty())
                    .map(|line| line.to_ascii_lowercase())
                    .collect();
                asked
                    .lock()
                    .unwrap()
                    .push(format!("{first}\n{}", headers.join("\n")));
                let path = first.split(' ').nth(1).unwrap_or_default();
                let files = files.lock().unwrap();
                let (status, body) = files
                    .iter()
                    .find(|file| file.0 == path)
                    .map_or(("404 Not Found", &[][..]), |file| (file.1, &file.2));
                let encoding = if path == "/package" {
                    "Content-Encoding: gzip\r\n"
                } else {
                    ""
                };
                let head = format!(
                    "HTTP/1.1 {status}\r\n{encoding}Location: /list\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream
                    .write_all(head.as_bytes())
                    .and_then(|()| stream.write_all(body));
            }
        });
        address
    }

    #[test]
    fn installs_only_what_the_list_says() {
        let folder = Folder::new();
        let store = folder.0.join("browsers");
        fs::write(folder.0.join("tabkoala"), "the browser").unwrap();
        let packed = Command::new("tar")
            .args(["-czf", "package", "tabkoala"])
            .current_dir(&folder.0)
            .status()
            .unwrap();
        assert!(packed.success());
        let package = fs::read(folder.0.join("package")).unwrap();
        let sha256: String = Sha256::digest(&package)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let files = Files::default();
        let asked = Arc::new(Mutex::new(Vec::new()));
        let address = website(files.clone(), asked.clone());
        let manifest = format!("{address}/list");
        let list = |version: &str, system: &str, sha256: &str, executable: &str| {
            let file = json!({ "url": format!("{address}/package"), "sha256": sha256, "size": package.len(), "executable": executable });
            let text = json!({ "version": version, "files": { system: file } })
                .to_string()
                .into_bytes();
            *files.lock().unwrap() = vec![
                ("/list", "200 OK", text),
                ("/package", "200 OK", package.clone()),
            ];
        };
        let mine = system();
        let folders = || {
            fs::read_dir(&store).map_or(0, |entries| {
                entries
                    .flatten()
                    .filter(|entry| entry.path().is_dir())
                    .count()
            })
        };
        let fail = |expected: &str| {
            let error = install(&store, &manifest, |_| {}).unwrap_err();
            assert!(error.contains(expected), "{error}");
            assert_eq!((folders(), installed(&store)), (0, None));
        };

        fail("not released");
        *files.lock().unwrap() = vec![("/list", "302 Found", vec![])];
        fail("could not be loaded");
        list("1.0", "plan9-mips", &sha256, "tabkoala");
        fail(&format!("There is no TabKoala browser for {mine} yet."));
        for (version, executable) in [
            ("1.0/..", "tabkoala"),
            ("1.0", "../tabkoala"),
            ("1.0", "/bin/sh"),
            ("1.0", "a;b"),
            ("", "tabkoala"),
        ] {
            list(version, &mine, &sha256, executable);
            fail("not valid");
        }
        list("1.0", &mine, "00", "tabkoala");
        fail("damaged");
        for missing in ["missing", ARCHIVE] {
            list("1.0", &mine, &sha256, missing);
            fail("does not hold the browser");
        }

        list("1.0", &mine, &sha256, "tabkoala");
        let mut shares = vec![];
        let program = install(&store, &manifest, |share| shares.push(share)).unwrap();
        assert_eq!(fs::read_to_string(&program).unwrap(), "the browser");
        assert_eq!(installed(&store), Some(program.clone()));
        assert_eq!(shares.last(), Some(&100));
        let asked = asked.lock().unwrap().clone();
        assert!(
            asked
                .iter()
                .all(|request| request.contains(&format!("user-agent: {AGENT}"))),
            "{asked:?}"
        );
        let download = asked
            .iter()
            .rev()
            .find(|request| request.starts_with("GET /package"))
            .unwrap();
        assert!(download.contains("accept-encoding: identity"), "{download}");
        assert!(!is_local("http://127.0.0.1.example.com/list") && is_local(&manifest));
        assert!(!program.with_file_name(ARCHIVE).exists());

        // The same version again changes nothing. A folder that a killed install left long ago is removed.
        let left = store.join("0.9-left");
        fs::create_dir(&left).unwrap();
        let old = SystemTime::now() - Duration::from_secs(7200);
        fs::File::create(left.join(ARCHIVE))
            .unwrap()
            .set_modified(old)
            .unwrap();
        assert_eq!(install(&store, &manifest, |_| {}).unwrap(), program);
        assert!(left.exists());
        let fresh = store.join("0.9-fresh");
        fs::create_dir(&fresh).unwrap();
        fs::write(fresh.join(ARCHIVE), "").unwrap();
        list("2.0", &mine, &sha256, "tabkoala");
        assert_ne!(install(&store, &manifest, |_| {}).unwrap(), program);
        assert!(!left.exists() && fresh.exists() && program.exists());
    }
}
