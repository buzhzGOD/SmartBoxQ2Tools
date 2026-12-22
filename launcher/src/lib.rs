//! Нативный Rust-лаунчер Q2 Home. Код приложения находится в `app.rs` и `android_api.rs`.
//! На не-Android платформах крейт собирается пустым, чтобы не тянуть Android-зависимости.

#[cfg(target_os = "android")]
mod android_api;
#[cfg(target_os = "android")]
mod app;

#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
pub fn android_main(android_app: android_activity::AndroidApp) {
    use eframe::egui;

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([1920.0, 1080.0]),
        android_app: Some(android_app.clone()),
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
