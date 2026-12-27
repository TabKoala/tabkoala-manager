#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod apps;
mod browsers;
mod connect;
mod download;
mod sign_in;

use apps::{App, AppState, Computer, Setup};
use browsers::{BrowserState, Manager, Settings};
use serde::Serialize;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use tauri::{AppHandle, Manager as _, ipc::Channel};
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
            browser_name: &manager.name(&id)?,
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

fn main() {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() == Some("mcp") {
        let code = connect::run(args.collect()).unwrap_or_else(|problem| {
            eprintln!("{problem}");
            1
        });
        std::process::exit(code);
    }
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.set_focus();
            }
        }))
        .plugin(tauri_plugin_opener::init())
        .manage(SignIn::default())
        .manage(Download::default())
        .manage(Settling::default())
        .setup(|app| {
            let browser = std::env::var_os("TABKOALA_BROWSER_PATH").filter(|path| !path.is_empty());
            let manager = Manager::new(app.path().app_data_dir()?, browser.map(Into::into));
            // If this fails, connecting an AI app says so.
            let _ = manager.save_for_connect();
            app.manage(manager);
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
            sign_out
        ])
        .run(tauri::generate_context!())
        .expect("TabKoala Manager could not start");
}
