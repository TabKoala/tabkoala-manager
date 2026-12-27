fn main() {
    // Listing the commands makes each one need a permission in capabilities/main.json.
    let commands = tauri_build::AppManifest::new().commands(&[
        "get_state",
        "save_browser",
        "delete_browser",
        "start_browser",
        "stop_browser",
        "show_browser",
        "list_apps",
        "connect_app",
        "disconnect_app",
        "sign_in",
        "cancel_sign_in",
        "open_sign_in_page",
        "sign_out",
        "get_question",
        "answer_question",
        "list_records",
        "record_picture",
        "delete_records",
    ]);
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(commands)).unwrap();
}
