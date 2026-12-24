//! What a viewer has done in the background: opening a document, reading a page and drawing it.

use std::collections::HashSet;

use crate::{
    Attachment, Bitmap, Document, Field, Info, InitialView, Link, Note, PageAttachment, PageText,
    Region, Rotation, SearchText, Session, Structure,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shot {
    pub page: usize,
    /// Pixels per PDF point.
    pub scale: f32,
    pub rotation: Rotation,
    /// The part of the page to draw, or all of it.
    pub region: Option<Region>,
    pub colors: Option<PageColors>,
}

/// Two colours to draw pages in, instead of their own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageColors {
    pub text: [u8; 3],
    pub background: [u8; 3],
}

impl PageColors {
    /// Black becomes the text colour, white the background, and everything else falls between
    /// them by how light it is. As `addHCMFilter` of pdf.js's `src/display/dom_filter_factory.js`,
    /// but without rounding to six shades, which made small text ragged.
    fn apply(self, rgba: &mut [u8]) {
        let linear: [f32; 256] = std::array::from_fn(|i| {
            let v = i as f32 / 255.0;
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        });
        let shades: [[u8; 3]; 256] = std::array::from_fn(|i| {
            std::array::from_fn(|c| {
                let (from, to) = (f32::from(self.text[c]), f32::from(self.background[c]));
                (from + (to - from) * i as f32 / 255.0).round() as u8
            })
        });
        for pixel in rgba.as_chunks_mut::<4>().0 {
            let [r, g, b] = [pixel[0], pixel[1], pixel[2]].map(|v| linear[usize::from(v)]);
            let light = 0.2126 * r + 0.7152 * g + 0.0722 * b;
            pixel[..3].copy_from_slice(&shades[(light * 255.0).round() as usize]);
        }
    }
}

impl Session<'_> {
    pub fn draw(&self, shot: &Shot) -> Option<Bitmap> {
        let mut bitmap = self.render(shot.page, shot.scale, shot.rotation, shot.region)?;
        if let Some(colors) = shot.colors {
            colors.apply(&mut bitmap.rgba);
        }
        Some(bitmap)
    }
}

/// The number and generation of a layer.
pub type LayerId = (u32, i32);

/// A document and what it says about itself, all of which can take a while to work out.
pub struct Loaded {
    pub doc: Document,
    /// The document to draw, which may be a copy with other layers.
    pub shown: Document,
    pub info: Info,
    pub view: InitialView,
    pub labels: Option<Vec<String>>,
    pub lang: Option<String>,
    pub attachments: Vec<Attachment>,
    pub visible_layers: HashSet<LayerId>,
    pub radio_groups: Vec<Vec<LayerId>>,
    pub fingerprint: String,
}

impl Loaded {
    pub fn read(doc: Document) -> Self {
        let visible_layers = doc.visible_layers();
        Self {
            shown: doc.showing(&visible_layers).unwrap_or_else(|| doc.clone()),
            info: doc.info(),
            view: doc.initial_view(),
            labels: doc.labels(),
            lang: doc.language(),
            attachments: doc.attachments(),
            radio_groups: doc.radio_groups(),
            fingerprint: doc.fingerprint(),
            visible_layers,
            doc,
        }
    }
}

/// What can be read from a page without drawing it.
#[derive(Default)]
pub struct Contents {
    pub text: PageText,
    pub search: SearchText,
    pub links: Vec<Link>,
    pub notes: Vec<Note>,
    pub fields: Vec<Field>,
    pub files: Vec<PageAttachment>,
    /// For tagged documents.
    pub structure: Option<Structure>,
}

impl Contents {
    /// `text` is that of the page as it is drawn, with only some layers perhaps, for which a
    /// [`Session`] keeps what it needs.
    pub fn read(doc: &Document, page: usize, text: PageText) -> Self {
        let mut links = doc.links(page);
        links.extend(doc.inferred_links(&text, &links));
        Self {
            search: SearchText::new(text.text()),
            notes: doc.notes(page),
            fields: doc.fields(page),
            files: doc.page_attachments(page),
            structure: doc.structure(page, &text),
            links,
            text,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_colors_follow_lightness() {
        let colors = PageColors {
            text: [255, 255, 0],
            background: [0, 0, 32],
        };
        let mut rgba = [
            0, 0, 0, 255, 255, 255, 255, 255, 255, 0, 0, 255, 188, 188, 188, 255,
        ];
        colors.apply(&mut rgba);
        let red = [201, 201, 7, 255];
        let middle = [127, 127, 16, 255];
        assert_eq!(rgba[..4], [255, 255, 0, 255]);
        assert_eq!(rgba[4..8], [0, 0, 32, 255]);
        assert_eq!(rgba[8..12], red);
        assert_eq!(rgba[12..], middle);
    }
}
