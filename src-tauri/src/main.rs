#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod apps;
mod ask;
mod browsers;
mod connect;
mod download;
mod proof;
mod sign_in;

use apps::{App, AppState, Computer, Setup};
use browsers::{BrowserState, Manager, Settings};
use serde::Serialize;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;
use tauri::{
    AppHandle, LogicalSize, Manager as _, PhysicalPosition, WebviewUrl, WebviewWindowBuilder,
    ipc::Channel,
};
use tauri_plugin_opener::OpenerExt;

#[derive(Default)]
struct SignIn {
    /// Counts sign-ins. A sign-in stops when the number is no longer its own.
    current: AtomicU64,
    page: Mutex<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct State {
    browsers: Vec<BrowserState>,
    signed_in: bool,
    /// How much of the browser has arrived, in percent, while it is downloaded.
    download: Option<u8>,
}

/// Held while the settings of an AI app are changed, so that two changes do not write one file at once.
#[derive(Default)]
struct Settling(Mutex<()>);

impl Settling {
    fn wait(&self) -> std::sync::MutexGuard<'_, ()> {
        self.0.lock().unwrap_or_else(|error| error.into_inner())
    }
}

#[derive(Default)]
struct Download {
    percent: Mutex<Option<u8>>,
    /// Held while the browser is downloaded, so that it happens once.
    busy: Mutex<()>,
}

/// Downloads the browser if there is none yet.
fn ensure_browser(app: &AppHandle, manager: &Manager) -> Result<(), String> {
    let download = app.state::<Download>();
    let _busy = download
        .busy
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    if manager.program().is_some() {
        return Ok(());
    }
    let show = |percent| {
        *download
            .percent
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = percent
    };
    show(Some(0));
    let manifest = std::env::var("TABKOALA_DOWNLOAD_URL").unwrap_or(download::MANIFEST.into());
    let result = download::install(&manager.store, &manifest, |percent| show(Some(percent)));
    show(None);
    result.map(drop)
}

/// Commands wait for files, processes and the network, so they run outside the window's thread.
async fn run<T: Send + 'static>(
    app: AppHandle,
    work: impl FnOnce(&AppHandle, &Manager) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(move || work(&app, &app.state::<Manager>()))
        .await
        .map_err(|error| error.to_string())?
}

fn key_file(app: &AppHandle) -> Result<std::path::PathBuf, String> {
    let home = app.path().home_dir().map_err(|error| error.to_string())?;
    Ok(home.join(".tabkoala").join("key"))
}

#[tauri::command]
async fn get_state(app: AppHandle) -> Result<State, String> {
    run(app, |app, manager| {
        Ok(State {
            browsers: manager.list()?,
            signed_in: key_file(app)?.is_file(),
            download: *app
                .state::<Download>()
                .percent
                .lock()
                .unwrap_or_else(|error| error.into_inner()),
        })
    })
    .await
}

#[tauri::command]
async fn save_browser(
    app: AppHandle,
    id: Option<String>,
    settings: Settings,
) -> Result<(), String> {
    run(app, move |_, manager| {
        manager.save(id.as_deref(), settings).map(drop)
    })
    .await
}

#[tauri::command]
async fn delete_browser(app: AppHandle, id: String) -> Result<(), String> {
    run(app, move |app, manager| {
        let settling = app.state::<Settling>();
        let _settling = settling.wait();
        if manager
            .list()?
            .iter()
            .any(|browser| browser.is(&id) && browser.status != "stopped")
        {
            return Err("Stop this browser before you delete it.".into());
        }
        Computer::this().disconnect_all(&id)?;
        manager.delete(&id)
    })
    .await
}

#[tauri::command]
async fn start_browser(app: AppHandle, id: String) -> Result<(), String> {
    run(app, move |app, manager| {
        ensure_browser(app, manager)?;
        manager.start(&id)
    })
    .await
}

#[tauri::command]
async fn stop_browser(app: AppHandle, id: String) -> Result<(), String> {
    run(app, move |_, manager| manager.stop(&id)).await
}

#[tauri::command]
async fn show_browser(app: AppHandle, id: String) -> Result<(), String> {
    run(app, move |_, manager| manager.show(&id)).await
}

#[tauri::command]
async fn list_apps(app: AppHandle, id: String) -> Result<Vec<AppState>, String> {
    run(app, move |_, _| {
        Ok(Computer::this().apps(&id, apps::this_program().ok().as_deref()))
    })
    .await
}

