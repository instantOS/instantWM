//! DRM/libinput-specific input handling.

use smithay::backend::input::{
    AbsolutePositionEvent, Axis, ButtonState, Device as InputDevice, Event, InputEvent,
    PointerAxisEvent, PointerButtonEvent, PointerMotionEvent, ProximityState, Switch, SwitchState,
    SwitchToggleEvent, TabletPadButtonEvent, TabletToolEvent, TabletToolProximityEvent, TouchEvent,
};
use smithay::backend::input::{
    GestureBeginEvent as GestureBeginTrait, GestureEndEvent as GestureEndTrait,
    GesturePinchUpdateEvent as GesturePinchUpdateTrait,
    GestureSwipeUpdateEvent as GestureSwipeUpdateTrait,
};
use smithay::backend::libinput::LibinputInputBackend;
use smithay::input::keyboard::KeyboardSource;
use smithay::input::pointer::{
    GestureHoldBeginEvent, GestureHoldEndEvent, GesturePinchBeginEvent, GesturePinchEndEvent,
    GesturePinchUpdateEvent, GestureSwipeBeginEvent, GestureSwipeEndEvent, GestureSwipeUpdateEvent,
};
use smithay::input::tablet::{TabletDescriptor, TabletSeatTrait};
use smithay::reexports::input::event::tablet_tool::TipState;

use smithay::utils::SERIAL_COUNTER;

use crate::backend::wayland::compositor::WaylandState;
use crate::backend::wayland::input::handle_keyboard;
use crate::backend::wayland::input::touch::{
    NormalizedTouchPosition, TouchMappingTarget, TouchPointEvent, handle_touch_cancel,
    handle_touch_down, handle_touch_frame, handle_touch_motion, handle_touch_up,
};
use crate::config::config_toml::InputConfig;
use crate::config::config_toml::{AccelProfile, ToggleSetting};
use std::collections::HashMap;

/// Compositor-side work caused directly by a libinput event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LibinputEventOutcome {
    Ignored,
    Activity,
    PointerMoved,
}

/// Capture switch state on the actual descriptor opened for libinput. This
/// avoids a second TakeDevice request to logind and also covers session resume.
pub struct LidAwareInputInterface<S: smithay::backend::session::Session> {
    session: smithay::backend::libinput::LibinputSessionInterface<S>,
    initial_states: std::rc::Rc<std::cell::RefCell<HashMap<String, bool>>>,
}

impl<S: smithay::backend::session::Session> LidAwareInputInterface<S> {
    pub fn new(
        session: S,
        initial_states: std::rc::Rc<std::cell::RefCell<HashMap<String, bool>>>,
    ) -> Self {
        Self {
            session: session.into(),
            initial_states,
        }
    }
}

impl<S: smithay::backend::session::Session> smithay::reexports::input::LibinputInterface
    for LidAwareInputInterface<S>
{
    fn open_restricted(
        &mut self,
        path: &std::path::Path,
        flags: i32,
    ) -> Result<std::os::fd::OwnedFd, i32> {
        use smithay::reexports::rustix::ioctl::{self, Getter, opcode};
        let fd = self.session.open_restricted(path, flags)?;
        // SAFETY: EVIOCGSW(1) writes one initialized byte of switch bits.
        // SW_LID is bit zero; no larger bitmap is needed for this switch.
        let bits =
            unsafe { ioctl::ioctl(&fd, Getter::<{ opcode::read::<u8>(b'E', 0x1b) }, u8>::new()) };
        if let Ok(bits) = bits
            && let Some(name) = path.file_name().and_then(|name| name.to_str())
        {
            self.initial_states
                .borrow_mut()
                .insert(name.to_owned(), bits & 1 != 0);
        }
        Ok(fd)
    }

    fn close_restricted(&mut self, fd: std::os::fd::OwnedFd) {
        self.session.close_restricted(fd);
    }
}

/// libinput does not guarantee an initial event for every lid switch. Use the
/// snapshot taken on open, and let subsequent libinput events advance it.
fn resolve_initial_lid_state(
    device: &smithay::reexports::input::Device,
    initial: Option<bool>,
) -> Option<bool> {
    if device.switch_has_switch(smithay::reexports::input::event::switch::Switch::Lid) != Ok(true) {
        return None;
    }
    if initial.is_none() {
        log::warn!(
            "could not query initial state of lid switch {}",
            device.sysname()
        );
    }
    initial
}

