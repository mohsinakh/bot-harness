//! The window around the harness. Everything the page asks for goes through `call`.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::sync::Arc;

use harness::api::App;
use harness::app::Harness;
use harness::home::Home;
use harness::net::Internet;
use serde_json::Value;
use tauri::{AppHandle, Manager, RunEvent, State, WebviewUrl, WebviewWindowBuilder, WindowEvent};
use tauri_plugin_dialog::DialogExt;

/// Runs on a thread of its own: a test of a connector may run a script, and scripts need a deep stack.
fn aside<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> impl std::future::Future<Output = Result<T, String>> {
    let (done, wait) = tauri::async_runtime::channel(1);
    let started = std::thread::Builder::new().stack_size(8 << 20).spawn(move || { let _ = done.blocking_send(work()); });
    async move {
        let mut wait = wait;
        started.map_err(|e| e.to_string())?;
        wait.recv().await.ok_or_else(|| "Something went wrong inside the app. The log has the details.".to_string())
    }
}

#[tauri::command]
async fn call(app: State<'_, App>, command: String, input: Value) -> Result<Value, String> {
    let app = app.inner().clone();
    aside(move || app.call(&command, input)).await?
}

#[tauri::command]
async fn pick_folder(handle: AppHandle) -> Result<Option<String>, String> {
    aside(move || handle.dialog().file().blocking_pick_folder().and_then(|f| f.into_path().ok()).map(|p| p.to_string_lossy().into_owned())).await
}

fn show(handle: &AppHandle) {
    if let Some(w) = handle.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

fn window(app: &tauri::App) -> tauri::Result<()> {
    let w = WebviewWindowBuilder::new(app, "main", WebviewUrl::default()).title("Bot Harness").inner_size(1180.0, 800.0).min_inner_size(480.0, 420.0)
        // The page is the app's own. Links open in the browser, through the `open` command.
        .on_navigation(|url| url.scheme() == "tauri" || url.host_str() == Some("tauri.localhost"));
    #[cfg(target_os = "macos")]
    let w = w.title_bar_style(tauri::TitleBarStyle::Overlay).hidden_title(true).traffic_light_position(tauri::LogicalPosition::new(16.0, 23.0));
    w.build()?;
    Ok(())
}

/// Closing the window only hides it, so there has to be a way back and a way out.
#[cfg(not(target_os = "macos"))]
fn tray(app: &tauri::App) -> tauri::Result<()> {
    use tauri::menu::{Menu, MenuItem};
    use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
    let menu = Menu::with_items(app, &[&MenuItem::with_id(app, "open", "Open Bot Harness", true, None::<&str>)?, &MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?])?;
    let mut icon = TrayIconBuilder::new().menu(&menu).show_menu_on_left_click(false).tooltip("Bot Harness")
        .on_menu_event(|app, e| if e.id() == "quit" { app.exit(0) } else { show(app) })
        .on_tray_icon_event(|tray, e| if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e { show(tray.app_handle()) });
    if let Some(image) = app.default_window_icon() {
        icon = icon.icon(image.clone());
    }
    icon.build(app)?;
    Ok(())
}

/// macOS slows down apps without a visible window, and schedules would come late.
#[cfg(target_os = "macos")]
fn stay_awake() {
    use objc2_foundation::{NSActivityOptions, NSProcessInfo, NSString};
    let why = NSString::from_str("Bots run at the times the user has set");
    std::mem::forget(NSProcessInfo::processInfo().beginActivityWithOptions_reason(NSActivityOptions::UserInitiatedAllowingIdleSystemSleep, &why));
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _, _| show(app)))
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![call, pick_folder])
        .setup(|app| {
            let open = |url: &str| tauri_plugin_opener::open_url(url, None::<&str>).map_err(|e| format!("The browser could not be opened: {e}"));
            let harness = App::new(Harness::with(Home::usual(), Arc::new(Internet::default()), chrono::Local::now, std::thread::sleep, open));
            app.manage(harness.clone());
            window(app)?;
            #[cfg(not(target_os = "macos"))]
            tray(app)?;
            #[cfg(target_os = "macos")]
            stay_awake();
            std::thread::Builder::new().stack_size(8 << 20).spawn(move || harness.start())?;
            Ok(())
        })
        .on_window_event(|w, e| if let WindowEvent::CloseRequested { api, .. } = e { // the schedules go on
            api.prevent_close();
            let _ = w.hide();
        })
        .build(tauri::generate_context!())
        .expect("the window opens")
        .run(|_handle, _event| {
            #[cfg(target_os = "macos")]
            if let RunEvent::Reopen { .. } = _event {
                show(_handle);
            }
            #[cfg(not(target_os = "macos"))]
            let _: Option<RunEvent> = None;
        });
}