#[tauri::command]
async fn connect_app(app: AppHandle, id: String, client: App) -> Result<(), String> {
    run(app, move |app, manager| {
        let program = apps::this_program()?;
        let data = app
            .path()
            .app_data_dir()
            .map_err(|error| error.to_string())?;
        manager.save_for_connect()?;
        // A missing Node.js is reported before the long download of the browser.
        Computer::this().download_server()?;
        ensure_browser(app, manager)?;
        let settling = app.state::<Settling>();
        let _settling = settling.wait();
        let setup = Setup {
            browser_id: &id,
            browser_name: &manager.settings(&id)?.name,
            program: &program,
            data: &data,
        };
        Computer::this().connect(client, &setup)
    })
    .await
}

#[tauri::command]
async fn disconnect_app(app: AppHandle, id: String, client: App) -> Result<(), String> {
    run(app, move |app, _| {
        let settling = app.state::<Settling>();
        let _settling = settling.wait();
        Computer::this().disconnect(client, &id)
    })
    .await
}

#[tauri::command]
async fn sign_in(app: AppHandle, on_code: Channel<String>) -> Result<(), String> {
    run(app, move |app, _| {
        let state = app.state::<SignIn>();
        let current = &state.current;
        let own = current.fetch_add(1, Ordering::SeqCst) + 1;
        let api = std::env::var("TABKOALA_API_URL").unwrap_or("https://api.tabkoala.com".into());
        sign_in::sign_in(
            &api,
            &key_file(app)?,
            |code, page| {
                *state.page.lock().unwrap() = page.into();
                on_code
                    .send(code.into())
                    .map_err(|error| error.to_string())?;
                // If this fails, the window has a button to try again.
                let _ = app.opener().open_url(page, None::<&str>);
                Ok(())
            },
            || current.load(Ordering::SeqCst) == own,
        )
        .map_err(|error| format!("Sign-in failed: {error}"))
    })
    .await
}

#[tauri::command]
fn cancel_sign_in(state: tauri::State<SignIn>) {
    state.current.fetch_add(1, Ordering::SeqCst);
}

/// The window does not choose the address. It is the one the server gave and sign_in checked.
#[tauri::command]
fn open_sign_in_page(app: AppHandle, state: tauri::State<SignIn>) -> Result<(), String> {
    let page = state.page.lock().unwrap().clone();
    app.opener()
        .open_url(page, None::<&str>)
        .map_err(|error| error.to_string())
}

#[tauri::command]
async fn sign_out(app: AppHandle) -> Result<(), String> {
    run(app, |app, _| match std::fs::remove_file(key_file(app)?) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            Err(format!("The API key could not be deleted: {error}"))
        }
        _ => Ok(()),
    })
    .await
}

#[tauri::command]
async fn list_records(app: AppHandle, id: String) -> Result<Vec<proof::Record>, String> {
    run(app, move |_, manager| proof::list(manager.folder(), &id)).await
}

#[tauri::command]
async fn record_picture(
    app: AppHandle,
    id: String,
    name: String,
) -> Result<Option<String>, String> {
    run(app, move |_, manager| {
        proof::picture(manager.folder(), &id, &name)
    })
    .await
}

#[tauri::command]
async fn delete_records(app: AppHandle, id: String, name: Option<String>) -> Result<(), String> {
    run(app, move |_, manager| {
        proof::delete(manager.folder(), &id, name.as_deref())
    })
    .await
}

#[derive(Serialize)]
struct Question {
    id: String,
    browser: String,
    name: String,
    color: String,
    reason: String,
}

/// The oldest request that waits for an answer.
#[tauri::command]
async fn get_question(app: AppHandle) -> Result<Option<Question>, String> {
    run(app, |_, manager| {
        let Some(request) = ask::waiting(manager.folder()).into_iter().next() else {
            return Ok(None);
        };
        let settings = manager.settings(&request.browser)?;
        Ok(Some(Question {
            id: request.id,
            browser: request.browser,
            name: settings.name,
            color: settings.color,
            reason: request.reason,
        }))
    })
    .await
}

#[tauri::command]
async fn answer_question(app: AppHandle, id: String, done: bool) -> Result<(), String> {
    run(app, move |_, manager| {
        ask::answer(manager.folder(), &id, done)
    })
    .await
}

/// Set when the user opens the main window. A Manager that was started only to ask never does, and ends with the last
/// question.
#[derive(Default)]
struct Opened(AtomicBool);

