//! Drawing context for the instantWM status bar.
//!
//! This module is the public face of everything rendering-related.
//! Internal implementation is split across focused sub-modules:
//!
//! | Sub-module  | Contents                                                      |
//! |-------------|---------------------------------------------------------------|
//! | [`ffi`]     | Raw `extern "C"` bindings (X11, Xft, Fontconfig)              |
//! | [`color`]   | [`Color`], [`Cursor`] and X11 color schemes                   |
//! | [`font`]    | [`Fnt`] font / fontset linked-list                            |
//! | [`context`] | [`DrawContext`] drawing context — the main public type        |
//!
//! `context` is itself split by concern: `image` uploads and caches XRender
//! pictures, `scheme` allocates colors, and `text` renders text.
//!
//! # Typical usage
//!
//! ```ignore
//! // Create a drawing context (opens the X display).
//! let mut drw = DrawContext::new(None)?;
//!
//! // Load fonts.
//! drw.fontset_create(&[
//!     (crate::bar::text::FontRole::Text, "monospace:pixelsize=10"),
//!     (crate::bar::text::FontRole::Icon, "Symbols Nerd Font:pixelsize=14"),
//! ])?;
//!
//! // Allocate a color scheme and activate it.
//! let scheme = drw.scm_create(&["#eeeeee", "#222222", "#005577"])?;
//! drw.set_scheme(scheme);
//!
//! // Draw text into the off-screen pixmap…
//! drw.text(Rect::new(0, 0, 200, bar_height as i32), horizontal_padding as u32 / 2, "Hello, world!", false, 0);
//!
//! // …then blit it to the bar window.
//! drw.map(bar_win, Rect::new(0, 0, 200, bar_height as i32));
//! ```

// Sub-modules — ffi is pub(crate) so other modules can reach raw bindings if
// absolutely necessary; the rest are private implementation details.
pub(crate) mod ffi;

mod color;
mod context;
mod font;

// ── Public re-exports ─────────────────────────────────────────────────────────
//
// Everything below forms the *stable* public API of this module.  Callers
// should import from `crate::backend::x11::draw::*` rather than from the sub-modules
// directly.

// Color / cursor types and X11 color schemes.
pub use color::{AllocScheme, BorderScheme, Cursor};

// The main drawing context.
pub use context::DrawContext;