fn update_lid_state(state: &mut WaylandState) {
    let closed = state
        .native
        .runtime
        .lid_switches
        .values()
        .any(|closed| *closed);
    if state.native.runtime.lid_output_policy.set_closed(closed) {
        log::info!("Laptop lid {}", if closed { "closed" } else { "opened" });
        state.native.runtime.lid_policy_dirty = true;
        state.native.request_render();
    }
}

fn configure_device(
    device: &mut smithay::reexports::input::Device,
    input_config: &HashMap<String, InputConfig>,
) {
    let default_config = InputConfig::default();
    let config = input_config
        .get(device_type_key(device))
        .or_else(|| input_config.get("*"))
        .unwrap_or(&default_config);

    if let Some(tap) = config.tap {
        let _ = device.config_tap_set_enabled(tap == ToggleSetting::Enabled);
    }

    if let Some(natural_scroll) = config.natural_scroll {
        let _ = device
            .config_scroll_set_natural_scroll_enabled(natural_scroll == ToggleSetting::Enabled);
    }

    if let Some(accel_profile) = config.accel_profile {
        let profile = match accel_profile {
            AccelProfile::Flat => smithay::reexports::input::AccelProfile::Flat,
            AccelProfile::Adaptive => smithay::reexports::input::AccelProfile::Adaptive,
        };
        let _ = device.config_accel_set_profile(profile);
    }

    if let Some(pointer_accel) = config.pointer_accel {
        let _ = device.config_accel_set_speed(pointer_accel.clamp(-1.0, 1.0));
    }

    if let Some(left_handed) = config.left_handed {
        let _ = device.config_left_handed_set(left_handed == ToggleSetting::Enabled);
    }

    // scroll_factor is applied at the compositor level in the axis handler,
    // not via libinput. Nothing to do here for it.
}

//BOZO: should this be a method on Device instead?
fn device_type_key(device: &smithay::reexports::input::Device) -> &'static str {
    use smithay::reexports::input::DeviceCapability;

    if device.has_capability(DeviceCapability::Gesture) {
        "type:touchpad"
    } else if device.has_capability(DeviceCapability::Touch) {
        "type:touch"
    } else if device.has_capability(DeviceCapability::Pointer) {
        "type:pointer"
    } else {
        "type:keyboard"
    }
}

//BOZO: should this be inlined?
fn resolve_touch_output<'a>(
    device: &smithay::reexports::input::Device,
    input_config: &'a HashMap<String, InputConfig>,
) -> Option<&'a str> {
    // The backend id is the libinput sysname (for example `event12`). Device
    // names are also accepted because they are more readable in static config.
    // Type and wildcard selectors provide predictable fallbacks.
    resolve_touch_output_keys(
        &InputDevice::id(device),
        &InputDevice::name(device),
        device_type_key(device),
        input_config,
    )
}

fn resolve_touch_output_keys<'a>(
    id: &str,
    name: &str,
    type_key: &str,
    input_config: &'a HashMap<String, InputConfig>,
) -> Option<&'a str> {
    [id, name, type_key, "*"].into_iter().find_map(|key| {
        input_config
            .get(key)
            .and_then(|config| config.map_to_output.as_deref())
    })
}

fn touch_mapping_for_device(
    device: &smithay::reexports::input::Device,
    input_config: &HashMap<String, InputConfig>,
) -> TouchMappingTarget {
    if let Some(output) = resolve_touch_output(device, input_config) {
        return TouchMappingTarget::configured(output);
    }

    // `LIBINPUT_OUTPUT_NAME` is an optional udev hint. Honour it when the
    // hardware/administrator provides one; otherwise follow a sole output's
    // transform automatically, falling back to the layout for multiple outputs.
    device
        .output_name()
        .map(|name| TouchMappingTarget::Output(name.into_owned()))
        .unwrap_or(TouchMappingTarget::Automatic)
}

