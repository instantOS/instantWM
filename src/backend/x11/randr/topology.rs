//! Reconciliation of RandR hot-plug events.

use super::crtc::RandrConfigurator;
use super::policy::{apply_policy, configure_new_outputs, new_auto_enable_candidates};
use crate::backend::x11::X11RuntimeConfig;
use crate::output_mirror::MonitorPolicy;
use x11rb::rust_connection::RustConnection;

/// Reconcile a RandR topology change: queue newly plugged connectors for
/// automatic activation, re-apply the policy and record the resulting
/// connector and CRTC state for the next change.
pub fn refresh_topology(
    conn: &RustConnection,
    runtime: &mut X11RuntimeConfig,
    policy: &MonitorPolicy,
) {
    let Some(mut randr) = RandrConfigurator::new(conn, runtime.root) else {
        return;
    };
    let connected = randr.snapshot().connected_names();
    let active_before = randr.snapshot().active_names();

    // A CRTC disappearing while its physical connector remains present is an
    // external disable, not a hot-plug. Relinquish automatic positioning and do
    // not queue it for re-enabling.
    for name in runtime
        .active_outputs
        .difference(&active_before)
        .filter(|name| connected.contains(*name) && !runtime.lid_restore.contains_key(*name))
    {
        runtime.automatic_outputs.remove(name);
    }
    runtime
        .pending_output_enable
        .retain(|name| connected.contains(name) && !policy.is_explicitly_disabled(name));
    runtime
        .automatic_outputs
        .retain(|name| connected.contains(name));
    let candidates = new_auto_enable_candidates(
        &runtime.connected_outputs,
        &connected,
        &active_before,
        policy,
    );
    runtime.pending_output_enable.extend(candidates);
    runtime.connected_outputs = connected;

    let automatic = configure_new_outputs(&mut randr, policy, &runtime.pending_output_enable);
    runtime.automatic_outputs.extend(automatic);
    apply_policy(&mut randr, runtime, policy);

    let active_after = randr.snapshot().active_names();
    runtime
        .pending_output_enable
        .retain(|name| !active_after.contains(name) && !runtime.lid_restore.contains_key(name));
    runtime
        .automatic_outputs
        .retain(|name| active_after.contains(name) || runtime.lid_restore.contains_key(name));
    runtime
        .mirror_heads
        .retain(|name| active_after.contains(name));
    runtime.active_outputs = active_after;
}
