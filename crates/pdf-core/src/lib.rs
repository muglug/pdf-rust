//! A read-only PDF document model.
//!
//! Parsing and rasterisation come from [`hayro`]. This crate adds what a viewer needs on top:
//! text with per-character geometry, search, the outline, links, page labels, attachments and
//! optional-content layers. It knows nothing about any UI.

mod appearance;
mod attachments;
mod dest;
mod document;
mod geom;
mod labels;
mod layers;
mod links;
mod outline;
mod render;
mod search;
mod strings;
mod text;
mod tree;

pub use attachments::Attachment;
pub use dest::{Action, DestKind, Destination, NamedAction};
pub use document::{Document, Info, InitialView, OpenError, PageInfo, PageLayout, SidebarMode};
pub use geom::{Rect, Rotation};
pub use layers::Layer;
pub use links::{Link, Note};
pub use outline::OutlineItem;
pub use render::{Bitmap, Region, Session};
pub use search::{Match, SearchOptions, SearchText};
pub use text::PageText;
