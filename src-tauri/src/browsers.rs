//! The list of browsers, their data folders and their processes.

use crate::{download, proof};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{ErrorKind, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use std::{fs, io};
use tauri::Url;
use tungstenite::WebSocket;

const NOT_INSTALLED: &str = "The TabKoala browser is not installed yet. Open TabKoala Manager and click Start to download it.";
/// What a program needs to open a window on Linux.
#[cfg(any(target_os = "linux", test))]
const SESSION: [&str; 4] = [
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "XAUTHORITY",
    "XDG_RUNTIME_DIR",
];
/// Below the ports that systems give to outgoing connections, and after the SDK's default.
const PORTS: std::ops::RangeInclusive<u16> = 9223..=9999;
const NO_ANSWER: &str = "The browser does not answer. Stop it and start it again.";
const STILL_OPEN: &str =
    "If this browser is still open from an earlier session, quit it and start it here again.";
const START_LIMIT: Duration = Duration::from_secs(30);
const STOP_LIMIT: Duration = Duration::from_secs(10);
const STEP: Duration = Duration::from_millis(50);

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub name: String,
    /// The colour of the window, as #rrggbb.
    pub color: String,
    /// "off" keeps no screenshot in the records of this browser.
    pub screenshots: String,
    pub note: String,
    pub proxy: String,
    pub language: String,
    pub timezone: String,
}

#[derive(Clone, Serialize, Deserialize)]
struct Browser {
    id: String,
    /// Chosen at the first start and kept, so that agents can keep the address.
    #[serde(default)]
    port: Option<u16>,
    #[serde(flatten)]
    settings: Settings,
}

#[derive(Serialize)]
pub struct BrowserState {
    #[serde(flatten)]
    browser: Browser,
    pub status: &'static str,
    endpoint: Option<String>,
    /// The first page that the browser lists.
    page: Option<Page>,
}

impl BrowserState {
    pub fn is(&self, id: &str) -> bool {
        self.browser.id == id
    }
}

#[derive(Serialize)]
pub struct Page {
    id: String,
    title: String,
    url: String,
}

struct Running {
    /// None for a browser that this process did not start itself.
    child: Option<Child>,
    pid: u32,
    data: PathBuf,
    record: PathBuf,
    port: u16,
    ready: bool,
    stopping: bool,
}

pub struct Manager {
    folder: PathBuf,
    pub browser: Option<PathBuf>,
    pub extra_args: Vec<String>,
    /// Start the browser without taking the focus, as when an AI starts it.
    pub quiet: bool,
    /// Where downloaded browsers are.
    pub store: PathBuf,
    /// Also held while the list is read and written.
    running: Mutex<HashMap<String, Running>>,
}

struct Lock<'a> {
    running: MutexGuard<'a, HashMap<String, Running>>,
    _file: Option<fs::File>,
}

impl std::ops::Deref for Lock<'_> {
    type Target = HashMap<String, Running>;
    fn deref(&self) -> &Self::Target {
        &self.running
    }
}

impl std::ops::DerefMut for Lock<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.running
    }
}

impl Settings {
    fn checked(mut self) -> Result<Self, String> {
        for text in [
            &mut self.name,
            &mut self.color,
            &mut self.screenshots,
            &mut self.note,
            &mut self.proxy,
            &mut self.language,
            &mut self.timezone,
        ] {
            *text = text.replace("\r\n", "\n").trim().into();
        }
        if self.name.is_empty()
            || self.name.chars().count() > 60
            || self.name.contains(char::is_control)
        {
            return Err("Enter a name of up to 60 characters.".into());
        }
        if !self.color.is_empty() && rgb(&self.color).is_none() {
            return Err("Enter a colour such as #2f7d5b.".into());
        }
        if !matches!(self.screenshots.as_str(), "" | "off") {
            return Err("Screenshots are either on or off.".into());
        }
        if self.note.chars().count() > 500
            || self.note.contains(|c: char| c.is_control() && c != '\n')
        {
            return Err("Enter a note of up to 500 characters.".into());
        }
        if !self.proxy.is_empty() {
            self.proxy = checked_proxy(&self.proxy)?;
        }
        let plain = |text: &str, extra: &str| {
            text.len() <= 64
                && !text.starts_with(|c: char| !c.is_ascii_alphabetic())
                && text
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || extra.contains(c))
        };
        if !plain(&self.language, "-") {
            return Err("Enter a language such as en-US.".into());
        }
        if !plain(&self.timezone, "_+-/") {
            return Err("Enter a time zone such as Europe/Berlin.".into());
        }
        Ok(self)
    }
}

/// "#rrggbb" as the three numbers that Chrome takes.
fn rgb(color: &str) -> Option<[u8; 3]> {
    let hex = color.strip_prefix('#')?;
    if hex.len() != 6 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let part = |at| u8::from_str_radix(&hex[at..at + 2], 16).ok();
    Some([part(0)?, part(2)?, part(4)?])
}

fn checked_proxy(text: &str) -> Result<String, String> {
    const FORM: &str = "Enter the proxy as http://host:port. https, socks4 and socks5 also work.";
    let url = Url::parse(text).map_err(|_| FORM)?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err("Proxies with a user name and password are not supported yet.".into());
    }
    // The browser reads "," ";" and "=" in a proxy as a list of rules.
    let host = url.host_str().filter(|host| {
        host.chars()
            .all(|c| c.is_ascii_alphanumeric() || "-._:[]".contains(c))
    });
    let bare = matches!(url.path(), "" | "/") && url.query().is_none() && url.fragment().is_none();
    match (url.scheme(), host, url.port_or_known_default()) {
        ("http" | "https" | "socks4" | "socks5", Some(host), Some(port)) if bare => {
            Ok(format!("{}://{host}:{port}", url.scheme()))
        }
        _ => Err(FORM.into()),
    }
}

impl Manager {
    pub fn new(folder: PathBuf, browser: Option<PathBuf>) -> Self {
        // Tests must not find a browser that is really installed.
        let store = if cfg!(test) {
            folder.join("store")
        } else {
            download::folder()
        };
        Self {
            folder,
            browser,
            extra_args: vec![],
            quiet: false,
            store,
            running: Mutex::default(),
        }
    }

