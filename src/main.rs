#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod ui;

use std::time::Duration;

use gpui_kit::*;

fn main() {
    let smoke_test = std::env::args().any(|a| a == "--smoke-test");
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            ui::init(cx);
            let options = WindowOptions {
                titlebar: Some(TitlebarOptions {
                    title: Some(concat!("CANopen Transceiver - v", env!("CARGO_PKG_VERSION")).into()),
                    ..Default::default()
                }),
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1180.), px(800.)),
                    cx,
                ))),
                app_id: Some("canopen-transceiver".into()),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                window.on_window_should_close(cx, |_, cx| {
                    cx.quit(); // closing the main window ends the app (and its plot windows)
                    true
                });
                cx.new(|cx| {
                    #[allow(unused_mut)]
                    let mut main = ui::Main::new(window, cx);
                    #[cfg(feature = "screenshot")]
                    if let Ok(prefix) = std::env::var("CANOPEN_SCREENSHOT") {
                        main.screenshot_tour(prefix, window, cx);
                    }
                    main
                })
            })
            .detach_and_log_err(cx);
            cx.activate(true);
            if smoke_test {
                // CI check of the packaged app: the UI starts and a bus opens, then quit.
                canopen_transceiver::bus::CanBus::open("virtual", "smoke-test", 0).expect("virtual bus");
                cx.spawn(async |cx| {
                    cx.background_executor().timer(Duration::from_secs(2)).await;
                    cx.update(|cx| cx.quit());
                })
                .detach();
            }
        });
}
