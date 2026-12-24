//! The password prompt and the document's properties.

use chrono::{DateTime, Local, Locale};
use rune::{El, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Dialog, Kit, TextInput};

use crate::app::{Open, PASSWORD_INPUT, PasswordPrompt, Popup, Viewer};
use crate::layout::CSS_UNITS;

/// How dates and sizes are written where the reader is.
pub struct Region {
    /// A language tag, such as `en-US`.
    pub locale: String,
    pub hours_24: bool,
}

pub fn view(s: &Viewer, region: &Region, k: &Kit, layer: &mut Vec<El>) {
    if let Some(prompt) = &s.password {
        password(prompt, k).build(k, layer);
    }
    if let (Some(Popup::Properties), Some(open)) = (s.popup, &s.doc) {
        properties(s, open, region, k).build(k, layer);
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

fn properties(s: &Viewer, open: &Open, region: &Region, k: &Kit) -> Dialog {
    let info = open.info.clone();
    let date = |seconds: i64| {
        let date = DateTime::from_timestamp(seconds, 0)?;
        Some(write_date(date.with_timezone(&Local), region))
    };
    let (w, h) = s.page_size(open.current);
    let (w, h) = (w / CSS_UNITS / 72.0, h / CSS_UNITS / 72.0);
    let rows: Vec<(&str, Option<String>)> = vec![
        ("File name", Some(open.name.clone())),
        ("File size", Some(file_size(open.doc.bytes().len()))),
        ("Title", info.title),
        ("Author", info.author),
        ("Subject", info.subject),
        ("Keywords", info.keywords),
        ("Created", info.created.and_then(date)),
        ("Modified", info.modified.and_then(date)),
        ("Creator", info.creator),
        ("PDF producer", info.producer),
        ("PDF version", Some(info.version.to_string())),
        ("Page count", Some(open.doc.page_count().to_string())),
        ("Page size", Some(paper(w, h, &region.locale))),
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

/// A date and time in the usual form.
fn write_date<Tz: chrono::TimeZone>(date: DateTime<Tz>, region: &Region) -> String
where
    Tz::Offset: std::fmt::Display,
{
    // "en-Latn-US" is "en_US" here, and a language alone won't do.
    let mut parts = region.locale.split(['-', '_']);
    let language = parts.next().unwrap_or_default();
    let country = parts.rfind(|p| p.len() == 2).unwrap_or_default();
    let locale =
        Locale::try_from(format!("{language}_{country}").as_str()).unwrap_or(Locale::POSIX);
    let time = if region.hours_24 {
        "%H:%M:%S"
    } else {
        "%-I:%M:%S %p"
    };
    date.format_localized(&format!("%x, {time}"), locale)
        .to_string()
}

/// A page size, given in inches, with the name of the paper if it has one. As `#parsePageSize` of
/// pdf.js's `web/pdf_document_properties.js`.
fn paper(w: f32, h: f32, locale: &str) -> String {
    /// In millimetres.
    const NAMES: [(&str, f32, f32); 5] = [
        ("Letter", 215.9, 279.4),
        ("Legal", 215.9, 355.6),
        ("A3", 297.0, 420.0),
        ("A4", 210.0, 297.0),
        ("A5", 148.0, 210.0),
    ];
    let (short, long) = (w.min(h) * 25.4, w.max(h) * 25.4);
    let name = NAMES
        .iter()
        .find(|(_, a, b)| (a - short).abs() < 0.5 && (b - long).abs() < 0.5)
        .map_or(String::new(), |(name, ..)| format!("{name}, "));
    let way = if w > h { "landscape" } else { "portrait" };
    let locale = locale.to_ascii_lowercase();
    let in_inches =
        ["en-us", "en-lr"].contains(&locale.as_str()) || locale.split('-').next() == Some("my");
    let round = |v: f32, places: f32| (v * places).round() / places;
    if in_inches {
        let (w, h) = (round(w, 100.0), round(h, 100.0));
        format!("{w} × {h} in ({name}{way})")
    } else {
        let (w, h) = (round(w * 25.4, 10.0), round(h * 25.4, 10.0));
        format!("{w} × {h} mm ({name}{way})")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn describes_files_and_paper() {
        assert_eq!(file_size(2048), "2.0 KB (2048 bytes)");
        assert_eq!(paper(8.5, 11.0, "en-US"), "8.5 × 11 in (Letter, portrait)");
        assert_eq!(
            paper(11.69, 8.27, "en-GB"),
            "296.9 × 210.1 mm (A4, landscape)"
        );
        assert_eq!(paper(1.0, 2.0, "de"), "25.4 × 50.8 mm (portrait)");
    }

    #[test]
    fn writes_dates_as_the_reader_does() {
        let date = DateTime::from_timestamp(1_589_452_215, 0).unwrap();
        let write = |locale: &str, hours_24| {
            let locale = locale.to_owned();
            write_date(date, &Region { locale, hours_24 })
        };
        assert_eq!(write("en-US", false), "05/14/2020, 10:30:15 AM");
        assert_eq!(write("de-DE", true), "14.05.2020, 10:30:15");
        assert_eq!(write("xx", true), "05/14/20, 10:30:15");
    }
}