fn normalized_touch_position<B, E>(event: &E) -> Option<NormalizedTouchPosition>
where
    B: smithay::backend::input::InputBackend,
    E: AbsolutePositionEvent<B>,
{
    NormalizedTouchPosition::new(event.x_transformed(1), event.y_transformed(1))
}

/// Re-apply input configuration to all tracked devices.
pub fn reconfigure_all_devices(
    devices: &mut [smithay::reexports::input::Device],
    input_config: &HashMap<String, InputConfig>,
) {
    for device in devices.iter_mut() {
        configure_device(device, input_config);
    }
}

pub fn dispatch_libinput_event(
    event: InputEvent<LibinputInputBackend>,
    state: &mut WaylandState,
    layout: crate::types::Rect,
    initial_lid_state: Option<bool>,
) -> LibinputEventOutcome {
    let keyboard_handle = state.native.keyboard.clone();
    let pointer_handle = state.native.pointer.clone();
    use crate::backend::wayland::commands::{
        PointerAxis, PointerAxisCommand, PointerButtonCommand, PointerMotionCommand, WmCommand,
    };

    match event {
        InputEvent::DeviceAdded { mut device } => {
            use smithay::reexports::input::DeviceCapability;

            if let Some(closed) = resolve_initial_lid_state(&device, initial_lid_state) {
                log::info!("Lid switch {} added: closed={closed}", device.sysname());
                state
                    .native
                    .runtime
                    .lid_switches
                    .insert(device.sysname().to_owned(), closed);
                update_lid_state(state);
            }
            configure_device(&mut device, &state.wm.core.state.config.input);
            if device.has_capability(DeviceCapability::TabletTool) {
                state.native.seat.tablet_seat().add_wp_tablet(
                    &state.native.display_handle,
                    &TabletDescriptor::from(&device),
                );
            }
            state.native.runtime.tracked_devices.push(device);
            LibinputEventOutcome::Ignored
        }
        InputEvent::DeviceRemoved { device } => {
            use smithay::reexports::input::DeviceCapability;

            if state
                .native
                .runtime
                .lid_switches
                .remove(device.sysname())
                .is_some()
            {
                log::info!("Lid switch {} removed", device.sysname());
                update_lid_state(state);
            }
            let removed_pointer = device.has_capability(DeviceCapability::Pointer);
            let removed_touch = device.has_capability(DeviceCapability::Touch);
            let removed_tablet = device.has_capability(DeviceCapability::TabletTool);
            state
                .native
                .runtime
                .tracked_devices
                .retain(|d| d != &device);
            if removed_pointer {
                state.native.push_command(WmCommand::CancelInteractiveDrag(
                    crate::core_state::DragCancelReason::InputDeviceRemoved,
                ));
            }
            if removed_touch {
                handle_touch_cancel(state);
            }
            if removed_tablet {
                let tablet_seat = state.native.seat.tablet_seat();
                tablet_seat.remove_tablet(&TabletDescriptor::from(&device));
                if tablet_seat.count_tablets() == 0 {
                    tablet_seat.clear_tools();
                }
            }
            LibinputEventOutcome::Ignored
        }
        InputEvent::SwitchToggle { event } => {
            if SwitchToggleEvent::switch(&event) == Some(Switch::Lid) {
                log::info!(
                    "Lid switch {} event: closed={}",
                    event.device().sysname(),
                    event.state() == SwitchState::On
                );
                state.native.runtime.lid_switches.insert(
                    event.device().sysname().to_owned(),
                    event.state() == SwitchState::On,
                );
                update_lid_state(state);
            }
            LibinputEventOutcome::Ignored
        }
        InputEvent::Keyboard { event } => {
            // Keep keyboard synchronous for now
            handle_keyboard::<LibinputInputBackend>(
                state,
                &keyboard_handle,
                KeyboardSource::MAIN,
                event,
            );
            LibinputEventOutcome::Activity
        }
        InputEvent::PointerMotion { event } => {
            state
                .native
                .push_command(WmCommand::PointerMotion(PointerMotionCommand::Relative {
                    dx: event.delta_x(),
                    dy: event.delta_y(),
                    dx_unaccel: event.delta_x_unaccel(),
                    dy_unaccel: event.delta_y_unaccel(),
                    time: event.time(),
                }));
            LibinputEventOutcome::PointerMoved
        }
        InputEvent::PointerMotionAbsolute { event } => {
            // Map across the full layout bounds, origin included. The old
            // `x_transformed(total_w)` assumed the layout starts at (0,0) and
            // misplaced every absolute device on negative-origin layouts.
            let x = layout.x as f64 + event.x_transformed(layout.w.max(1));
            let y = layout.y as f64 + event.y_transformed(layout.h.max(1));
            state
                .native
                .push_command(WmCommand::PointerMotion(PointerMotionCommand::Absolute {
                    x,
                    y,
                    time: event.time(),
                }));
            LibinputEventOutcome::PointerMoved
        }
        InputEvent::PointerButton { event } => {
            state
                .native
                .push_command(WmCommand::PointerButton(PointerButtonCommand {
                    code: event.button_code(),
                    state: event.state(),
                    time: event.time(),
                }));
            LibinputEventOutcome::Activity
        }
        InputEvent::PointerAxis { event } => {
            let time = event.time();
            state
                .native
                .push_command(WmCommand::PointerAxis(PointerAxisCommand {
                    source: event.source(),
                    horizontal: PointerAxis {
                        amount: event.amount(Axis::Horizontal),
                        v120: event.amount_v120(Axis::Horizontal),
                        relative_direction: event.relative_direction(Axis::Horizontal),
                    },
                    vertical: PointerAxis {
                        amount: event.amount(Axis::Vertical),
                        v120: event.amount_v120(Axis::Vertical),
                        relative_direction: event.relative_direction(Axis::Vertical),
                    },
                    time,
                }));
            LibinputEventOutcome::Activity
        }
        InputEvent::GesturePinchBegin { event } => {
            let smithay_event = GesturePinchBeginEvent {
                serial: SERIAL_COUNTER.next_serial(),
                time: event.time(),
                fingers: event.fingers(),
            };
            pointer_handle.gesture_pinch_begin(state, &smithay_event);
            pointer_handle.frame(state);
            LibinputEventOutcome::Activity
        }
        InputEvent::GesturePinchUpdate { event } => {
            let smithay_event = GesturePinchUpdateEvent {
                time: event.time(),
                delta: event.delta(),
                scale: event.scale(),
                rotation: event.rotation(),
            };
            pointer_handle.gesture_pinch_update(state, &smithay_event);
            pointer_handle.frame(state);
            LibinputEventOutcome::Activity
        }
        InputEvent::GesturePinchEnd { event } => {
            let smithay_event = GesturePinchEndEvent {
                serial: SERIAL_COUNTER.next_serial(),
                time: event.time(),
                cancelled: event.cancelled(),
            };
            pointer_handle.gesture_pinch_end(state, &smithay_event);
            pointer_handle.frame(state);
            LibinputEventOutcome::Activity
        }
        InputEvent::GestureSwipeBegin { event } => {
            let smithay_event = GestureSwipeBeginEvent {
                serial: SERIAL_COUNTER.next_serial(),
                time: event.time(),
                fingers: event.fingers(),
            };
            pointer_handle.gesture_swipe_begin(state, &smithay_event);
            pointer_handle.frame(state);
            LibinputEventOutcome::Activity
        }
        InputEvent::GestureSwipeUpdate { event } => {
            let smithay_event = GestureSwipeUpdateEvent {
                time: event.time(),
                delta: event.delta(),
            };
            pointer_handle.gesture_swipe_update(state, &smithay_event);
            pointer_handle.frame(state);
            LibinputEventOutcome::Activity
        }
        InputEvent::GestureSwipeEnd { event } => {
            let smithay_event = GestureSwipeEndEvent {
                serial: SERIAL_COUNTER.next_serial(),
                time: event.time(),
                cancelled: event.cancelled(),
            };
            pointer_handle.gesture_swipe_end(state, &smithay_event);
            pointer_handle.frame(state);
            LibinputEventOutcome::Activity
        }
        InputEvent::GestureHoldBegin { event } => {
            let smithay_event = GestureHoldBeginEvent {
                serial: SERIAL_COUNTER.next_serial(),
                time: event.time(),
                fingers: event.fingers(),
            };
            pointer_handle.gesture_hold_begin(state, &smithay_event);
            pointer_handle.frame(state);
            LibinputEventOutcome::Activity
        }
        InputEvent::GestureHoldEnd { event } => {
            let smithay_event = GestureHoldEndEvent {
                serial: SERIAL_COUNTER.next_serial(),
                time: event.time(),
                cancelled: event.cancelled(),
            };
            pointer_handle.gesture_hold_end(state, &smithay_event);
            pointer_handle.frame(state);
            LibinputEventOutcome::Activity
        }
        InputEvent::TouchDown { event } => {
            let mapping =
                touch_mapping_for_device(&event.device(), &state.wm.core.state.config.input);
            let position = normalized_touch_position::<LibinputInputBackend, _>(&event);
            if let Some(position) = position {
                handle_touch_down(
                    state,
                    TouchPointEvent {
                        slot: event.slot(),
                        position,
                        time: event.time(),
                    },
                    &mapping,
                );
            }
            LibinputEventOutcome::Activity
        }
        InputEvent::TouchMotion { event } => {
            let mapping =
                touch_mapping_for_device(&event.device(), &state.wm.core.state.config.input);
            let position = normalized_touch_position::<LibinputInputBackend, _>(&event);
            if let Some(position) = position {
                handle_touch_motion(
                    state,
                    TouchPointEvent {
                        slot: event.slot(),
                        position,
                        time: event.time(),
                    },
                    &mapping,
                );
            }
            LibinputEventOutcome::Activity
        }
        InputEvent::TouchUp { event } => {
            handle_touch_up(state, event.slot(), event.time());
            LibinputEventOutcome::Activity
        }
        InputEvent::TouchFrame { .. } => {
            handle_touch_frame(state);
            LibinputEventOutcome::Activity
        }
        InputEvent::TouchCancel { .. } => {
            handle_touch_cancel(state);
            LibinputEventOutcome::Activity
        }
        InputEvent::TabletToolAxis { event } => {
            handle_tablet_tool_axis(state, &event, layout);
            LibinputEventOutcome::PointerMoved
        }
        InputEvent::TabletToolProximity { event } => {
            handle_tablet_tool_proximity(state, &event, layout);
            LibinputEventOutcome::PointerMoved
        }
        InputEvent::TabletToolTip { event } => {
            handle_tablet_tool_tip(state, &event);
            LibinputEventOutcome::Activity
        }
        InputEvent::TabletToolButton { event } => {
            handle_tablet_tool_button(state, &event);
            LibinputEventOutcome::Activity
        }
        InputEvent::TabletPadButton { event } => {
            handle_tablet_pad_button(state, &event);
            LibinputEventOutcome::Activity
        }
        _ => LibinputEventOutcome::Ignored,
    }
}

