// ABOUTME: fhir-pipes-desktop: a window that runs `fhir-pipes export` and shows its output.
// ABOUTME: Started directly, or as `fhir-pipes desktop` when installed next to fhir-pipes.

mod export;
mod server_form;
mod servers;
mod window;

use gpui_kit::{
    App, AppContext, Bounds, TaskExt as _, TitlebarOptions, WindowBounds, WindowOptions, px, size,
};

fn main() {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(|cx: &mut App| {
            gpui_kit::init(cx);
            cx.on_window_closed(|cx, _| cx.quit()).detach();
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(760.), px(700.)),
                    cx,
                ))),
                titlebar: Some(TitlebarOptions {
                    title: Some("FHIR Pipes".into()),
                    ..Default::default()
                }),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| window::ExportWindow::new(&servers::settings_dir(), window, cx))
            })
            .detach_and_log_err(cx);
            cx.activate(true);
        });
}