    /// Locks the state against other threads and other processes of this app, drops the browsers that have closed and
    /// finds those that another process started.
    fn lock(&self) -> Lock<'_> {
        let mut running = self
            .running
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        // If the file cannot be locked, two processes could each start a browser at the same moment.
        let file = fs::create_dir_all(&self.folder)
            .and_then(|()| fs::File::create(self.folder.join("lock")))
            .ok();
        if let Some(file) = &file {
            let _ = file.lock();
        }
        running.retain(|_, browser| !browser.closed());
        for entry in fs::read_dir(self.folder.join("run"))
            .into_iter()
            .flatten()
            .flatten()
        {
            let record = entry.path();
            let id = entry.file_name().to_string_lossy().into_owned();
            let Ok(data) = self.data_folder(&id) else {
                continue;
            };
            if running.contains_key(&id) {
                continue;
            }
            match read_record(&record) {
                // Its port does not answer yet while it starts. A record that is older than a start can take is left over.
                Some((pid, port))
                    if is_open(pid, &data)
                        && (answers(port) || is_younger(&record, START_LIMIT)) =>
                {
                    running.insert(
                        id,
                        Running {
                            child: None,
                            pid,
                            data,
                            record,
                            port,
                            ready: answers(port),
                            stopping: false,
                        },
                    );
                }
                _ => drop(fs::remove_file(record)),
            }
        }
        for browser in running
            .values_mut()
            .filter(|browser| browser.child.is_none() && !browser.ready)
        {
            browser.ready = answers(browser.port);
        }
        Lock {
            running,
            _file: file,
        }
    }

    /// The CDP address of a browser. It chooses the port if the browser has none yet.
    pub fn endpoint(&self, id: &str) -> Result<String, String> {
        let _lock = self.lock();
        let port = self.port(&mut self.read()?, id)?;
        Ok(format!("http://127.0.0.1:{port}"))
    }

    fn port(&self, browsers: &mut [Browser], id: &str) -> Result<u16, String> {
        if let Some(port) = find(browsers, id)?.port {
            return Ok(port);
        }
        let port = PORTS
            .into_iter()
            .find(|port| {
                browsers.iter().all(|browser| browser.port != Some(*port)) && port_is_free(*port)
            })
            .ok_or("There is no free port for this browser.")?;
        find(browsers, id)?.port = Some(port);
        self.write(browsers)?;
        Ok(port)
    }

    /// The browser from TABKOALA_BROWSER_PATH, or else the one that was downloaded.
    pub fn program(&self) -> Option<PathBuf> {
        self.browser
            .clone()
            .or_else(|| download::installed(&self.store))
    }

    /// Connect mode does not see the variables of the Manager. It saves what connect mode needs from them.
    pub fn save_for_connect(&self) -> Result<(), String> {
        #[cfg(target_os = "linux")]
        {
            let session: serde_json::Map<_, _> = SESSION
                .iter()
                .filter_map(|name| Some((name.to_string(), std::env::var(name).ok()?.into())))
                .collect();
            write_private(
                &self.folder.join("session"),
                Value::Object(session).to_string().as_bytes(),
            )?;
        }
        let file = self.folder.join("browser-path");
        match &self.browser {
            Some(path) => write_private(&file, path.as_os_str().as_encoded_bytes()),
            None => {
                let _ = fs::remove_file(file);
                Ok(())
            }
        }
    }

    pub fn saved_browser_path(folder: &Path) -> Option<PathBuf> {
        let text = fs::read_to_string(folder.join("browser-path")).ok()?;
        (!text.is_empty()).then(|| text.into())
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    pub fn settings(&self, id: &str) -> Result<Settings, String> {
        Ok(find(&mut self.read()?, id)?.settings.clone())
    }

    /// Returns when the browser answers, and starts it if it is not running.
    pub fn ensure_started(&self, id: &str) -> Result<(), String> {
        let end = Instant::now() + START_LIMIT;
        loop {
            // The lock is released here, so another process can start the browser first.
            let state = self
                .lock()
                .get(id)
                .map(|browser| browser.ready && !browser.stopping);
            match state {
                Some(true) => return Ok(()),
                Some(false) if Instant::now() < end => sleep(STEP),
                Some(false) => {
                    return Err("The browser is busy starting or stopping. Try again.".into());
                }
                None => match self.start(id) {
                    Err(_) if Instant::now() < end && self.lock().contains_key(id) => sleep(STEP),
                    result => return result,
                },
            }
        }
    }

    fn read(&self) -> Result<Vec<Browser>, String> {
        let file = self.folder.join("browsers.json");
        let explain = |error: &dyn std::fmt::Display| {
            format!(
                "The browser list {} cannot be read: {error}",
                file.display()
            )
        };
        match fs::read(&file) {
            Ok(text) => serde_json::from_slice(&text).map_err(|error| {
                format!("The browser list {} is damaged, so your browsers cannot be shown. Their data is still on this computer. ({error})", file.display())
            }),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(vec![]),
            Err(error) => Err(explain(&error)),
        }
    }

    fn write(&self, browsers: &[Browser]) -> Result<(), String> {
        let text = serde_json::to_vec_pretty(browsers).map_err(|error| error.to_string())?;
        write_private(&self.folder.join("browsers.json"), &text)
    }

    /// The id comes from the window or from a file, so check it before it becomes part of a path.
    fn data_folder(&self, id: &str) -> Result<PathBuf, String> {
        if id.is_empty() || !id.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err("This browser id is not valid.".into());
        }
        Ok(self.folder.join("browsers").join(id))
    }

    pub fn list(&self) -> Result<Vec<BrowserState>, String> {
        let running = self.lock();
        let state = |browser: Browser| {
            let (status, endpoint) = match running.get(&browser.id) {
                None => ("stopped", None),
                Some(Running { stopping: true, .. }) => ("stopping", None),
                Some(Running { ready: false, .. }) => ("starting", None),
                Some(Running { port, .. }) => ("running", Some(format!("http://127.0.0.1:{port}"))),
            };
            BrowserState {
                browser,
                status,
                endpoint,
                page: None,
            }
        };
        let mut states: Vec<_> = self.read()?.into_iter().map(state).collect();
        drop(running);
        // One browser that does not answer must not delay the others.
        std::thread::scope(|scope| {
            for state in states.iter_mut().filter(|state| state.status == "running") {
                scope.spawn(|| {
                    state.page = state
                        .browser
                        .port
                        .and_then(|port| first_page(port).ok().flatten())
                });
            }
        });
        Ok(states)
    }

    fn ready_port(&self, id: &str) -> Result<u16, String> {
        match self.lock().get(id) {
            Some(browser) if browser.ready => Ok(browser.port),
            _ => Err("This browser is not running.".into()),
        }
    }

    /// Opens a window behind those of the user if the running browser has none, as after a quiet start or after the
    /// user has closed the last one.
    pub fn ensure_page(&self, id: &str) -> Result<(), String> {
        let port = self.ready_port(id)?;
        // The first start of a browser on a computer can leave it busy for a while after its port is open.
        let end = Instant::now() + START_LIMIT;
        loop {
            match first_page(port) {
                Ok(Some(_)) => return Ok(()),
                // Asked once: a window whose reply is lost must not be followed by another.
                Ok(None) => return open_page(port, true),
                Err(_) if Instant::now() < end => sleep(STEP),
                Err(_) => return Err(NO_ANSWER.into()),
            }
        }
    }

    /// Brings the window of the browser to the front, and opens one if there is none.
    pub fn show(&self, id: &str) -> Result<(), String> {
        let port = self.ready_port(id)?;
        // Windows lets a program come to the front only if the one in front, the Manager here, allows it. Any process is
        // allowed, until the next click or key press: the browser can go on in another process than the one that was
        // started.
        #[cfg(windows)]
        unsafe {
            use windows_sys::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
            AllowSetForegroundWindow(ASFW_ANY);
        }
        let Some(page) = first_page(port).map_err(|_| NO_ANSWER)? else {
            return open_page(port, false);
        };
        restore_window(port, &page.id);
        if !page.id.chars().all(|c| c.is_ascii_alphanumeric()) {
            return Err(NO_ANSWER.into());
        }
        local_agent()
            .get(format!("http://127.0.0.1:{port}/json/activate/{}", page.id))
            .call()
            .map_err(|_| NO_ANSWER)?;
        Ok(())
    }

    /// A JPEG, as base64 text, of the tab at this address, or else of the first one.
    pub fn picture(&self, id: &str, url: &str) -> Option<String> {
        let port = self.ready_port(id).ok()?;
        let mut reply = local_agent()
            .get(format!("http://127.0.0.1:{port}/json/list"))
            .call()
            .ok()?;
        let targets: Vec<Value> = reply.body_mut().read_json().ok()?;
        let mut pages = targets.iter().filter(|target| target["type"] == "page");
        let first = pages.clone().next()?;
        let page = pages.find(|page| page["url"] == url).unwrap_or(first);
        let mut socket = socket(port, page["webSocketDebuggerUrl"].as_str()?)?;
        socket.get_ref().set_read_timeout(Some(STOP_LIMIT)).ok()?;
        let params = json!({ "format": "jpeg", "quality": 70 });
        let shot = ask(&mut socket, "Page.captureScreenshot", params)?;
        shot["data"].as_str().map(Into::into)
    }

    /// Changes the browser with this id, or adds one. Returns its id.
    pub fn save(&self, id: Option<&str>, settings: Settings) -> Result<String, String> {
        let settings = settings.checked()?;
        let _lock = self.lock();
        let mut browsers = self.read()?;
        let id = match id {
            Some(id) => {
                find(&mut browsers, id)?.settings = settings;
                id.into()
            }
            None => {
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default();
                let id = format!("{:x}", now.as_nanos());
                browsers.push(Browser {
                    id: id.clone(),
                    port: None,
                    settings,
                });
                id
            }
        };
        self.write(&browsers)?;
        Ok(id)
    }

    pub fn delete(&self, id: &str) -> Result<(), String> {
        let running = self.lock();
        let mut browsers = self.read()?;
        find(&mut browsers, id)?;
        if running.contains_key(id) {
            return Err("Stop this browser before you delete it.".into());
        }
        match fs::remove_dir_all(self.data_folder(id)?) {
            Err(error) if error.kind() != ErrorKind::NotFound => {
                return Err(format!(
                    "The data of this browser could not be deleted: {error}"
                ));
            }
            _ => {}
        }
        proof::delete(&self.folder, id, None)?;
        browsers.retain(|browser| browser.id != id);
        self.write(&browsers)
    }

    pub fn start(&self, id: &str) -> Result<(), String> {
        let program = self.program().ok_or(NOT_INSTALLED)?;
        let port = {
            let mut running = self.lock();
            if running.contains_key(id) {
                return Err("This browser is already running.".into());
            }
            let mut browsers = self.read()?;
            let settings = find(&mut browsers, id)?.settings.clone().checked()?;
            let data = self.data_folder(id)?;
            // Another process can still take the port before the browser does.
            let port = self.port(&mut browsers, id)?;
            if !port_is_free(port) {
                return Err(format!(
                    "Port {port} is not available. {STILL_OPEN} Otherwise another program uses this port."
                ));
            }
            set_preferences(&data, &settings.language)?;
            set_label(&data, &settings.name)?;
            let child = self.command(&program, &data, port, &settings).spawn();
            let mut child = child.map_err(|error| {
                format!("The browser {} could not start: {error}", program.display())
            })?;
            let pid = child.id();
            let record = self.folder.join("run").join(id);
            // Without its record nobody could stop the browser.
            if let Err(problem) = write_private(&record, format!("{pid} {port}").as_bytes()) {
                #[cfg(unix)]
                end_group(pid);
                let _ = child.kill();
                let _ = child.wait();
                return Err(problem);
            }
            running.insert(
                id.into(),
                Running {
                    child: Some(child),
                    pid,
                    data,
                    record,
                    port,
                    ready: false,
                    stopping: false,
                },
            );
            port
        };

        let end = Instant::now() + START_LIMIT;
        while Instant::now() < end {
            let open = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).is_ok();
            match self.lock().get_mut(id) {
                None => {
                    return Err(format!(
                        "The browser closed while it was starting. {STILL_OPEN}"
                    ));
                }
                Some(Running { stopping: true, .. }) => return Ok(()),
                Some(browser) => browser.ready = open,
            }
            if open {
                return Ok(());
            }
            sleep(STEP);
        }
        self.stop(id)?;
        Err("The browser did not open its CDP address.".into())
    }

    fn command(&self, program: &Path, data: &Path, port: u16, settings: &Settings) -> Command {
        let mut command = Command::new(program);
        command
            .arg(format!("--user-data-dir={}", data.display()))
            .arg(format!("--remote-debugging-port={port}"))
            .args([
                "--no-first-run",
                "--no-default-browser-check",
                "--restore-last-session",
            ])
            // Keeps the browser away from the system keychain, so its cookies are not encrypted on disk.
            .args(["--password-store=basic", "--use-mock-keychain"])
            // A window behind other windows has to keep drawing, or screenshots and animations of the AI stop.
            .args([
                "--disable-backgrounding-occluded-windows",
                "--disable-renderer-backgrounding",
            ])
            .arg("--disable-background-timer-throttling")
            .args(cfg!(windows).then_some("--disable-features=CalculateNativeWinOcclusion"))
            // A browser that opens its own first window comes to the front on macOS. A quiet one gets its window over CDP.
            .args(self.quiet.then_some("--no-startup-window"))
            .args(&self.extra_args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(
                fs::File::create(data.with_extension("stderr"))
                    .map_or_else(|_| Stdio::null(), Stdio::from),
            );
        if !settings.proxy.is_empty() {
            command.arg(format!("--proxy-server={}", settings.proxy));
        }
        if let Some([r, g, b]) = rgb(&settings.color) {
            command.arg(format!("--install-autogenerated-theme={r},{g},{b}"));
        }
        if !settings.language.is_empty() {
            command.arg(format!("--lang={}", settings.language));
        }
        if !settings.timezone.is_empty() {
            command.env("TZ", &settings.timezone);
        }
        #[cfg(target_os = "linux")]
        add_session(&mut command, &self.folder);
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        command
    }

    /// Returns when the browser has closed.
    pub fn stop(&self, id: &str) -> Result<(), String> {
        let end = Instant::now() + STOP_LIMIT;
        loop {
            match self.lock().get_mut(id) {
                None => return Ok(()),
                Some(browser) => browser.close(Instant::now() >= end),
            }
            // Ending it by force has had as long as asking it to close.
            if Instant::now() >= end + STOP_LIMIT {
                return Err("The browser did not close. Close its window, then try again.".into());
            }
            sleep(STEP);
        }
    }
}

