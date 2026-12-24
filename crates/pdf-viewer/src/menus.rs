//! The menu bar.

use rune::{App, MenuItem, Tx};

use crate::app::Viewer;
use crate::layout::Zoom;
use crate::view;

type Act = fn(&mut Viewer, &mut Tx);
/// Title, shortcut and what it does.
type Item = (&'static str, &'static str, Act);

pub fn install(mut app: App<Viewer>) -> App<Viewer> {
    let menus: [(&str, &[Item]); 4] = [
        (
            "File",
            &[
                ("Open…", "mod+o", |s, tx| s.ask_for_file(tx)),
                ("Save a Copy…", "mod+s", |s, tx| s.save_copy(tx)),
                ("Print…", "mod+p", |s, _| s.print()),
            ],
        ),
        (
            "Edit",
            &[
                ("Find…", "mod+f", |s, tx| s.open_find(tx)),
                ("Find Next", "mod+g", |s, tx| s.find_next(false, tx)),
                ("Find Previous", "shift+mod+g", |s, tx| {
                    s.find_next(true, tx)
                }),
            ],
        ),
        (
            "View",
            &[
                ("Zoom In", "mod+=", |s, tx| s.zoom_by(1, tx)),
                ("Zoom Out", "mod+-", |s, tx| s.zoom_by(-1, tx)),
                ("Automatic Zoom", "mod+0", |s, tx| {
                    s.set_zoom(Zoom::Auto, None, tx)
                }),
                ("Rotate Clockwise", "", |s, tx| s.rotate(true, tx)),
                ("Rotate Counterclockwise", "", |s, tx| s.rotate(false, tx)),
                ("Toggle Sidebar", "", view::toggle_sidebar),
                ("Caret Browsing", "", |s, tx| s.toggle_caret(tx)),
                ("Presentation Mode", "mod+alt+p", |s, tx| {
                    s.toggle_presentation(tx)
                }),
            ],
        ),
        (
            "Go",
            &[
                ("Back", "mod+[", |s, tx| s.go(-1, tx)),
                ("Forward", "mod+]", |s, tx| s.go(1, tx)),
                ("First Page", "", |s, tx| s.go_to_page(0, tx)),
                ("Last Page", "", |s, tx| s.go_to_page(usize::MAX, tx)),
            ],
        ),
    ];
    for (menu, items) in menus {
        for (title, shortcut, act) in items {
            let mut item = MenuItem::new(*title, *act).menu(menu);
            if let Ok(shortcut) = shortcut.parse() {
                // A dialog or text field that uses the key keeps it.
                item = item.key_equivalent(shortcut).keys_first();
            }
            app = app.menu_item(item);
        }
    }
    app
}
