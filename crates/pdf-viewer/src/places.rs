//! Where the reader was in the documents opened last, to return there, as pdf.js's
//! `web/view_history.js`.
//!
//! Documents are known by a fingerprint of their contents. Neither their names nor where they are
//! is kept.

use std::fmt::Write as _;
use std::io;
use std::path::{Path, PathBuf};

use pdf_core::Rotation;

use crate::app::{Panel, Place};
use crate::layout::{MAX_ZOOM, MIN_ZOOM, Scroll, Spread, Zoom};

/// As many documents as pdf.js remembers.
const KEPT: usize = 20;

/// How a document was left.
#[derive(Clone, Debug, PartialEq)]
pub struct View {
    pub place: Place,
    pub zoom: Zoom,
    pub rotation: Rotation,
    pub panel: Option<Panel>,
    pub scroll: Scroll,
    pub spread: Spread,
}

/// The file they are kept in, or `None` if the system has no place for it.
pub fn file() -> Option<PathBuf> {
    let var = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty());
    let home = || var("HOME").map(PathBuf::from);
    let folder = if cfg!(target_os = "macos") {
        home()?.join("Library/Application Support")
    } else if cfg!(target_os = "windows") {
        PathBuf::from(var("LOCALAPPDATA")?)
    } else {
        match var("XDG_STATE_HOME") {
            Some(state) => PathBuf::from(state),
            None => home()?.join(".local/state"),
        }
    };
    Some(folder.join("PDF Viewer").join("places.txt"))
}

pub fn load(file: &Path, fingerprint: &str) -> Option<View> {
    let text = std::fs::read_to_string(file).ok()?;
    let line = text.lines().find(|l| is_of(l, fingerprint))?;
    parse(line)
}

/// Adds a document to the file, or updates it there.
pub fn save(file: &Path, fingerprint: &str, view: &View) -> io::Result<()> {
    // Read again each time, as other windows write to it too.
    let text = std::fs::read_to_string(file).unwrap_or_default();
    let others: Vec<&str> = text.lines().filter(|l| !is_of(l, fingerprint)).collect();
    let mut out = String::new();
    for line in &others[others.len().saturating_sub(KEPT - 1)..] {
        out += line;
        out.push('\n');
    }
    out += &write(fingerprint, view);
    if let Some(folder) = file.parent() {
        std::fs::create_dir_all(folder)?;
    }
    // Not in place, so that a crash can't leave half a file.
    let draft = file.with_extension(format!("{}.tmp", std::process::id()));
    std::fs::write(&draft, out)?;
    std::fs::rename(&draft, file)
}

fn is_of(line: &str, fingerprint: &str) -> bool {
    line.split(' ').next() == Some(fingerprint)
}

const ROTATIONS: [(&str, Rotation); 4] = [
    ("0", Rotation::None),
    ("90", Rotation::Quarter),
    ("180", Rotation::Half),
    ("270", Rotation::ThreeQuarter),
];
const PANELS: [(&str, Option<Panel>); 5] = [
    ("none", None),
    ("thumbnails", Some(Panel::Thumbnails)),
    ("outline", Some(Panel::Outline)),
    ("attachments", Some(Panel::Attachments)),
    ("layers", Some(Panel::Layers)),
];
const SCROLLS: [(&str, Scroll); 4] = [
    ("vertical", Scroll::Vertical),
    ("horizontal", Scroll::Horizontal),
    ("wrapped", Scroll::Wrapped),
    ("page", Scroll::Page),
];
const SPREADS: [(&str, Spread); 3] = [
    ("none", Spread::None),
    ("odd", Spread::Odd),
    ("even", Spread::Even),
];
const ZOOMS: [(&str, Zoom); 4] = [
    ("auto", Zoom::Auto),
    ("page-fit", Zoom::PageFit),
    ("page-width", Zoom::PageWidth),
    ("page-height", Zoom::PageHeight),
];

fn name<T: PartialEq>(names: &[(&'static str, T)], value: &T) -> &'static str {
    names
        .iter()
        .find(|(_, v)| v == value)
        .map_or("", |(name, _)| name)
}

fn named<T: Copy>(names: &[(&str, T)], name: &str) -> Option<T> {
    names.iter().find(|(n, _)| *n == name).map(|(_, v)| *v)
}

fn write(fingerprint: &str, view: &View) -> String {
    let zoom = match view.zoom {
        Zoom::Scale(scale) => scale.to_string(),
        zoom => name(&ZOOMS, &zoom).to_owned(),
    };
    let Place { page, x, y } = view.place;
    let mut out = format!("{fingerprint} page={} x={x} y={y} zoom={zoom}", page + 1);
    let _ = writeln!(
        out,
        " rotation={} panel={} scroll={} spread={}",
        name(&ROTATIONS, &view.rotation),
        name(&PANELS, &view.panel),
        name(&SCROLLS, &view.scroll),
        name(&SPREADS, &view.spread),
    );
    out
}

fn parse(line: &str) -> Option<View> {
    let value = |key: &str| {
        line.split(' ')
            .filter_map(|part| part.split_once('='))
            .find(|(k, _)| *k == key)
            .map(|(_, v)| v)
    };
    let number = |key: &str| value(key)?.parse::<f32>().ok().filter(|n| n.is_finite());
    let zoom = value("zoom")?;
    Some(View {
        place: Place {
            page: value("page")?.parse::<usize>().ok()?.checked_sub(1)?,
            x: number("x")?,
            y: number("y")?,
        },
        zoom: match named(&ZOOMS, zoom) {
            Some(zoom) => zoom,
            None => Zoom::Scale(number("zoom")?.clamp(MIN_ZOOM, MAX_ZOOM)),
        },
        rotation: named(&ROTATIONS, value("rotation")?)?,
        panel: named(&PANELS, value("panel")?)?,
        scroll: named(&SCROLLS, value("scroll")?)?,
        spread: named(&SPREADS, value("spread")?)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_last_twenty_documents() {
        let folder = std::env::temp_dir().join(format!("pdf-viewer-places-{}", std::process::id()));
        let file = folder.join("nested/places.txt");
        let view = |page: usize| View {
            place: Place {
                page,
                x: -0.05,
                y: 0.25,
            },
            zoom: if page.is_multiple_of(2) {
                Zoom::PageFit
            } else {
                Zoom::Scale(1.1)
            },
            rotation: Rotation::Quarter,
            panel: Some(Panel::Outline),
            scroll: Scroll::Wrapped,
            spread: Spread::Even,
        };
        assert_eq!(load(&file, "a0"), None);
        for i in 0..25 {
            save(&file, &format!("a{i}"), &view(i)).unwrap();
        }
        save(&file, "a5", &view(99)).unwrap();
        assert_eq!(load(&file, "a4"), None);
        assert_eq!(load(&file, "a5"), Some(view(99)));
        assert_eq!(load(&file, "a24"), Some(view(24)));
        assert_eq!(
            std::fs::read_to_string(&file).unwrap().lines().count(),
            KEPT
        );
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn ignores_what_it_does_not_understand() {
        assert_eq!(parse("a page=0 x=0 y=0 zoom=auto"), None);
        assert_eq!(parse("a page=2 x=NaN y=0 zoom=auto rotation=0"), None);
        assert_eq!(parse(""), None);
    }
}
