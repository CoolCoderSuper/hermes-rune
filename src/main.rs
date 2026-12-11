#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
#[cfg(windows)]
mod browser;
mod chat_source;
mod find;
mod gateway;
mod model_options;
#[cfg(windows)]
mod notifications;
mod sidebar_state;
mod transcript;
mod ui;

fn main() {
    #[cfg(windows)]
    let _notifications =
        notifications::init().inspect_err(|e| eprintln!("Windows notifications: {e}"));
    #[cfg(windows)]
    rune::set_app_icon_resource(1);
    #[cfg(not(windows))]
    if let Err(error) = rune::set_app_icon(ui::APP_ICON) {
        eprintln!("Hermes app icon: {error}");
    }

    let app = rune::App::new(rune::AppSpec {
        fonts: rune_theme_opencode::FONTS,
        families: ("Inter", "OpenMono"),
        setup: Some(app::setup),
        poll: Some(app::poll),
        on_key: Some(app::on_key),
        ..rune::AppSpec::new(
            "Hermes Desktop",
            (1260.0, 820.0),
            app::Desktop::new,
            ui::view,
        )
    })
    .titlebar(rune::Titlebar::new(ui::TITLEBAR_HEIGHT))
    .maximized(true);
    let handle = app.handle();
    app.on_window(move |window| {
        let window = window.clone();
        #[cfg(windows)]
        let app_handle = handle.clone();
        handle.update(move |desktop, _| {
            #[cfg(windows)]
            {
                desktop.app_handle = Some(app_handle);
            }
            desktop.bind_window(window);
        });
    })
    .run();
}