impl Running {
    /// Child processes of the browser can stay for some seconds after it has closed, so end them here.
    fn closed(&mut self) -> bool {
        let exited = self.child.as_mut().map(|child| {
            let ended = child.try_wait().ok().flatten();
            // The log line tells a crash from a close.
            ended
                .inspect(|status| eprintln!("The browser process {} ended: {status}", self.pid))
                .is_some()
        });
        #[cfg(not(windows))]
        let closed = exited.unwrap_or_else(|| {
            !is_open(self.pid, &self.data) || (self.ready && !self.stopping && !answers(self.port))
        });
        // Chrome on Windows can go on in another process than the one that was started, so the lock file and the port
        // decide, not the process id. A browser that is starting has neither for a moment.
        #[cfg(windows)]
        let closed = {
            let exited = exited.unwrap_or(true);
            let settled =
                self.ready || self.stopping || !is_younger(&self.record, Duration::from_secs(10));
            !is_open(self.pid, &self.data) && !answers(self.port) && (exited || settled)
        };
        if closed {
            // A group id is not given to new processes while the group still has members.
            #[cfg(unix)]
            if self.child.is_some() || self.stopping {
                end_group(self.pid);
            }
            if read_record(&self.record).is_some_and(|(pid, _)| pid == self.pid) {
                let _ = fs::remove_file(&self.record);
            }
        }
        closed
    }

    /// Asks the browser to close once, so that it saves its cookies. A second request would end it at once.
    fn close(&mut self, force: bool) {
        // The id of a process that another one started can belong to a new program by now, and taskkill would end that.
        // Such a browser is only asked to close.
        #[cfg(windows)]
        if self.child.is_none() {
            if self.ready && !self.stopping {
                self.stopping = quit_over_cdp(self.port).is_some();
            }
            return;
        }
        if force {
            signal(self.pid, true);
        } else if !self.stopping {
            self.stopping = true;
            #[cfg(windows)]
            if self.ready && quit_over_cdp(self.port).is_some() {
                return;
            }
            signal(self.pid, false);
        }
    }
}

/// The browser starts as the leader of its own process group, so the group has the browser's id.
#[cfg(unix)]
fn end_group(pid: u32) {
    unsafe { libc::kill(-(pid as i32), libc::SIGKILL) };
}

#[cfg(unix)]
fn signal(pid: u32, force: bool) {
    if force {
        end_group(pid);
        unsafe { libc::kill(pid as i32, libc::SIGKILL) };
    } else {
        unsafe { libc::kill(pid as i32, libc::SIGTERM) };
    }
}

/// The first page that the browser lists, if it has one.
fn first_page(port: u16) -> Result<Option<Page>, ureq::Error> {
    let mut reply = local_agent()
        .get(format!("http://127.0.0.1:{port}/json/list"))
        .call()?;
    let targets: Vec<Value> = reply.body_mut().read_json()?;
    Ok(targets
        .iter()
        .find(|target| target["type"] == "page")
        .map(|page| {
            let text = |key: &str| page[key].as_str().unwrap_or_default().to_string();
            Page {
                id: text("id"),
                title: text("title"),
                url: text("url"),
            }
        }))
}

/// Opens a window with an empty page, behind the windows of the user or in front of them.
fn open_page(port: u16, behind: bool) -> Result<(), String> {
    let opened = cdp(port).and_then(|mut socket| {
        // The first window takes a busy computer longer than other commands.
        socket.get_ref().set_read_timeout(Some(STOP_LIMIT)).ok()?;
        ask(
            &mut socket,
            "Target.createTarget",
            json!({ "url": "about:blank", "background": behind }),
        )
    });
    opened.map(drop).ok_or_else(|| NO_ANSWER.into())
}

/// An AI app starts connect mode with few variables, so use those of the last session of the Manager.
#[cfg(target_os = "linux")]
pub fn add_session(command: &mut Command, folder: &Path) {
    command.envs(missing_session(
        &fs::read(folder.join("session")).unwrap_or_default(),
        |name| std::env::var_os(name).is_some(),
    ));
}

/// The saved session variables that this process does not have.
#[cfg(any(target_os = "linux", test))]
fn missing_session(saved: &[u8], has: impl Fn(&str) -> bool) -> Vec<(&'static str, String)> {
    let saved: Value = serde_json::from_slice(saved).unwrap_or_default();
    SESSION
        .into_iter()
        .filter(|name| !has(name))
        .filter_map(|name| Some((name, saved[name].as_str()?.to_string())))
        .collect()
}

fn local_agent() -> ureq::Agent {
    const LIMIT: Option<Duration> = Some(Duration::from_secs(1));
    ureq::Agent::config_builder()
        .proxy(None)
        .max_redirects(0)
        .timeout_global(LIMIT)
        .build()
        .into()
}