fn handle_tablet_tool_axis(
    state: &mut WaylandState,
    event: &<LibinputInputBackend as smithay::backend::input::InputBackend>::TabletToolAxisEvent,
    layout: crate::types::Rect,
) {
    let tablet_seat = state.native.seat.tablet_seat();
    let x = layout.x as f64 + event.x_transformed(layout.w.max(1));
    let y = layout.y as f64 + event.y_transformed(layout.h.max(1));
    let pointer_location = smithay::utils::Point::from((x, y));
    state.native.runtime.pointer_location = pointer_location;
    if let Some(pointer) = state.native.seat.get_pointer() {
        pointer.set_location(pointer_location);
    }

    let snapshot = state.native.pointer_hit_snapshot();
    let hit = state.native.contents_under_pointer_in_snapshot(
        &state.wm.core.state,
        pointer_location,
        &snapshot,
    );
    let focus = hit.surface.map(|(s, loc)| (s, loc.to_f64()));

    let tool = tablet_seat.get_tool(&event.tool());
    let time = event.time();

    if let Some(tool) = tool {
        let frame = smithay::input::tablet::tool::AxisFrame {
            pressure: event.pressure_has_changed().then(|| event.pressure()),
            distance: event.distance_has_changed().then(|| event.distance()),
            tilt: event.tilt_has_changed().then(|| event.tilt()),
            rotation: event.rotation_has_changed().then(|| event.rotation()),
            slider: event.slider_has_changed().then(|| event.slider_position()),
            wheel: event
                .wheel_has_changed()
                .then(|| (event.wheel_delta(), event.wheel_delta_discrete())),
        };

        tool.axis(state, frame);

        tool.motion(
            state,
            focus,
            &smithay::input::tablet::tool::MotionEvent {
                location: pointer_location,
                serial: SERIAL_COUNTER.next_serial(),
                time,
            },
        );

        tool.frame(state, time);
    }
}

