//! Smithay compositor state and protocol handler implementations.
//!
//! This is the heart of the Wayland backend.  `WaylandState` owns all
//! Smithay protocol state objects and implements every handler trait that
//! Smithay requires.
//!
//! # How to use this module
//!
//! ```ignore
//! use crate::backend::wayland::compositor::WaylandState;
//!
//! let display = Display::new().unwrap();
//! let state = WaylandState::new(display, &event_loop.handle(), wm);
//! // insert sources, run loop…
//! ```
//!
//! # Smithay patterns used here
//!
//! Each Wayland protocol global follows a three-step pattern:
//!
//! 1. **State struct** — stored as a field on `WaylandState`.
//! 2. **Handler trait** — implemented on `WaylandState`.
//! 3. **dispatch delegation** — `delegate_dispatch2!` generates the protocol
//!    `wayland_server::Dispatch` impls from those handler traits.
//!
//! The delegation macro MUST be called at module level (not inside an `impl`
//! block). It wires Smithay's internal message routing to the handler traits.

mod buffer;
mod capture_common;
mod focus;
#[cfg(any(test, feature = "fuzzing"))]
pub(crate) mod fuzzing;
pub(crate) mod graphics;
mod handlers;
pub(crate) mod image_capture;
pub(crate) mod layer_shell;
pub mod output;
pub mod protocols;
pub mod render;
pub mod screencopy;
mod session_lock;
mod state;
pub mod window;
mod xdg_shell;
mod xwayland;

#[cfg(test)]
mod idle_inhibit_tests;

#[cfg(test)]
mod buffer_tests;

pub use focus::{KeyboardFocusTarget, PointerFocusTarget};
pub use render::PendingRenderTargets;
pub(crate) use state::TOUCH_POINTER_BUTTON_CODE;
pub use state::{PendingLaunchContextMarker, WaylandClientState, WaylandState, WindowIdMarker};
pub(crate) use xdg_shell::client_side_decorations;

use smithay::delegate_dispatch2;

/// Construct the calloop event loop and Smithay compositor state shared by
/// production runtimes and compositor tests.
pub(crate) fn new_event_loop_and_state(
    wm: crate::wm::WaylandWm,
) -> (
    smithay::reexports::calloop::EventLoop<'static, WaylandState>,
    WaylandState,
) {
    let event_loop = smithay::reexports::calloop::EventLoop::try_new().expect("wayland event loop");
    let loop_handle = event_loop.handle();
    let display = smithay::reexports::wayland_server::Display::new().expect("wayland display");
    let state = WaylandState::new(display, &loop_handle, wm);
    (event_loop, state)
}

// ---------------------------------------------------------------------------
// Dispatch delegation — this MUST be at module level
// ---------------------------------------------------------------------------

delegate_dispatch2!(WaylandState);

pub use state::WaylandNativeState;
