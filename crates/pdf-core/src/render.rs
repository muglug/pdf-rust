//! Rasterising pages and reading their text.

use std::sync::Arc;

use hayro::hayro_interpret::font::{FontData, FontQuery};
use hayro::hayro_interpret::util::TransformExt;
use hayro::hayro_interpret::{
    Context, InterpreterCache, InterpreterSettings, RenderContent, interpret_page,
};
use hayro::kurbo::{Affine, Rect as KRect};
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::vello_cpu::{Pixmap, RasterizerSettings, RenderContext, Resources, TargetInit};
use hayro::{RenderCache, RenderSettings, render_into};

use crate::document::Document;
use crate::geom::Rotation;
use crate::text::{PageText, TextDevice};

/// An opaque RGBA8 image, top row first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bitmap {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// The part of the scaled, rotated page to draw, in pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Region {
    pub x: u32,
    pub y: u32,
    pub width: u16,
    pub height: u16,
}

/// Draws pages of one document, reusing decoded fonts and glyphs between them.
///
/// Not `Send`: give each worker thread its own.
pub struct Session<'a> {
    doc: &'a Document,
    cache: RenderCache<'a>,
    settings: InterpreterSettings,
}

impl<'a> Session<'a> {
    pub fn new(doc: &'a Document) -> Self {
        Self {
            doc,
            cache: RenderCache::new(),
            settings: InterpreterSettings {
                font_resolver: Arc::new(resolve_font),
                ..InterpreterSettings::default()
            },
        }
    }

    /// The size in pixels of a whole page at `scale` pixels per point.
    pub fn page_size(&self, page: usize, scale: f32, rotation: Rotation) -> Option<(u32, u32)> {
        let info = self.doc.page(page)?;
        let (w, h) = rotation.size((info.width, info.height));
        let pixels = |v: f32| (v * scale).round().max(1.0) as u32;
        Some((pixels(w), pixels(h)))
    }

    /// Draws a page, or part of it, on white.
    pub fn render(
        &self,
        page: usize,
        scale: f32,
        rotation: Rotation,
        region: Option<Region>,
    ) -> Option<Bitmap> {
        let raw = self.doc.raw_page(page)?;
        let (full_w, full_h) = self.page_size(page, scale, rotation)?;
        let region = match region {
            Some(region) => region,
            None => Region {
                x: 0,
                y: 0,
                width: u16::try_from(full_w).ok()?,
                height: u16::try_from(full_h).ok()?,
            },
        };
        if region.width == 0 || region.height == 0 {
            return None;
        }

        let (w, h) = raw.render_dimensions();
        let (rotated_w, rotated_h) = rotation.size((w, h));
        // The pixel size is rounded, so stretch by under a pixel to leave no white edge.
        let fit = Affine::scale_non_uniform(
            f64::from(full_w) / f64::from(rotated_w),
            f64::from(full_h) / f64::from(rotated_h),
        );
        let transform = Affine::translate((-f64::from(region.x), -f64::from(region.y)))
            * fit
            * rotation.affine((f64::from(w), f64::from(h)))
            * raw.initial_transform(true).to_kurbo();

        let mut ctx = RenderContext::new(region.width, region.height);
        render_into(
            raw,
            &self.cache,
            &self.settings,
            &RenderSettings::default(),
            &mut ctx,
            transform,
        );
        if let Some(raw) = self.doc.overlay(page).and_then(|o| o.raw_page(0)) {
            render_into(
                raw,
                &RenderCache::new(),
                &self.settings,
                &RenderSettings::default(),
                &mut ctx,
                transform,
            );
        }
        ctx.flush();
        let mut pixmap = Pixmap::new(region.width, region.height);
        ctx.render_with(
            &mut pixmap,
            &mut Resources::default(),
            RasterizerSettings {
                target_init: TargetInit::Clear(WHITE),
                ..Default::default()
            },
        );
        // Opaque, so premultiplied and straight alpha are the same bytes.
        Some(Bitmap {
            width: region.width.into(),
            height: region.height.into(),
            rgba: pixmap.data_as_u8_slice().to_vec(),
        })
    }

