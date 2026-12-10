//! X11 XRandR support for display configuration.
//!
//! The implementation is split by concern:
//!
//! | Sub-module | Responsibility |
//! |------------|----------------|
//! | `snapshot` | One consistent view of the RandR screen resources |
//! | `mode` | Mode timing math and mode selection |
//! | `crtc` | CRTC requests, planning and application |
//! | `mirror` | Mirror policy and crop-mode selection |
//! | `lid` | Lid-switch suppression projection |
//! | `policy` | Policy passes over every output |
//! | `topology` | Hot-plug reconciliation |
//!
//! [`apply_output_policy`] and [`refresh_topology`] are the entry points used
//! by the backend; [`RandrSnapshot`] exposes read-only display state.

mod crtc;
mod lid;
mod mirror;
mod mode;
mod policy;
mod snapshot;
mod topology;

#[cfg(test)]
mod test_support;

pub(super) use crtc::CrtcChange;
pub use policy::apply_output_policy;
pub use snapshot::{RandrSnapshot, get_output_modes};
pub use topology::refresh_topology;