/// Connects to the CDP socket of the browser on this port. Reads and writes end after a second.
fn cdp(port: u16) -> Option<WebSocket<TcpStream>> {
    let mut reply = local_agent()
        .get(format!("http://127.0.0.1:{port}/json/version"))
        .call()
        .ok()?;
    let version: Value = reply.body_mut().read_json().ok()?;
    socket(port, version["webSocketDebuggerUrl"].as_str()?)
}

/// The address only names the target. The connection always goes to this port.
fn socket(port: u16, address: &str) -> Option<WebSocket<TcpStream>> {
    const LIMIT: Option<Duration> = Some(Duration::from_secs(1));
    let stream =
        TcpStream::connect_timeout(&(Ipv4Addr::LOCALHOST, port).into(), Duration::from_secs(1))
            .ok()?;
    stream.set_read_timeout(LIMIT).ok()?;
    stream.set_write_timeout(LIMIT).ok()?;
    Some(tungstenite::client(address, stream).ok()?.0)
}

/// One command and its reply.
fn ask(socket: &mut WebSocket<TcpStream>, method: &str, params: Value) -> Option<Value> {
    socket
        .send(
            json!({ "id": 1, "method": method, "params": params })
                .to_string()
                .into(),
        )
        .ok()?;
    let reply: Value = serde_json::from_str(socket.read().ok()?.to_text().ok()?).ok()?;
    reply.get("result").cloned()
}

/// A minimized window is not brought back by activating its page.
fn restore_window(port: u16, target: &str) -> Option<()> {
    let mut socket = cdp(port)?;
    let window = ask(
        &mut socket,
        "Browser.getWindowForTarget",
        json!({ "targetId": target }),
    )?;
    if window["bounds"]["windowState"] == "minimized" {
        ask(
            &mut socket,
            "Browser.setWindowBounds",
            json!({ "windowId": window["windowId"], "bounds": { "windowState": "normal" } }),
        )?;
    }
    Some(())
}

/// Windows has no SIGTERM. taskkill closes the windows, and closing the last window deletes the cookies of sites that
/// did not ask to stay signed in. This request ends the browser without that. Returns None if the browser did not agree.
#[cfg(any(windows, test))]
fn quit_over_cdp(port: u16) -> Option<()> {
    ask(&mut cdp(port)?, "Browser.close", json!({})).map(drop)
}

/// Used on Windows when quit_over_cdp cannot be, and to end the browser by force.
#[cfg(windows)]
fn signal(pid: u32, force: bool) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut command = Command::new("taskkill");
    command
        .args(["/PID", &pid.to_string()])
        .creation_flags(CREATE_NO_WINDOW);
    if force {
        command.args(["/T", "/F"]);
    }
    let _ = command.status();
}

fn answers(port: u16) -> bool {
    TcpStream::connect((Ipv4Addr::LOCALHOST, port)).is_ok()
}

fn is_younger(file: &Path, limit: Duration) -> bool {
    let age = fs::metadata(file)
        .and_then(|metadata| metadata.modified())
        .ok()
        .and_then(|time| time.elapsed().ok());
    age.is_none_or(|age| age < limit)
}

fn read_record(file: &Path) -> Option<(u32, u16)> {
    let text = fs::read_to_string(file).ok()?;
    let (pid, port) = text.split_once(' ')?;
    Some((pid.parse().ok()?, port.parse().ok()?))
}

/// Without a UTF-8 locale ps writes other letters than ASCII as codes, and no path with them would match.
#[cfg(unix)]
fn ps() -> Command {
    let mut command = Command::new("ps");
    // macOS has no C.UTF-8, and not every Linux has en_US.UTF-8.
    command.env(
        "LC_ALL",
        if cfg!(target_os = "macos") {
            "en_US.UTF-8"
        } else {
            "C.UTF-8"
        },
    );
    command
}

/// Whether this process is still the browser with this data folder. The id of a closed browser can be reused.
#[cfg(unix)]
fn is_open(pid: u32, data: &Path) -> bool {
    let output = ps()
        .args(["-ww", "-o", "command=", "-p", &pid.to_string()])
        .output();
    let own = format!("--user-data-dir={}", data.display());
    output.is_ok_and(|output| String::from_utf8_lossy(&output.stdout).contains(&own))
}

/// The browser writes this file of its data folder while it runs and lets others only read it, so it cannot be opened
/// for writing then.
#[cfg(windows)]
fn is_open(_pid: u32, data: &Path) -> bool {
    let file = fs::OpenOptions::new()
        .write(true)
        .open(data.join("lockfile"));
    matches!(file, Err(error) if error.kind() != ErrorKind::NotFound)
}

/// Port 0 is never right: it would make the browser report itself as automated.
fn port_is_free(port: u16) -> bool {
    port != 0 && TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok()
}

fn find<'a>(browsers: &'a mut [Browser], id: &str) -> Result<&'a mut Browser, String> {
    browsers
        .iter_mut()
        .find(|browser| browser.id == id)
        .ok_or("This browser no longer exists.".into())
}

/// Websites read the language from the browser's own settings. The bookmarks bar shows the name of the browser.
/// On macOS, dates and numbers in a page still follow the system language: Chrome ignores --lang there.
/// Settings that cannot be read stay as they are: they hold everything else the user has set in the browser.
fn set_preferences(data: &Path, language: &str) -> Result<(), String> {
    let file = data.join("Default").join("Preferences");
    let before = match fs::read(&file) {
        Ok(text) => match serde_json::from_slice::<Value>(&text) {
            Ok(settings) if settings.is_object() => settings,
            _ => return Ok(()),
        },
        Err(error) if error.kind() == ErrorKind::NotFound => json!({}),
        Err(_) => return Ok(()),
    };
    let mut settings = before.clone();
    if !settings["bookmark_bar"].is_object() {
        settings["bookmark_bar"] = json!({});
    }
    settings["bookmark_bar"]["show_on_all_tabs"] = json!(true);
    let base = language.split('-').next().unwrap_or_default();
    let list = if base == language {
        language.into()
    } else {
        format!("{language},{base}")
    };
    for name in ["accept_languages", "selected_languages"] {
        if !language.is_empty() {
            if !settings["intl"].is_object() {
                settings["intl"] = json!({});
            }
            settings["intl"][name] = json!(list);
        } else if let Some(intl) = settings.get_mut("intl").and_then(Value::as_object_mut) {
            intl.remove(name);
        }
    }
    if settings == before {
        return Ok(());
    }
    // It also makes the folders for this user only, as Chrome does.
    write_private(&file, settings.to_string().as_bytes())
}

/// Puts the name of the browser first on the bookmarks bar, where the window shows it and pages cannot read it.
/// Bookmarks that cannot be read stay as they are.
fn set_label(data: &Path, name: &str) -> Result<(), String> {
    // Marks the bookmark as this one, so that a new name replaces the old one.
    const LABEL: &str = "6b6f616c-6100-4000-8000-6c6162656c00";
    let file = data.join("Default").join("Bookmarks");
    let folder = |id: &str| json!({ "type": "folder", "id": id, "name": "", "children": [] });
    let mut bookmarks = match fs::read(&file) {
        Ok(text) => match serde_json::from_slice::<Value>(&text) {
            Ok(bookmarks) => bookmarks,
            Err(_) => return Ok(()),
        },
        Err(error) if error.kind() == ErrorKind::NotFound => json!({
            "version": 1,
            "roots": { "bookmark_bar": folder("1"), "other": folder("2"), "synced": folder("3") },
        }),
        Err(_) => return Ok(()),
    };
    let Some(bar) = bookmarks
        .pointer_mut("/roots/bookmark_bar/children")
        .and_then(Value::as_array_mut)
    else {
        return Ok(());
    };
    let label =
        json!({ "type": "url", "id": "4", "guid": LABEL, "name": name, "url": "about:blank" });
    match bar.iter().position(|entry| entry["guid"] == LABEL) {
        Some(at) if bar[at]["name"] == name => return Ok(()),
        Some(at) => bar[at]["name"] = json!(name),
        None => bar.insert(0, label),
    }
    write_private(&file, bookmarks.to_string().as_bytes())
}