fn handle_tablet_tool_proximity(
    state: &mut WaylandState,
    event: &<LibinputInputBackend as smithay::backend::input::InputBackend>::TabletToolProximityEvent,
    layout: crate::types::Rect,
) {
    let tablet_seat = state.native.seat.tablet_seat();
    let x = layout.x as f64 + event.x_transformed(layout.w.max(1));
    let y = layout.y as f64 + event.y_transformed(layout.h.max(1));
    let pointer_location = smithay::utils::Point::from((x, y));
    state.native.runtime.pointer_location = pointer_location;
    if let Some(pointer) = state.native.seat.get_pointer() {
        pointer.set_location(pointer_location);
    }

    let tool_desc = event.tool();
    let snapshot = state.native.pointer_hit_snapshot();
    let hit = state.native.contents_under_pointer_in_snapshot(
        &state.wm.core.state,
        pointer_location,
        &snapshot,
    );
    let focus = hit.surface.map(|(s, loc)| (s, loc.to_f64()));

    let tablet = tablet_seat.get_tablet(&TabletDescriptor::from(&event.device()));
    let dh = state.native.display_handle.clone();
    let tool = tablet_seat
        .get_tool(&tool_desc)
        .unwrap_or_else(|| tablet_seat.add_wp_tool(state, &dh, &tool_desc));

    if let Some(tablet) = tablet {
        let frame = smithay::input::tablet::tool::AxisFrame {
            pressure: event.pressure_has_changed().then(|| event.pressure()),
            distance: event.distance_has_changed().then(|| event.distance()),
            tilt: event.tilt_has_changed().then(|| event.tilt()),
            rotation: event.rotation_has_changed().then(|| event.rotation()),
            slider: event.slider_has_changed().then(|| event.slider_position()),
            wheel: event
                .wheel_has_changed()
                .then(|| (event.wheel_delta(), event.wheel_delta_discrete())),
        };

        match event.state() {
            ProximityState::In => {
                tool.proximity_in(
                    state,
                    focus,
                    tablet,
                    &smithay::input::tablet::tool::ProximityInEvent {
                        location: pointer_location,
                        axis: Some(frame),
                        serial: SERIAL_COUNTER.next_serial(),
                        time: event.time(),
                    },
                );
            }
            ProximityState::Out => {
                tool.proximity_out(
                    state,
                    &smithay::input::tablet::tool::ProximityOutEvent {
                        serial: SERIAL_COUNTER.next_serial(),
                        time: event.time(),
                    },
                );
            }
        }

        tool.frame(state, event.time());
    }
}

