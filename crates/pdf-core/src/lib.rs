//! A read-only PDF document model.
//!
//! Parsing and rasterisation come from [`hayro`]. This crate adds what a viewer needs on top:
//! text with per-character geometry, search, the outline, links, page labels, attachments and
//! optional-content layers. It knows nothing about any UI.

mod appearance;
mod attachments;
mod decrypted;
mod dest;
mod document;
mod encryption;
mod fields;
mod geom;
mod labels;
mod layers;
mod links;
mod mathml;
mod metadata;
mod outline;
mod render;
mod repairs;
mod search;
mod strings;
mod structure;
mod text;
mod tree;
mod update;
mod work;

pub use attachments::{Attachment, PageAttachment};
pub use dest::{Action, DestKind, Destination, LayerChange, NamedAction, SetLayers};
pub use document::{Document, Info, InitialView, OpenError, PageInfo, PageLayout, SidebarMode};
pub use fields::{Field, FieldKind};
pub use geom::{Rect, Rotation};
pub use layers::Layer;
pub use links::{Link, Note};
pub use outline::OutlineItem;
pub use render::{Bitmap, Region, Session};
pub use search::{Match, SearchOptions, SearchText};
pub use structure::{Child, Element, Id, Scope, Structure, TableInfo};
pub use text::PageText;
pub use work::{Contents, LayerId, Loaded, PageColors, Shot};
