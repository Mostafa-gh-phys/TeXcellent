#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // Prevent WebKitGTK 2.42+ DMABUF renderer bugs from blanking, corrupting,
    // or blurring HTML5 <canvas> PDF pages inside Linux AppImage builds.
    #[cfg(target_os = "linux")]
    {
        if std::env::var_os("WEBKIT_DISABLE_DMABUF_RENDERER").is_none() {
            std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
        }
    }

    texcellent_lib::run();
}