    /// The page's own text. As in pdf.js, text drawn by annotations isn't part of it.
    pub fn text(&self, page: usize) -> Option<PageText> {
        let raw = self.doc.raw_page(page)?;
        let (w, h) = raw.render_dimensions();
        let mut context = Context::new(
            raw.initial_transform(true).to_kurbo(),
            KRect::new(0.0, 0.0, f64::from(w), f64::from(h)),
            &InterpreterCache::new(),
            self.doc.pdf().xref(),
            InterpreterSettings {
                render_content: RenderContent::PAGE,
                ..self.settings.clone()
            },
        );
        let mut device = TextDevice::default();
        interpret_page(raw, &mut context, &mut device);
        Some(device.finish())
    }
}

/// Fonts for text whose own font isn't embedded: the built-in standard fonts, or for Chinese,
/// Japanese and Korean a system font, because the built-in ones have no such glyphs.
fn resolve_font(query: &FontQuery) -> Option<(FontData, u32)> {
    match query {
        FontQuery::Standard(font) => Some(font.font_data()),
        FontQuery::Fallback(fallback) => fallback
            .character_collection
            .as_ref()
            .and_then(|collection| system_cjk_font(&collection.family, fallback.is_bold))
            .or_else(|| Some(fallback.pick_standard_font().font_data())),
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn system_cjk_font(
    family: &hayro::hayro_interpret::hayro_cmap::CidFamily,
    bold: bool,
) -> Option<(FontData, u32)> {
    use hayro::hayro_interpret::hayro_cmap::CidFamily;
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};

    // (path, index of the face inside the collection)
    let candidates: &[(&'static str, u32)] = match (family, bold) {
        (CidFamily::AdobeJapan1, false) => &[
            ("/System/Library/Fonts/ヒラギノ角ゴシック W3.ttc", 0),
            ("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc", 0),
            ("C:\\Windows\\Fonts\\YuGothM.ttc", 0),
        ],
        (CidFamily::AdobeJapan1, true) => &[
            ("/System/Library/Fonts/ヒラギノ角ゴシック W6.ttc", 0),
            ("/usr/share/fonts/opentype/noto/NotoSansCJK-Bold.ttc", 0),
            ("C:\\Windows\\Fonts\\YuGothB.ttc", 0),
        ],
        (CidFamily::AdobeKorea1, _) => &[
            ("/System/Library/Fonts/AppleSDGothicNeo.ttc", 0),
            ("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc", 1),
            ("C:\\Windows\\Fonts\\malgun.ttf", 0),
        ],
        (CidFamily::AdobeGB1, _) => &[
            ("/System/Library/Fonts/Hiragino Sans GB.ttc", 0),
            ("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc", 2),
            ("C:\\Windows\\Fonts\\msyh.ttc", 0),
        ],
        (CidFamily::AdobeCNS1, _) => &[
            ("/System/Library/Fonts/Hiragino Sans GB.ttc", 0),
            ("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc", 3),
            ("C:\\Windows\\Fonts\\msjh.ttc", 0),
        ],
        _ => return None,
    };

    static LOADED: OnceLock<Mutex<HashMap<&'static str, Option<FontData>>>> = OnceLock::new();
    let mut loaded = LOADED.get_or_init(Mutex::default).lock().ok()?;
    candidates.iter().find_map(|&(path, index)| {
        let data = loaded.entry(path).or_insert_with(|| {
            std::fs::read(path)
                .ok()
                .map(|bytes| Arc::new(bytes) as FontData)
        });
        Some((data.clone()?, index))
    })
}

#[cfg(target_arch = "wasm32")]
fn system_cjk_font(
    _: &hayro::hayro_interpret::hayro_cmap::CidFamily,
    _: bool,
) -> Option<(FontData, u32)> {
    None
}