fn handle_tablet_tool_tip(
    state: &mut WaylandState,
    event: &<LibinputInputBackend as smithay::backend::input::InputBackend>::TabletToolTipEvent,
) {
    let tablet_seat = state.native.seat.tablet_seat();
    let tool = tablet_seat.get_tool(&event.tool());

    if let Some(tool) = tool {
        let serial = SERIAL_COUNTER.next_serial();

        match event.tip_state() {
            TipState::Down => {
                tool.down(
                    state,
                    &smithay::input::tablet::tool::DownEvent {
                        serial,
                        time: event.time(),
                    },
                );

                let loc = state.native.runtime.pointer_location;
                let snapshot = state.native.pointer_hit_snapshot();
                let hit = state.native.contents_under_pointer_in_snapshot(
                    &state.wm.core.state,
                    loc,
                    &snapshot,
                );
                if let Some(win) = hit.hovered_win {
                    state.request_window_focus(win);
                }
            }
            TipState::Up => {
                tool.up(
                    state,
                    &smithay::input::tablet::tool::UpEvent {
                        serial,
                        time: event.time(),
                    },
                );
            }
        }

        tool.frame(state, event.time());
    }
}

fn handle_tablet_tool_button(
    state: &mut WaylandState,
    event: &<LibinputInputBackend as smithay::backend::input::InputBackend>::TabletToolButtonEvent,
) {
    let tablet_seat = state.native.seat.tablet_seat();
    let tool = tablet_seat.get_tool(&event.tool());

    if let Some(tool) = tool {
        tool.button(
            state,
            &smithay::input::tablet::tool::ButtonEvent {
                serial: SERIAL_COUNTER.next_serial(),
                button: event.button(),
                state: event.button_state().into(),
                time: event.time(),
            },
        );

        tool.frame(state, event.time());
    }
}