/// Away from the address bar, which the person reads before typing a password.
fn to_lower_right(window: &tauri::WebviewWindow) {
    let Ok(Some(screen)) = window.primary_monitor() else {
        return;
    };
    let area = screen.work_area();
    // The window with its title bar and a margin.
    let size = LogicalSize::new(376.0, 272.0).to_physical::<i32>(screen.scale_factor());
    let at = PhysicalPosition::new(
        area.position.x + area.size.width as i32 - size.width,
        area.position.y + area.size.height as i32 - size.height,
    );
    if let Err(error) = window.set_position(at) {
        eprintln!("The question could not be moved: {error}");
    }
}

/// Brings the browser of each new request to the front, once, and shows the question in a small window that stays on
/// top and does not take the focus.
fn watch_questions(app: AppHandle) {
    let mut shown = 0;
    loop {
        std::thread::sleep(Duration::from_millis(500));
        let manager = app.state::<Manager>();
        let first = ask::waiting(manager.folder()).into_iter().next();
        let window = app.get_webview_window("ask");
        match first {
            Some(request) if request.asked != shown => {
                // The window of the question comes first, so that the browser is the last to take the focus.
                if window.is_none() {
                    let built = WebviewWindowBuilder::new(&app, "ask", WebviewUrl::default())
                        .title("TabKoala")
                        .inner_size(360.0, 220.0)
                        .resizable(false)
                        .closable(false)
                        .always_on_top(true)
                        .focused(false)
                        .build();
                    match built {
                        Ok(window) => to_lower_right(&window),
                        Err(error) => {
                            eprintln!("The question could not be shown: {error}");
                            continue;
                        }
                    }
                }
                if let Err(problem) = manager.show(&request.browser) {
                    eprintln!("{problem}");
                }
                shown = request.asked;
            }
            Some(_) => {}
            None => {
                shown = 0;
                if let Some(window) = window {
                    let _ = window.destroy();
                }
                if !app.state::<Opened>().0.load(Ordering::SeqCst) {
                    eprintln!("No question is left, so it ends.");
                    app.exit(0);
                }
            }
        }
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let first = args.next();
    // Connect mode starts the Manager with this to show a question. Its main window then stays closed.
    let asked: Option<PathBuf> = (first.as_deref() == Some("--asked"))
        .then(|| args.next().map(Into::into))
        .flatten();
    if first.as_deref() == Some("mcp") {
        let code = connect::run(args.collect()).unwrap_or_else(|problem| {
            eprintln!("{problem}");
            1
        });
        std::process::exit(code);
    }
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, args, _| {
            let window = app.get_webview_window("main");
            if let Some(window) = window.filter(|_| !args.iter().any(|arg| arg == "--asked")) {
                app.state::<Opened>().0.store(true, Ordering::SeqCst);
                let _ = window.show();
                let _ = window.set_focus();
            }
        }))
        .plugin(tauri_plugin_opener::init())
        .manage(SignIn::default())
        .manage(Download::default())
        .manage(Settling::default())
        .manage(Opened::default())
        .setup(move |app| {
            let browser = std::env::var_os("TABKOALA_BROWSER_PATH").filter(|path| !path.is_empty());
            let folder = match &asked {
                Some(folder) => folder.clone(),
                None => app.path().app_data_dir()?,
            };
            if let (None, Some(main)) = (&asked, app.get_webview_window("main")) {
                main.show()?;
                app.state::<Opened>().0.store(true, Ordering::SeqCst);
            }
            // Kept until the Manager ends.
            app.manage(ask::keep_manager_lock(&folder));
            if asked.is_some() {
                eprintln!("Started to show a question.");
            }
            proof::prune_all(&folder);
            let manager = Manager::new(folder, browser.map(Into::into));
            // If this fails, connecting an AI app says so.
            let _ = manager.save_for_connect();
            app.manage(manager);
            let handle = app.handle().clone();
            std::thread::spawn(move || watch_questions(handle));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_state,
            save_browser,
            delete_browser,
            start_browser,
            stop_browser,
            show_browser,
            list_apps,
            connect_app,
            disconnect_app,
            sign_in,
            cancel_sign_in,
            open_sign_in_page,
            sign_out,
            get_question,
            answer_question,
            list_records,
            record_picture,
            delete_records
        ])
        .run(tauri::generate_context!())
        .expect("TabKoala Manager could not start");
}
