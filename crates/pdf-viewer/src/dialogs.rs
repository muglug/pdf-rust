//! The password prompt and the document's properties.

use rune::{El, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Dialog, Kit, TextInput};

use crate::app::{Open, PASSWORD_INPUT, PasswordPrompt, Popup, Viewer};
use crate::layout::CSS_UNITS;

pub fn view(s: &Viewer, k: &Kit, layer: &mut Vec<El>) {
    if let Some(prompt) = &s.password {
        password(prompt, k).build(k, layer);
    }
    if let (Some(Popup::Properties), Some(open)) = (s.popup, &s.doc) {
        properties(s, open, k).build(k, layer);
    }
}

fn password(prompt: &PasswordPrompt, k: &Kit) -> Dialog {
    let message = if prompt.wrong {
        "Invalid password. Please try again.".into()
    } else {
        format!("Enter the password to open {}.", prompt.name)
    };
    Dialog::new("password", "Password Required")
        .open(true)
        .fit()
        .width(380.0)
        .on_close(|s: &mut Viewer| s.cancel_password())
        .child(
            col()
                .w_full()
                .px(16.0)
                .gap(8.0)
                .child(
                    text(message)
                        .key("password-message")
                        .role(if prompt.wrong { "alert" } else { "text" })
                        .font(k.ty.ui)
                        .color(if prompt.wrong {
                            k.c.danger.fg
                        } else {
                            k.c.text_muted
                        })
                        .wrap(),
                )
                .child(
                    TextInput::new(&prompt.edit)
                        .label("Password")
                        .secure()
                        .on_edit(|s: &mut Viewer| match &mut s.password {
                            Some(prompt) => &mut prompt.edit,
                            // The dialog has just closed; this edit goes nowhere.
                            None => &mut s.page_input,
                        })
                        .on_submit(|s: &mut Viewer, _: &mut Tx| s.submit_password())
                        .width(None)
                        .build(k)
                        .key(PASSWORD_INPUT),
                ),
        )
        .footer(
            row()
                .w_full()
                .gap(8.0)
                .justify_end()
                .child(
                    Button::new("Cancel")
                        .on_press(|s: &mut Viewer| s.cancel_password())
                        .build(k)
                        .key("password-cancel"),
                )
                .child(
                    Button::new("OK")
                        .variant(ButtonVariant::Contrast)
                        .on_press(|s: &mut Viewer| s.submit_password())
                        .build(k)
                        .key("password-ok"),
                ),
        )
}

fn properties(s: &Viewer, open: &Open, k: &Kit) -> Dialog {
    let info = open.doc.info();
    let (w, h) = s.page_size(open.current);
    let (w, h) = (w / CSS_UNITS / 72.0, h / CSS_UNITS / 72.0);
    let rows: Vec<(&str, Option<String>)> = vec![
        ("File name", Some(open.name.clone())),
        ("File size", Some(file_size(open.doc.bytes().len()))),
        ("Title", info.title),
        ("Author", info.author),
        ("Subject", info.subject),
        ("Keywords", info.keywords),
        ("Created", info.created),
        ("Modified", info.modified),
        ("Creator", info.creator),
        ("PDF producer", info.producer),
        ("PDF version", Some(info.version.to_string())),
        ("Page count", Some(open.doc.page_count().to_string())),
        ("Page size", Some(paper(w, h))),
        (
            "Fast web view",
            Some(if info.linearized { "Yes" } else { "No" }.into()),
        ),
    ];
    let mut table = col().w_full().px(16.0).pb(16.0).gap(6.0);
    for (name, value) in rows {
        table = table.child(
            row()
                .w_full()
                .gap(12.0)
                .items_start()
                .child(text(name).font(k.ty.ui).color(k.c.text_muted).w(110.0))
                .child(
                    text(
                        value
                            .filter(|v| !v.is_empty())
                            .unwrap_or_else(|| "–".into()),
                    )
                    .font(k.ty.ui)
                    .color(k.c.text_base)
                    .grow(1.0)
                    .min_w(0.0)
                    .wrap()
                    .selectable(true),
                ),
        );
    }
    Dialog::new("properties", "Document Properties")
        .open(true)
        .fit()
        .width(480.0)
        .on_close(|s: &mut Viewer| s.popup = None)
        .child(table)
}

fn file_size(bytes: usize) -> String {
    let kb = bytes as f64 / 1024.0;
    if kb < 1024.0 {
        format!("{kb:.1} KB ({bytes} bytes)")
    } else {
        format!("{:.1} MB ({bytes} bytes)", kb / 1024.0)
    }
}

/// A page size in inches, with the name of the paper if it has one.
fn paper(w: f32, h: f32) -> String {
    const NAMES: [(&str, f32, f32); 5] = [
        ("Letter", 8.5, 11.0),
        ("Legal", 8.5, 14.0),
        ("A3", 11.69, 16.54),
        ("A4", 8.27, 11.69),
        ("A5", 5.83, 8.27),
    ];
    let (short, long) = (w.min(h), w.max(h));
    let name = NAMES
        .iter()
        .find(|(_, a, b)| (a - short).abs() < 0.05 && (b - long).abs() < 0.05)
        .map_or(String::new(), |(name, ..)| format!("{name}, "));
    let way = if w > h { "landscape" } else { "portrait" };
    format!("{w:.2} × {h:.2} in ({name}{way})")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn describes_files_and_paper() {
        assert_eq!(file_size(2048), "2.0 KB (2048 bytes)");
        assert_eq!(paper(8.5, 11.0), "8.50 × 11.00 in (Letter, portrait)");
        assert_eq!(paper(11.69, 8.27), "11.69 × 8.27 in (A4, landscape)");
    }
}
