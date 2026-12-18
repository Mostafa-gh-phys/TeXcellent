mod app_state;
mod server;
mod tex_engine;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tauri::{Manager, RunEvent, WebviewUrl, WebviewWindowBuilder, WindowEvent};
use tokio::sync::oneshot;

use crate::app_state::AppState;
use crate::server::build_router;

struct ServerShutdown(Arc<Mutex<Option<oneshot::Sender<()>>>>);

impl ServerShutdown {
    fn trigger(&self) {
        if let Ok(mut guard) = self.0.lock() {
            if let Some(tx) = guard.take() {
                let _ = tx.send(());
            }
        }
    }
}

fn resolve_dist_dir(app: &tauri::App) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(res_dir) = app.path().resource_dir() {
        candidates.push(res_dir.join("dist"));
        candidates.push(res_dir.join("_up_").join("dist"));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            candidates.push(exe_dir.join("dist"));
            candidates.push(exe_dir.join("resources").join("dist"));
            candidates.push(exe_dir.join("../Resources/dist"));
            candidates.push(exe_dir.join("../Resources/_up_/dist"));
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("dist"));
        candidates.push(cwd.join("../dist"));
    }
    candidates.into_iter().find(|p| p.join("index.html").is_file())
}

fn bind_preferred_port() -> (std::net::TcpListener, u16) {
    let preferred: SocketAddr = ([127, 0, 0, 1], 3000).into();
    let fallback: SocketAddr = ([127, 0, 0, 1], 0).into();
    let listener = std::net::TcpListener::bind(preferred)
        .or_else(|_| std::net::TcpListener::bind(fallback))
        .expect("Failed to bind local TeXcellent server port");
    listener
        .set_nonblocking(true)
        .expect("Failed to set listener non-blocking");
    let port = listener
        .local_addr()
        .expect("Failed to read bound port")
        .port();
    (listener, port)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let app = tauri::Builder::default()
        .setup(|app| {
            let dist_dir = resolve_dist_dir(app);
            let (std_listener, port) = bind_preferred_port();
            let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
            let shutdown_handle = ServerShutdown(Arc::new(Mutex::new(Some(shutdown_tx))));
            app.manage(ServerShutdown(Arc::clone(&shutdown_handle.0)));

            let state = AppState::new(dist_dir);
            let router = build_router(state);

            std::thread::Builder::new()
                .name("texcellent-http".to_string())
                .spawn(move || {
                    let rt = tokio::runtime::Builder::new_multi_thread()
                        .enable_all()
                        .build()
                        .expect("Failed to create Tokio runtime");
                    rt.block_on(async move {
                        let listener = tokio::net::TcpListener::from_std(std_listener)
                            .expect("Failed to convert TcpListener to Tokio");
                        let _ = axum::serve(listener, router)
                            .with_graceful_shutdown(async move {
                                let _ = shutdown_rx.await;
                            })
                            .await;
                    });
                })
                .expect("Failed to spawn embedded Rust backend thread");

            let url_str = format!("http://127.0.0.1:{port}");
            let parsed_url = tauri::Url::parse(&url_str).expect("Invalid local server URL");

            WebviewWindowBuilder::new(app, "main", WebviewUrl::External(parsed_url))
                .title("TeXcellent")
                .inner_size(1440.0, 920.0)
                .min_inner_size(960.0, 640.0)
                .build()?;

            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { .. } = event {
                if window.label() == "main" {
                    let app_handle = window.app_handle();
                    if let Some(shutdown) = app_handle.try_state::<ServerShutdown>() {
                        shutdown.trigger();
                    }
                    // Close any detached preview windows cleanly and exit process
                    for (label, w) in app_handle.webview_windows() {
                        if label != "main" {
                            let _ = w.destroy();
                        }
                    }
                    app_handle.exit(0);
                }
            }
        })
        .build(tauri::generate_context!())
        .expect("Failed to build TeXcellent Tauri application");

    app.run(|app_handle, event| match event {
        RunEvent::ExitRequested { .. } | RunEvent::Exit => {
            if let Some(shutdown) = app_handle.try_state::<ServerShutdown>() {
                shutdown.trigger();
            }
        }
        _ => {}
    });
}