fn handle_tablet_pad_button(
    state: &mut WaylandState,
    event: &<LibinputInputBackend as smithay::backend::input::InputBackend>::TabletPadButtonEvent,
) {
    // A locked session must not run compositor shortcuts from pad buttons.
    if TabletPadButtonEvent::button_state(event) != ButtonState::Pressed || state.native.is_locked()
    {
        return;
    }
    let device = event.device();
    let name = device.name();
    let action = {
        let bindings = &state.wm.core.state.config.tablet_buttons;
        crate::config::tablet_buttons::find_tablet_button(
            bindings,
            device.sysname(),
            &name,
            event.button(),
        )
        .map(|binding| binding.action.clone())
    };
    let Some(action) = action else {
        return;
    };
    let mut ctx = state.ctx();
    crate::actions::execute_key_action(&mut ctx, &action);
}

#[cfg(test)]
mod tests {
    use super::resolve_touch_output_keys;
    use crate::config::config_toml::InputConfig;
    use smithay::input::tablet::TabletSeatTrait;
    use std::collections::HashMap;

    #[test]
    fn lid_state_aggregates_devices_and_only_reprojects_on_a_transition() {
        let (_event_loop, mut state) = crate::test_support::new_compositor();
        state
            .native
            .runtime
            .lid_switches
            .insert("first".into(), true);
        state
            .native
            .runtime
            .lid_switches
            .insert("second".into(), false);
        super::update_lid_state(&mut state);
        assert!(std::mem::take(&mut state.native.runtime.lid_policy_dirty));
        super::update_lid_state(&mut state);
        assert!(!state.native.runtime.lid_policy_dirty);
        state.native.runtime.lid_switches.remove("second");
        super::update_lid_state(&mut state);
        assert!(!state.native.runtime.lid_policy_dirty);
        state.native.runtime.lid_switches.remove("first");
        super::update_lid_state(&mut state);
        assert!(state.native.runtime.lid_policy_dirty);
    }

    fn config(output: &str) -> InputConfig {
        InputConfig {
            map_to_output: Some(output.into()),
            ..InputConfig::default()
        }
    }

    #[test]
    fn device_config_precedence_is_id_name_type_then_wildcard() {
        let configs = HashMap::from([
            ("*".into(), config("wildcard")),
            ("type:touch".into(), config("type")),
            ("Touchscreen".into(), config("name")),
            ("event12".into(), config("id")),
        ]);

        let resolved =
            resolve_touch_output_keys("event12", "Touchscreen", "type:touch", &configs).unwrap();
        assert_eq!(resolved, "id");

        let resolved =
            resolve_touch_output_keys("event99", "Touchscreen", "type:touch", &configs).unwrap();
        assert_eq!(resolved, "name");

        let resolved =
            resolve_touch_output_keys("event99", "Other", "type:touch", &configs).unwrap();
        assert_eq!(resolved, "type");

        let resolved =
            resolve_touch_output_keys("event99", "Other", "type:switch", &configs).unwrap();
        assert_eq!(resolved, "wildcard");
    }

    #[test]
    fn unset_specific_mapping_falls_back_to_type_mapping() {
        let configs = HashMap::from([
            ("event12".into(), InputConfig::default()),
            ("type:touch".into(), config("eDP-1")),
        ]);
        assert_eq!(
            resolve_touch_output_keys("event12", "Touchscreen", "type:touch", &configs),
            Some("eDP-1")
        );
    }

    #[test]
    fn tablet_seat_initializes_and_counts_tablets() {
        let (_event_loop, state) = crate::test_support::new_compositor();
        let tablet_seat = state.native.seat.tablet_seat();
        assert_eq!(tablet_seat.count_tablets(), 0);
    }
}
