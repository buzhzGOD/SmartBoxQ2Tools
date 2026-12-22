//! Нативный Rust-лаунчер Q2 Home. Код приложения находится в `app.rs` и `android_api.rs`.
//! На не-Android платформах крейт собирается пустым, чтобы не тянуть Android-зависимости.

#[cfg(target_os = "android")]
mod android_api;
#[cfg(target_os = "android")]
mod app;
#[cfg(any(target_os = "android", test))]
mod navigation;

#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
pub fn android_main(android_app: android_activity::AndroidApp) {
    use eframe::egui;
    use std::sync::atomic::{AtomicUsize, Ordering};
    static LOG_COUNT: AtomicUsize = AtomicUsize::new(0);
    struct Logger;
    impl log::Log for Logger {
        fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
            metadata.level() <= log::Level::Debug
        }
        fn log(&self, record: &log::Record<'_>) {
            let count = LOG_COUNT.fetch_add(1, Ordering::Relaxed);
            if count < 50 {
                eprintln!(
                    "[{}] {}: {}",
                    record.level(),
                    record.target(),
                    record.args()
                );
            }
        }
        fn flush(&self) {}
    }
    static LOGGER: Logger = Logger;
    let _ = log::set_logger(&LOGGER);
    log::set_max_level(log::LevelFilter::Warn);

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([1920.0, 1080.0]),
        android_app: Some(android_app.clone()),
        glow_options: eframe::egui_glow::GlowConfiguration {
            // На Q2 (Mali-400, OpenGL ES 2.0) нужен fallback-шейдер ES 1.00.
            shader_version: Some(eframe::egui_glow::ShaderVersion::Es100),
            ..Default::default()
        },
        ..Default::default()
    };
    let result = eframe::run_native(
        "Q2 Home",
        options,
        Box::new(move |creation_context| {
            Ok(Box::new(app::Q2App::new(creation_context, android_app)))
        }),
    );
    if let Err(error) = result {
        eprintln!("Q2 Home: ошибка запуска: {error}");
    }
}
