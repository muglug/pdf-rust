//! A read-only PDF viewer: pdf.js's, on the Rune UI framework.

mod access;
mod app;
mod bars;
mod dialogs;
mod find;
mod glide;
mod icons;
mod layout;
mod menus;
mod places;
mod sidebar;
#[cfg(test)]
mod tests;
mod view;
#[cfg(target_arch = "wasm32")]
mod web;
mod worker;

#[cfg(not(target_arch = "wasm32"))]
use std::path::Path;

use rune::{App, AppSpec, Titlebar, Tx};

use app::Viewer;

fn main() {
    viewer().run();
}

fn viewer() -> App<Viewer> {
    let spec = AppSpec {
        min_size: Some((650.0, 360.0)),
        setup: Some(|s: &mut Viewer, waker| {
            s.set_waker(waker);
            #[cfg(target_arch = "wasm32")]
            {
                web::find_pointer();
                web::open_from_address(s);
            }
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(path) = rune::extra_args().first() {
                s.open_path(Path::new(path));
            }
        }),
        poll: Some(|s: &mut Viewer, _, tx: &mut Tx| s.poll(tx)),
        on_key: Some(view::on_key),
        ..AppSpec::new("PDF Viewer", (1100.0, 800.0), Viewer::new, view::view)
    };
    let mut app = App::new(spec)
        // The toolbar is the title bar, with the window's own buttons in it.
        .titlebar(Titlebar::new(view::TOOLBAR))
        .on_key_capture(view::on_key_capture)
        .on_close(|s, _| s.save_place())
        .on_quit(|s, _| s.save_place())
        .on_open_files(|s, files, tx| {
            if let Some(file) = files.first() {
                s.open_path(file);
                // It may be in the Dock.
                tx.focus_window("main");
            }
        });
    // Rune leaves the bounce at the ends of a scroll area off on macOS, where every browser and
    // so pdf.js has it. Elsewhere its defaults already follow the platform. From macOS 27 on,
    // `glide` does it instead, as Preview does there.
    if cfg!(target_os = "macos") {
        app = app.trackpad_momentum(true);
    }
    menus::install(app)
}