/// Writes a file that only this user can read. The old file stays until the new one is complete.
pub fn write_private(file: &Path, text: &[u8]) -> Result<(), String> {
    let write = || -> io::Result<()> {
        let mut folder = fs::DirBuilder::new();
        let mut options = fs::OpenOptions::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
            folder.mode(0o700);
            options.mode(0o600);
        }
        folder
            .recursive(true)
            .create(file.parent().ok_or(ErrorKind::InvalidInput)?)?;
        static WRITES: AtomicU32 = AtomicU32::new(0);
        let new = file.with_extension(format!(
            "new-{}-{}",
            std::process::id(),
            WRITES.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_file(&new); // An existing file would keep its old mode.
        let mut handle = options.write(true).create_new(true).open(&new)?;
        handle.write_all(text)?;
        handle.sync_all()?;
        fs::rename(new, file)
    };
    write().map_err(|error| format!("{} cannot be written: {error}", file.display()))
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};

    /// A new folder in the system's temporary folder. It is deleted at the end of the test.
    /// Without a console of its own, which on Windows would come to the front.
    pub fn powershell() -> Command {
        let mut command = Command::new("powershell");
        command.arg("-NoProfile");
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000);
        command
    }

    /// The app that "cargo build --release" made. Where cargo puts the test program differs between its versions.
    pub fn built_program() -> PathBuf {
        let test = std::env::current_exe().unwrap();
        let release = test
            .ancestors()
            .find(|folder| folder.ends_with("release"))
            .expect("run the tests with --release");
        release.join(format!("tabkoala-manager{}", std::env::consts::EXE_SUFFIX))
    }

    /// Says which step a test with a browser is at, and ends all tests if one step takes too long, so that a hang does
    /// not hold up the whole run.
    pub struct Watch(Arc<Mutex<Option<(String, Instant)>>>);

    impl Watch {
        pub fn new(test: &'static str) -> Self {
            let step = Arc::new(Mutex::new(Some(("begin".to_string(), Instant::now()))));
            let seen = step.clone();
            std::thread::spawn(move || {
                loop {
                    sleep(Duration::from_secs(1));
                    let Some((step, since)) = seen.lock().unwrap().clone() else {
                        return;
                    };
                    if since.elapsed() > Duration::from_secs(120) {
                        eprintln!("{test}: no end of the step \"{step}\" after 120 seconds");
                        std::process::exit(1);
                    }
                }
            });
            Self(step)
        }

        pub fn step(&self, what: &str) {
            println!("step: {what}");
            *self.0.lock().unwrap() = Some((what.to_string(), Instant::now()));
        }
    }

    impl Drop for Watch {
        fn drop(&mut self) {
            *self.0.lock().unwrap_or_else(|error| error.into_inner()) = None;
        }
    }

    /// Held by a test that starts browsers. Each has its own data folder, so two at once would pick the same port.
    pub fn one_browser_test() -> MutexGuard<'static, ()> {
        static BROWSERS: Mutex<()> = Mutex::new(());
        // A failed test must not fail the next one.
        BROWSERS.lock().unwrap_or_else(|error| error.into_inner())
    }

    pub struct Folder(pub PathBuf);

    impl Folder {
        pub fn new() -> Self {
            static COUNT: AtomicU32 = AtomicU32::new(0);
            let name = format!(
                "tabkoala-manager-{}-{}",
                std::process::id(),
                COUNT.fetch_add(1, Ordering::Relaxed)
            );
            let path = std::env::temp_dir().join(name);
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn named(name: &str) -> Settings {
        Settings {
            name: name.into(),
            ..Default::default()
        }
    }

    #[test]
    fn checks_what_the_user_enters() {
        assert_eq!(rgb("#2f7D5b"), Some([47, 125, 91]));
        for bad in ["2f7d5b", "#2f7d5", "#2f7d5g", "#+f7d5b", "#ééé"] {
            let color = bad.into();
            assert!(
                Settings {
                    color,
                    ..named("a")
                }
                .checked()
                .is_err(),
                "{bad}"
            );
        }
        let proxy = |text: &str| {
            Settings {
                proxy: text.into(),
                ..named("a")
            }
            .checked()
            .map(|settings| settings.proxy)
        };
        assert_eq!(
            proxy(" http://Example.com:8080/ ").unwrap(),
            "http://example.com:8080"
        );
        assert_eq!(
            proxy("http://example.com").unwrap(),
            "http://example.com:80"
        );
        assert_eq!(
            proxy("socks5://127.0.0.1:1080").unwrap(),
            "socks5://127.0.0.1:1080"
        );
        assert_eq!(proxy("socks5://[::1]:1080").unwrap(), "socks5://[::1]:1080");
        assert!(
            proxy("http://user:pass@example.com:8080")
                .unwrap_err()
                .contains("not supported yet")
        );
        for bad in [
            "example.com:8080",
            "socks5://example.com",
            "ftp://example.com:21",
            "file:///etc",
            "http://a:1/x",
            "http://a:1/?x",
            "socks5://a;b=c:1",
            "socks5://a,b:1",
        ] {
            assert!(proxy(bad).is_err(), "{bad}");
        }
        for bad in ["", "  ", "a\nb", &"a".repeat(61)] {
            assert!(named(bad).checked().is_err(), "{bad}");
        }
        for bad in ["-x", "en US", "en;q=1", "../x"] {
            assert!(
                Settings {
                    language: bad.into(),
                    ..named("a")
                }
                .checked()
                .is_err(),
                "{bad}"
            );
        }
        for bad in [":/etc/passwd", "/etc/passwd", "../x", "Europe/Berlin\0"] {
            assert!(
                Settings {
                    timezone: bad.into(),
                    ..named("a")
                }
                .checked()
                .is_err(),
                "{bad}"
            );
        }
        Settings {
            language: "zh-Hant-TW".into(),
            timezone: "America/Argentina/Buenos_Aires".into(),
            ..named("a")
        }
        .checked()
        .unwrap();
    }

    #[test]
    fn keeps_the_list_and_deletes_only_its_own_data() {
        let folder = Folder::new();
        let manager = Manager::new(folder.0.join("app"), None);
        let first = manager.save(None, named("First")).unwrap();
        let second = manager.save(None, named("Second")).unwrap();
        manager
            .save(
                Some(&first),
                Settings {
                    note: "Note".into(),
                    ..named("Renamed")
                },
            )
            .unwrap();
        assert_eq!(manager.start(&first).unwrap_err(), NOT_INSTALLED);

        let outside = folder.0.join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("file"), "").unwrap();
        for id in [&first, &second] {
            fs::create_dir_all(manager.data_folder(id).unwrap()).unwrap();
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, manager.data_folder(&first).unwrap().join("link"))
            .unwrap();

        let manager = Manager::new(folder.0.join("app"), None);
        for bad in ["", "..", "../../outside", "abc"] {
            assert!(manager.delete(bad).is_err(), "{bad}");
        }
        manager.delete(&first).unwrap();
        assert!(!manager.data_folder(&first).unwrap().exists());
        assert!(manager.data_folder(&second).unwrap().exists());
        assert!(outside.join("file").exists());
        let names: Vec<_> = manager
            .list()
            .unwrap()
            .into_iter()
            .map(|state| state.browser.settings.name)
            .collect();
        assert_eq!(names, ["Second"]);

        // An id that someone changed in the file must not lead out of the folder.
        let list = folder.0.join("app/browsers.json");
        fs::write(&list, r#"[{"id":"../../outside","name":"x"}]"#).unwrap();
        assert!(manager.delete("../../outside").is_err());
        assert!(outside.join("file").exists());

        // A damaged list is reported and not overwritten.
        fs::write(&list, "{").unwrap();
        assert!(manager.save(None, named("Third")).is_err());
        assert_eq!(fs::read_to_string(&list).unwrap(), "{");
    }

    /// A website that sets two cookies and hears back what the page can read.
    fn website() -> (String, std::sync::mpsc::Receiver<String>) {
        use std::io::Read;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}/", listener.local_addr().unwrap());
        let (send, reports) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let send = send.clone();
                std::thread::spawn(move || {
                    let mut request = [0; 8192];
                    let size = stream.read(&mut request).unwrap_or(0);
                    let request = String::from_utf8_lossy(&request[..size]).into_owned();
                    let page = "<script>fetch('/report?' + [navigator.languages, Intl.DateTimeFormat().resolvedOptions().timeZone])</script>";
                    let cookies = if request.starts_with("GET / ") && !request.contains("kept=1") {
                        "set-cookie: kept=1; max-age=9999\r\nset-cookie: session=1\r\n"
                    } else {
                        ""
                    };
                    if request.starts_with("GET /report?") {
                        let _ = send.send(request);
                    }
                    let _ = write!(
                        stream,
                        "HTTP/1.1 200 OK\r\ncontent-type: text/html\r\n{cookies}content-length: {}\r\nconnection: close\r\n\r\n{page}",
                        page.len()
                    );
                });
            }
        });
        (address, reports)
    }

    #[cfg(unix)]
    #[test]
    fn finds_a_browser_whose_data_folder_is_not_ascii() {
        let data = Path::new("/tmp/数据/é");
        let mut other = Command::new("sh")
            .args([
                "-c",
                "sleep 30; true",
                "sh",
                &format!("--user-data-dir={}", data.display()),
            ])
            .spawn()
            .unwrap();
        let found = is_open(other.id(), data);
        other.kill().unwrap();
        other.wait().unwrap();
        assert!(found);
    }

    #[test]
    fn takes_only_the_session_variables_it_lacks() {
        let saved = br#"{"DISPLAY":":1","XAUTHORITY":"/a","PATH":"/evil"}"#;
        assert_eq!(
            missing_session(saved, |name| name == "XAUTHORITY"),
            [("DISPLAY", ":1".to_string())]
        );
        assert!(missing_session(b"", |_| false).is_empty());
    }

    /// Puts TextEdit or Notepad in front, as the program the user works in.
    #[cfg(target_os = "macos")]
    pub fn other_program_in_front() {
        Command::new("open")
            .args(["-a", "TextEdit"])
            .status()
            .unwrap();
    }

    /// Windows refuses this to a program in the background, unless it has just sent a key press. The key is F22: ALT
    /// opens the menu of Notepad, and nothing comes to the front while a menu is open.
    #[cfg(windows)]
    pub fn other_program_in_front() {
        // The last key press has to be in Notepad, as when a user works there: the program that got it may come to the
        // front.
        let script = "Add-Type 'using System; using System.Runtime.InteropServices; public class W { \
            [DllImport(\"user32.dll\")] public static extern void keybd_event(byte k, byte s, uint f, UIntPtr e); \
            [DllImport(\"user32.dll\")] public static extern bool SetForegroundWindow(IntPtr w); }'; \
            $w = (Get-Process notepad | Where-Object MainWindowHandle -ne 0 | Select-Object -First 1).MainWindowHandle; \
            [W]::keybd_event(0x85, 0, 0, [UIntPtr]::Zero); [W]::keybd_event(0x85, 0, 2, [UIntPtr]::Zero); \
            [void][W]::SetForegroundWindow($w); \
            [W]::keybd_event(0x85, 0, 0, [UIntPtr]::Zero); [W]::keybd_event(0x85, 0, 2, [UIntPtr]::Zero)";
        powershell().args(["-Command", script]).status().unwrap();
    }

    #[cfg(any(windows, target_os = "macos"))]
    pub fn report_focus(
        manager: &Manager,
        id: &str,
        front: fn() -> String,
    ) -> Vec<(&'static str, String, String)> {
        let port = manager
            .list()
            .unwrap()
            .iter()
            .find(|state| state.is(id))
            .and_then(|state| state.browser.port)
            .unwrap();
        let mut seen = Vec::new();
        for background in [false, true] {
            other_program_in_front();
            sleep(Duration::from_secs(2));
            let before = front();
            let label = if background {
                "Target.createTarget with background"
            } else {
                "Target.createTarget"
            };
            let params = json!({ "url": "about:blank", "background": background });
            // A slow computer can be busy for more than a second after its window came to the front.
            let asked = Instant::now();
            let mut socket = loop {
                match cdp(port) {
                    Some(socket) => break socket,
                    None if asked.elapsed() < START_LIMIT => sleep(STEP),
                    None => {
                        diagnose(manager, id, port);
                        panic!("{label}: the browser does not answer")
                    }
                }
            };
            println!("{label}: connected after {:?}", asked.elapsed());
            socket.get_ref().set_read_timeout(Some(STOP_LIMIT)).unwrap();
            assert!(
                ask(&mut socket, "Target.createTarget", params).is_some(),
                "{label} failed"
            );
            sleep(Duration::from_secs(2));
            let after = front();
            println!("{label}: front was {before}, then {after}");
            seen.push((label, before, after));
        }
        seen
    }

    #[cfg(any(windows, target_os = "macos"))]
    fn diagnose(manager: &Manager, id: &str, port: u16) {
        let shots =
            std::path::PathBuf::from(std::env::var_os("TABKOALA_SHOTS").unwrap_or_default());
        capture_screen(&shots.join("failed.png"));
        let record = fs::read_to_string(manager.folder.join("run").join(id));
        let pid = record
            .as_deref()
            .ok()
            .and_then(|text| text.split(' ').next());
        println!("record: {record:?}");
        for state in manager.list().unwrap() {
            println!(
                "manager sees port {:?}, running {:?}",
                state.browser.port, state.status
            );
        }
        let run = |name: &str, script: String| {
            println!("=== {name}");
            let _ = Command::new("sh").args(["-c", &script]).status();
        };
        let version = format!("http://127.0.0.1:{port}/json/version");
        for attempt in 0..2 {
            let asked = Instant::now();
            let reply = local_agent()
                .get(&version)
                .call()
                .map(|reply| reply.status());
            println!(
                "/json/version {attempt}: {reply:?} after {:?}",
                asked.elapsed()
            );
        }
        run(
            "curl",
            format!("curl -sS -m 30 -w '\\n%{{http_code}} in %{{time_total}} s\\n' {version} 2>&1"),
        );
        run("listening", format!("lsof -nP -iTCP:{port} 2>&1"));
        run(
            "front",
            "lsappinfo info -only name $(lsappinfo front)".into(),
        );
        run("processes", "ps -axww -o pid,ppid,pgid,stat,%cpu,%mem,etime,command | grep -i 'chrome' | grep -v grep | cut -c1-260".into());
        run(
            "load",
            "uptime; vm_stat | head -12; top -l 1 -n 10 -o cpu | tail -12".into(),
        );
        if let Some(pid) = pid {
            run(
                "sample",
                format!(
                    "sample {pid} 5 -file '{}' >/dev/null 2>&1; sed -n 1,160p '{0}'",
                    shots.join("sample.txt").display()
                ),
            );
        }
        run(
            "crash reports",
            "ls -l ~/Library/Logs/DiagnosticReports /Library/Logs/DiagnosticReports 2>&1".into(),
        );
        run(
            "browser stderr",
            format!(
                "tail -60 '{}'/browsers/*.stderr 2>&1",
                manager.folder.display()
            ),
        );
        println!("=== one minute later");
        sleep(Duration::from_secs(60));
        run(
            "curl again",
            format!("curl -sS -m 30 -w '\\n%{{http_code}} in %{{time_total}} s\\n' {version} 2>&1"),
        );
    }

    /// The whole screen as a picture, for a person to look at.
    pub fn capture_screen(file: &Path) {
        let status = if cfg!(target_os = "macos") {
            Command::new("screencapture").arg("-x").arg(file).status()
        } else if cfg!(windows) {
            let script = "Add-Type -AssemblyName System.Windows.Forms,System.Drawing; \
                $b = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds; \
                $i = New-Object System.Drawing.Bitmap $b.Width, $b.Height; \
                [System.Drawing.Graphics]::FromImage($i).CopyFromScreen(0, 0, 0, 0, $i.Size); \
                $i.Save($env:SHOT)";
            powershell()
                .args(["-Command", script])
                .env("SHOT", file)
                .status()
        } else {
            Command::new("import")
                .args(["-window", "root"])
                .arg(file)
                .status()
        };
        assert!(status.unwrap().success(), "no picture of the screen");
    }

    /// "front" if the small window of a question is on the screen and nothing covers it, or else what is wrong.
    pub fn question_window() -> String {
        #[cfg(windows)]
        unsafe {
            use windows_sys::Win32::Foundation::{POINT, RECT};
            use windows_sys::Win32::UI::WindowsAndMessaging::{
                FindWindowW, GA_ROOT, GetAncestor, GetWindowRect, IsWindowVisible, WindowFromPoint,
            };
            let title: Vec<u16> = "TabKoala\0".encode_utf16().collect();
            let window = FindWindowW(std::ptr::null(), title.as_ptr());
            if window.is_null() || IsWindowVisible(window) == 0 {
                return "there is no question window".into();
            }
            let mut at: RECT = std::mem::zeroed();
            GetWindowRect(window, &mut at);
            let middle = POINT {
                x: (at.left + at.right) / 2,
                y: (at.top + at.bottom) / 2,
            };
            if GetAncestor(WindowFromPoint(middle), GA_ROOT) == window {
                "front".into()
            } else {
                "covered".into()
            }
        }
        #[cfg(not(windows))]
        {
            let output = if cfg!(target_os = "macos") {
                let script = concat!(env!("CARGO_MANIFEST_DIR"), "/../test/question.swift");
                Command::new("swift").arg(script).output()
            } else {
                // The window manager lists the windows from back to front.
                let script = "question=$(xdotool search --onlyvisible --name '^TabKoala$' | head -n 1); \
                    [ -n \"$question\" ] || { echo there is no question window; exit; }; \
                    top=$(xprop -root _NET_CLIENT_LIST_STACKING | awk '{print $NF}'); \
                    if [ $((top)) -eq $((question)) ]; then echo front; else echo covered by $((top)); fi";
                Command::new("sh").args(["-c", script]).output()
            };
            String::from_utf8_lossy(&output.unwrap().stdout)
                .trim()
                .into()
        }
    }

    /// The window colour must not reach pages. It opens windows, so only CI runs it.
    #[test]
    #[ignore = "opens windows; CI runs it"]
    fn a_page_cannot_tell_the_window_colour() {
        const LOOK: &str = "(() => { \
            const colors = ['AccentColor', 'AccentColorText', 'ActiveText', 'ButtonFace', 'ButtonText', 'Canvas', \
                'CanvasText', 'Field', 'Highlight', 'HighlightText', 'LinkText', 'SelectedItem'].map((name) => { \
                const element = document.body.appendChild(document.createElement('p')); \
                element.style.color = name; \
                return [name, getComputedStyle(element).color]; \
            }); \
            const media = ['(prefers-color-scheme: dark)', '(prefers-contrast: more)', '(forced-colors: active)', \
                '(inverted-colors: inverted)', '(prefers-reduced-transparency: reduce)', '(display-mode: browser)'] \
                .map((query) => [query, matchMedia(query).matches]); \
            return JSON.stringify([colors, media]); \
        })()";
        let _alone = one_browser_test();
        let folder = Folder::new();
        let program = std::env::var_os("TABKOALA_BROWSER_PATH").expect("set TABKOALA_BROWSER_PATH");
        let mut manager = Manager::new(folder.0.clone(), Some(program.into()));
        let shots = std::env::var_os("TABKOALA_SHOTS").map(PathBuf::from);
        let mut seen = Vec::new();
        let mut problems = Vec::new();
        // Without a colour first, and each way a window is opened, so that a failure names the one that matters.
        for (number, (color, quiet)) in [
            ("", false),
            ("#c0392b", false),
            ("", true),
            ("#c0392b", true),
        ]
        .into_iter()
        .enumerate()
        {
            let case = format!("colour {color:?}, quiet {quiet}");
            manager.quiet = quiet;
            let settings = Settings {
                color: color.into(),
                ..named("Colour")
            };
            let id = manager.save(None, settings).unwrap();
            let begin = Instant::now();
            manager.start(&id).unwrap();
            println!("{case}: started after {:?}", begin.elapsed());
            if let Err(problem) = manager.ensure_page(&id) {
                sleep(Duration::from_secs(10));
                let again = manager.ensure_page(&id);
                problems.push(format!(
                    "{case}: {problem} After {:?}: {again:?}",
                    begin.elapsed()
                ));
            }
            println!("{case}: a page after {:?}", begin.elapsed());
            sleep(Duration::from_secs(3));
            if let Some(shots) = &shots {
                capture_screen(&shots.join(format!("colour-{number}.png")));
            }
            let port = manager.ready_port(&id).unwrap();
            if let Ok(Some(page)) = first_page(port) {
                let address = format!("ws://127.0.0.1:{port}/devtools/page/{}", page.id);
                let mut socket = socket(port, &address).unwrap();
                socket.get_ref().set_read_timeout(Some(STOP_LIMIT)).unwrap();
                let params = json!({ "expression": LOOK, "returnByValue": true });
                let reply = ask(&mut socket, "Runtime.evaluate", params).unwrap();
                seen.push(reply["result"]["value"].as_str().unwrap().to_string());
            }
            manager.stop(&id).unwrap();
        }
        assert!(problems.is_empty(), "{}", problems.join("\n"));
        println!("{}", seen[0]);
        assert!(
            seen.iter().all(|one| *one == seen[0]),
            "a page can tell the colour: {seen:#?}"
        );
    }

    #[test]
    fn keeps_the_settings_of_the_browser() {
        let folder = Folder::new();
        let data = folder.0.join("data");
        let file = data.join("Default").join("Preferences");
        set_preferences(&data, "de-DE").unwrap();
        assert!(fs::read_to_string(&file).unwrap().contains("de-DE,de"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(file.parent().unwrap())
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o700);
        }
        fs::write(&file, "{\"theirs\":").unwrap();
        set_preferences(&data, "ja-JP").unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "{\"theirs\":");
    }

    #[test]
    fn keeps_one_label_on_the_bookmarks_bar() {
        let folder = Folder::new();
        let file = folder.0.join("Default").join("Bookmarks");
        let names = || {
            let bookmarks: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
            bookmarks["roots"]["bookmark_bar"]["children"]
                .as_array()
                .unwrap()
                .iter()
                .map(|entry| entry["name"].as_str().unwrap().to_string())
                .collect::<Vec<_>>()
        };
        set_label(&folder.0, "Shop").unwrap();
        set_label(&folder.0, "Blog").unwrap();
        assert_eq!(names(), ["Blog"]);
        fs::write(
            &file,
            r#"{"roots":{"bookmark_bar":{"children":[{"name":"theirs"}]}}}"#,
        )
        .unwrap();
        set_label(&folder.0, "Blog").unwrap();
        assert_eq!(names(), ["Blog", "theirs"]);
        fs::write(&file, "{").unwrap();
        set_label(&folder.0, "Blog").unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "{");
    }

    #[cfg(unix)]
    #[test]
    fn ends_a_browser_that_it_cannot_record() {
        use std::os::unix::fs::PermissionsExt;
        let folder = Folder::new();
        let mark = folder.0.join("still-running");
        let program = folder.0.join("browser");
        fs::write(
            &program,
            format!("#!/bin/sh\nsleep 1; touch '{}'\n", mark.display()),
        )
        .unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
        let manager = Manager::new(folder.0.clone(), Some(program));
        let id = manager.save(None, named("First")).unwrap();
        // A folder where the record belongs.
        fs::create_dir_all(folder.0.join("run").join(&id).join("in-the-way")).unwrap();
        assert!(
            manager
                .start(&id)
                .unwrap_err()
                .contains("cannot be written")
        );
        sleep(Duration::from_secs(2));
        assert!(!mark.exists(), "the browser was left running");
    }

    /// The record names a process that this Manager did not start, which can be any program by now.
    #[cfg(windows)]
    #[test]
    fn does_not_end_a_process_it_did_not_start() {
        use std::os::windows::fs::OpenOptionsExt;
        let folder = Folder::new();
        let manager = Manager::new(folder.0.clone(), None);
        let id = manager.save(None, named("First")).unwrap();
        let data = manager.data_folder(&id).unwrap();
        fs::create_dir_all(&data).unwrap();
        let _lock = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .share_mode(1)
            .open(data.join("lockfile"))
            .unwrap();
        let mut other = Command::new("ping")
            .args(["-n", "60", "127.0.0.1"])
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        write_private(
            &folder.0.join("run").join(&id),
            format!("{} 9", other.id()).as_bytes(),
        )
        .unwrap();
        assert!(manager.stop(&id).is_err());
        assert!(
            other.try_wait().unwrap().is_none(),
            "the other program was ended"
        );
        other.kill().unwrap();
        other.wait().unwrap();
    }

    /// Needs TABKOALA_BROWSER_PATH. A browser that an AI starts has no window of its own, and it stays when the last one
    /// is closed.
    #[test]
    fn runs_a_browser_without_a_window_until_one_is_needed() {
        let _alone = one_browser_test();
        let watch = Watch::new("window on demand");
        let folder = Folder::new();
        let program = std::env::var_os("TABKOALA_BROWSER_PATH").expect("set TABKOALA_BROWSER_PATH");
        let mut manager = Manager::new(folder.0.clone(), Some(program.into()));
        manager.quiet = true;
        // On Windows a browser is closed through its window, so the test needs one.
        if cfg!(not(windows)) {
            manager.extra_args.push("--headless=new".into());
        }
        let id = manager.save(None, named("Quiet")).unwrap();
        watch.step("start");
        manager.ensure_started(&id).unwrap();
        let port = manager.ready_port(&id).unwrap();
        assert!(
            first_page(port).unwrap().is_none(),
            "the browser opened its own window"
        );
        for (what, open) in [
            (
                "a tool call",
                Manager::ensure_page as fn(&Manager, &str) -> _,
            ),
            ("Show", Manager::show),
        ] {
            watch.step(what);
            open(&manager, &id).unwrap();
            let page = first_page(port).unwrap().expect("no window was opened");
            local_agent()
                .get(format!("http://127.0.0.1:{port}/json/close/{}", page.id))
                .call()
                .unwrap();
            sleep(Duration::from_secs(1));
            assert!(first_page(port).unwrap().is_none());
        }
        watch.step("stop");
        manager.stop(&id).unwrap();
    }

    /// As Chrome holds its lock file.
    #[cfg(windows)]
    #[test]
    fn sees_a_browser_that_holds_its_lock_file() {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 1;
        let folder = Folder::new();
        let lock = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .share_mode(FILE_SHARE_READ)
            .open(folder.0.join("lockfile"))
            .unwrap();
        assert!(is_open(0, &folder.0));
        drop(lock);
        assert!(!is_open(0, &folder.0));
    }

    /// A crash can leave the record of a run and the browser's lock file behind.
    #[test]
    fn forgets_what_a_crash_left_behind() {
        let folder = Folder::new();
        let manager = Manager::new(folder.0.clone(), None);
        let id = manager.save(None, named("First")).unwrap();
        let data = manager.data_folder(&id).unwrap();
        fs::create_dir_all(&data).unwrap();
        fs::write(data.join("lockfile"), "").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("host-999999", data.join("SingletonLock")).unwrap();
        let record = folder.0.join("run").join(&id);
        // The id of this test stands for one that another program got after the browser ended.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        for pid in [std::process::id(), 999_999] {
            write_private(&record, format!("{pid} {port}").as_bytes()).unwrap();
            assert_eq!(manager.list().unwrap()[0].status, "stopped");
            assert!(!record.exists());
        }

        // The process of this browser, but its port does not answer long after the start.
        #[cfg(unix)]
        {
            let mut other = Command::new("sh")
                .args([
                    "-c",
                    "sleep 30; true",
                    "sh",
                    &format!("--user-data-dir={}", data.display()),
                ])
                .spawn()
                .unwrap();
            drop(listener);
            write_private(&record, format!("{} {port}", other.id()).as_bytes()).unwrap();
            assert_eq!(manager.list().unwrap()[0].status, "starting");
            let old = SystemTime::now() - START_LIMIT * 2;
            fs::File::options()
                .write(true)
                .open(&record)
                .unwrap()
                .set_modified(old)
                .unwrap();
            manager.running.lock().unwrap().clear();
            assert_eq!(manager.list().unwrap()[0].status, "stopped");
            assert!(!record.exists());
            other.kill().unwrap();
            other.wait().unwrap();
        }
    }

    /// Needs TABKOALA_BROWSER_PATH, which check.sh sets.
    #[test]
    fn runs_a_browser_and_keeps_its_cookies() {
        let _alone = one_browser_test();
        let watch = Watch::new("browser");
        let program = std::env::var_os("TABKOALA_BROWSER_PATH").expect("set TABKOALA_BROWSER_PATH");
        let folder = Folder::new();
        let (address, reports) = website();
        let open = || {
            let mut manager = Manager::new(folder.0.clone(), Some(program.clone().into()));
            manager.extra_args = vec![address.clone()];
            // On Windows a browser is closed through its window, so the test needs one.
            if cfg!(not(windows)) {
                manager.extra_args.push("--headless=new".into());
            }
            manager
        };
        let processes = || {
            let list = if cfg!(windows) {
                powershell()
                    .args(["-Command", "(Get-CimInstance Win32_Process).CommandLine"])
                    .output()
            } else {
                Command::new("ps").args(["-axww", "-o", "command"]).output()
            };
            let list = list.unwrap().stdout;
            let folder = folder.0.to_str().unwrap();
            let ours: Vec<String> = String::from_utf8_lossy(&list)
                .lines()
                .filter(|line| line.contains(folder))
                .map(String::from)
                .collect();
            ours
        };
        // Other processes of the browser, such as its crash handler, can end some seconds after it.
        let all_ended = || {
            let end = Instant::now() + Duration::from_secs(10);
            loop {
                let left = processes();
                if left.is_empty() {
                    break;
                }
                assert!(
                    Instant::now() < end,
                    "processes of the browser are left: {left:#?}"
                );
                sleep(Duration::from_millis(500));
            }
        };
        let status = |manager: &Manager| manager.list().unwrap()[0].status;
        let wait = Duration::from_secs(30);

        let manager = open();
        let settings = Settings {
            language: "de-DE".into(),
            timezone: "Asia/Tokyo".into(),
            ..named("First")
        };
        let id = manager.save(None, settings).unwrap();
        let other = manager.save(None, named("Second")).unwrap();
        watch.step("start the first browser");
        manager.start(&id).unwrap();
        assert_eq!(status(&manager), "running");
        assert!(manager.start(&id).unwrap_err().contains("already running"));
        assert!(manager.delete(&id).is_err());
        let report = reports.recv_timeout(wait).unwrap();
        println!("{}", report.lines().next().unwrap());
        assert!(report.starts_with("GET /report?de-DE,de,"), "{report}");
        // Chrome ignores TZ on Windows. The window says so.
        assert!(cfg!(windows) || report.contains(",Asia/Tokyo "), "{report}");
        assert!(!processes().is_empty());

        // Another process of the app, such as connect mode, sees the browser.
        watch.step("a second process looks");
        let endpoint = manager.list().unwrap()[0].endpoint.clone();
        let second = open();
        assert_eq!(status(&second), "running");
        assert_eq!(second.list().unwrap()[0].endpoint, endpoint);
        second.ensure_started(&id).unwrap();
        let port = read_record(&folder.0.join("run").join(&id));
        println!(
            "record {port:?}, port answers {}",
            port.is_some_and(|(_, port)| answers(port))
        );
        let after = status(&manager);
        assert_eq!(after, "running", "browser processes: {:?}", processes());

        // Two browsers run at the same time.
        watch.step("start and stop a second browser");
        second.start(&other).unwrap();
        assert!(
            manager
                .list()
                .unwrap()
                .iter()
                .all(|browser| browser.status == "running")
        );
        second.stop(&other).unwrap();

        // Two AI sessions can use their first tool at the same moment.
        watch.step("two first tool calls at once");
        std::thread::scope(|scope| {
            let both = [open(), open()].map(|manager| {
                let other = &other;
                scope.spawn(move || manager.ensure_started(other))
            });
            for one in both {
                one.join().unwrap().unwrap();
            }
        });
        manager.stop(&other).unwrap();

        watch.step("kill the browser and start it again");
        // A killed browser leaves its record behind. The next tool call of an AI starts it again.
        let other_process = open();
        let pid = read_record(&folder.0.join("run").join(&id)).unwrap().0;
        #[cfg(unix)]
        end_group(pid);
        #[cfg(windows)]
        signal(pid, true);
        sleep(Duration::from_secs(1));
        assert_eq!(status(&manager), "stopped");
        assert_eq!(status(&other_process), "stopped");
        while reports.try_recv().is_ok() {}
        manager.ensure_started(&id).unwrap();
        reports.recv_timeout(wait).unwrap();

        watch.step("stop");
        let before = Instant::now();
        manager.stop(&id).unwrap();
        println!("stopped after {:?}", before.elapsed());
        assert!(
            before.elapsed() < STOP_LIMIT,
            "the browser had to be killed"
        );
        assert_eq!(status(&manager), "stopped");
        all_ended();

        // After a restart of the app.
        watch.step("after a restart");
        let manager = open();
        while reports.try_recv().is_ok() {}
        manager.start(&id).unwrap();
        assert_eq!(manager.list().unwrap()[0].endpoint, endpoint);
        let report = reports.recv_timeout(wait).unwrap();
        assert!(
            report.contains("kept=1") && report.contains("session=1"),
            "{report}"
        );
        manager.stop(&id).unwrap();
        all_ended();

        // The request that stops a browser on Windows. Chrome 160 on macOS accepts it and then hangs, so the test only
        // checks that Stop still ends such a browser. On Windows, the first Stop of the test checks the request itself.
        let manager = open();
        while reports.try_recv().is_ok() {}
        manager.start(&id).unwrap();
        // A busy computer opens the port long before the browser answers.
        reports.recv_timeout(wait).unwrap();
        let port = manager.read().unwrap()[0].port.unwrap();
        quit_over_cdp(port).expect("the browser refused to quit");
        manager.stop(&id).unwrap();
        assert_eq!(status(&manager), "stopped");
        assert!(quit_over_cdp(port).is_none());
        all_ended();
    }
}
