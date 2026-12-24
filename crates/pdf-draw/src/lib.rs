//! Draws the pages of a document in a Web Worker.
//!
//! In a browser there are no threads, so what takes long is done by copies of this module, each
//! in a worker of its own. As such a module it imports nothing, as `rune::web::WasmWorker` wants.
//! Requests and replies are bytes, written and read here for both sides.
//!
//! A malformed file can make the engine panic, which in a browser ends the module it happens in.
//! So the viewer has everything it does itself with a document tried out by a worker first.

#[cfg(feature = "guest")]
mod guest;
mod server;
#[cfg(test)]
mod tests;
mod wire;

pub use server::Server;
pub use wire::{Reply, Request};
