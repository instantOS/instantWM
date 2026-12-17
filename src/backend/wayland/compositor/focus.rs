use std::borrow::Cow;

use smithay::{
    backend::input::{InputTime, KeyState},
    desktop::{PopupKind, Window},
    input::{
        Seat,
        dnd::{DndFocus, OfferData, Source},
        keyboard::{KeysymHandle, ModifiersState},
    },
    reexports::wayland_server::{Resource, protocol::wl_surface::WlSurface},
    utils::{IsAlive, Logical, Point, Serial},
    wayland::{seat::WaylandFocus, selection::data_device::WlOfferData},
    xwayland::xwm::XwmOfferData,
};

use super::WaylandState;

// ---------------------------------------------------------------------------
// Focus target types
// ---------------------------------------------------------------------------

/// What can receive keyboard focus in the compositor.
///
/// `Window` already wraps both Wayland `ToplevelSurface` and XWayland
/// `X11Surface`, so a single variant suffices for most cases.  Layer
/// surfaces and popups will be added as features are implemented.
#[derive(Debug, Clone, PartialEq)]
pub enum KeyboardFocusTarget {
    Window(Window),
    WlSurface(WlSurface),
    Popup(PopupKind),
}

impl From<PopupKind> for KeyboardFocusTarget {
    fn from(kind: PopupKind) -> Self {
        KeyboardFocusTarget::Popup(kind)
    }
}

/// What can receive pointer focus.
///
/// An explicit `WlSurface` variant is needed because pointer events
/// target individual surfaces (e.g. subsurfaces within a window).
#[derive(Debug, Clone, PartialEq)]
pub enum PointerFocusTarget {
    Window(Window),
    WlSurface(WlSurface),
    Popup(PopupKind),
}

impl From<PopupKind> for PointerFocusTarget {
    fn from(kind: PopupKind) -> Self {
        PointerFocusTarget::Popup(kind)
    }
}

impl From<KeyboardFocusTarget> for PointerFocusTarget {
    fn from(target: KeyboardFocusTarget) -> Self {
        match target {
            KeyboardFocusTarget::Window(w) => PointerFocusTarget::Window(w),
            KeyboardFocusTarget::WlSurface(s) => PointerFocusTarget::WlSurface(s),
            KeyboardFocusTarget::Popup(p) => PointerFocusTarget::Popup(p),
        }
    }
}

// -- IsAlive implementations (required by KeyboardTarget / PointerTarget) --

impl IsAlive for KeyboardFocusTarget {
    fn alive(&self) -> bool {
        match self {
            KeyboardFocusTarget::Window(w) => w.alive(),
            KeyboardFocusTarget::WlSurface(s) => s.alive(),
            KeyboardFocusTarget::Popup(p) => p.alive(),
        }
    }
}

impl IsAlive for PointerFocusTarget {
    fn alive(&self) -> bool {
        match self {
            PointerFocusTarget::Window(w) => w.alive(),
            PointerFocusTarget::WlSurface(s) => s.alive(),
            PointerFocusTarget::Popup(p) => p.alive(),
        }
    }
}

// -- WaylandFocus implementations --

impl WaylandFocus for KeyboardFocusTarget {
    fn wl_surface(&self) -> Option<Cow<'_, WlSurface>> {
        match self {
            KeyboardFocusTarget::Window(w) => w.wl_surface(),
            KeyboardFocusTarget::WlSurface(s) => Some(Cow::Borrowed(s)),
            KeyboardFocusTarget::Popup(p) => Some(Cow::Borrowed(p.wl_surface())),
        }
    }
}

impl WaylandFocus for PointerFocusTarget {
    fn wl_surface(&self) -> Option<Cow<'_, WlSurface>> {
        match self {
            PointerFocusTarget::Window(w) => w.wl_surface(),
            PointerFocusTarget::WlSurface(s) => Some(Cow::Borrowed(s)),
            PointerFocusTarget::Popup(p) => Some(Cow::Borrowed(p.wl_surface())),
        }
    }
}

impl PointerFocusTarget {
    fn with_surface<F>(&self, f: F)
    where
        F: FnOnce(&WlSurface),
    {
        if let Some(surface) = self.wl_surface() {
            f(surface.as_ref());
        } else {
            log::trace!("PointerFocusTarget has no wl_surface, dropping event");
        }
    }
}

pub enum WindowDndOfferData<S: Source> {
    XWayland(XwmOfferData<S>),
    Wayland(WlOfferData<S>),
}

impl<S: Source> OfferData for WindowDndOfferData<S> {
    fn disable(&self) {
        match self {
            Self::XWayland(data) => data.disable(),
            Self::Wayland(data) => data.disable(),
        }
    }

    fn drop(&self) {
        match self {
            Self::XWayland(data) => data.drop(),
            Self::Wayland(data) => data.drop(),
        }
    }

    fn validated(&self) -> bool {
        match self {
            Self::XWayland(data) => data.validated(),
            Self::Wayland(data) => data.validated(),
        }
    }
}

impl DndFocus<WaylandState> for PointerFocusTarget {
    type OfferData<S: Source> = WindowDndOfferData<S>;

    fn enter<S: Source>(
        &self,
        data: &mut WaylandState,
        dh: &smithay::reexports::wayland_server::DisplayHandle,
        source: std::sync::Arc<S>,
        seat: &Seat<WaylandState>,
        location: smithay::utils::Point<f64, smithay::utils::Logical>,
        serial: &Serial,
    ) -> Option<Self::OfferData<S>> {
        match self {
            PointerFocusTarget::Window(window) => {
                if let Some(x11) = window.x11_surface() {
                    DndFocus::enter(x11, data, dh, source, seat, location, serial)
                        .map(WindowDndOfferData::XWayland)
                } else {
                    window
                        .wl_surface()
                        .and_then(|surface| {
                            DndFocus::enter(
                                surface.as_ref(),
                                data,
                                dh,
                                source,
                                seat,
                                location,
                                serial,
                            )
                        })
                        .map(WindowDndOfferData::Wayland)
                }
            }
            PointerFocusTarget::WlSurface(surface) => {
                DndFocus::enter(surface, data, dh, source, seat, location, serial)
                    .map(WindowDndOfferData::Wayland)
            }
            PointerFocusTarget::Popup(popup) => {
                DndFocus::enter(popup.wl_surface(), data, dh, source, seat, location, serial)
                    .map(WindowDndOfferData::Wayland)
            }
        }
    }

    fn motion<S: Source>(
        &self,
        data: &mut WaylandState,
        offer: Option<&mut Self::OfferData<S>>,
        seat: &Seat<WaylandState>,
        location: smithay::utils::Point<f64, smithay::utils::Logical>,
        time: InputTime,
    ) {
        match self {
            PointerFocusTarget::Window(window) => {
                if let Some(x11) = window.x11_surface() {
                    let x11_offer = match offer {
                        Some(WindowDndOfferData::XWayland(offer)) => Some(offer),
                        _ => None,
                    };
                    DndFocus::motion(x11, data, x11_offer, seat, location, time);
                } else if let Some(surface) = window.wl_surface() {
                    let wayland_offer = match offer {
                        Some(WindowDndOfferData::Wayland(offer)) => Some(offer),
                        _ => None,
                    };
                    DndFocus::motion(surface.as_ref(), data, wayland_offer, seat, location, time);
                }
            }
            PointerFocusTarget::WlSurface(surface) => {
                let wayland_offer = match offer {
                    Some(WindowDndOfferData::Wayland(offer)) => Some(offer),
                    _ => None,
                };
                DndFocus::motion(surface, data, wayland_offer, seat, location, time)
            }
            PointerFocusTarget::Popup(popup) => {
                let wayland_offer = match offer {
                    Some(WindowDndOfferData::Wayland(offer)) => Some(offer),
                    _ => None,
                };
                DndFocus::motion(
                    popup.wl_surface(),
                    data,
                    wayland_offer,
                    seat,
                    location,
                    time,
                )
            }
        }
    }

    fn leave<S: Source>(
        &self,
        data: &mut WaylandState,
        offer: Option<&mut Self::OfferData<S>>,
        seat: &Seat<WaylandState>,
    ) {
        match self {
            PointerFocusTarget::Window(window) => {
                if let Some(x11) = window.x11_surface() {
                    let x11_offer = match offer {
                        Some(WindowDndOfferData::XWayland(offer)) => Some(offer),
                        _ => None,
                    };
                    DndFocus::leave(x11, data, x11_offer, seat);
                } else if let Some(surface) = window.wl_surface() {
                    let wayland_offer = match offer {
                        Some(WindowDndOfferData::Wayland(offer)) => Some(offer),
                        _ => None,
                    };
                    DndFocus::leave(surface.as_ref(), data, wayland_offer, seat);
                }
            }
            PointerFocusTarget::WlSurface(surface) => {
                let wayland_offer = match offer {
                    Some(WindowDndOfferData::Wayland(offer)) => Some(offer),
                    _ => None,
                };
                DndFocus::leave(surface, data, wayland_offer, seat)
            }
            PointerFocusTarget::Popup(popup) => {
                let wayland_offer = match offer {
                    Some(WindowDndOfferData::Wayland(offer)) => Some(offer),
                    _ => None,
                };
                DndFocus::leave(popup.wl_surface(), data, wayland_offer, seat)
            }
        }
    }

    fn drop<S: Source>(
        &self,
        data: &mut WaylandState,
        offer: Option<&mut Self::OfferData<S>>,
        seat: &Seat<WaylandState>,
    ) {
        match self {
            PointerFocusTarget::Window(window) => {
                if let Some(x11) = window.x11_surface() {
                    let x11_offer = match offer {
                        Some(WindowDndOfferData::XWayland(offer)) => Some(offer),
                        _ => None,
                    };
                    DndFocus::drop(x11, data, x11_offer, seat);
                } else if let Some(surface) = window.wl_surface() {
                    let wayland_offer = match offer {
                        Some(WindowDndOfferData::Wayland(offer)) => Some(offer),
                        _ => None,
                    };
                    DndFocus::drop(surface.as_ref(), data, wayland_offer, seat);
                }
            }
            PointerFocusTarget::WlSurface(surface) => {
                let wayland_offer = match offer {
                    Some(WindowDndOfferData::Wayland(offer)) => Some(offer),
                    _ => None,
                };
                DndFocus::drop(surface, data, wayland_offer, seat)
            }
            PointerFocusTarget::Popup(popup) => {
                let wayland_offer = match offer {
                    Some(WindowDndOfferData::Wayland(offer)) => Some(offer),
                    _ => None,
                };
                DndFocus::drop(popup.wl_surface(), data, wayland_offer, seat)
            }
        }
    }
}

enum WindowKeyboardTarget<'a> {
    XWayland(&'a smithay::xwayland::X11Surface),
    Wayland(Cow<'a, WlSurface>),
}

impl<'a> WindowKeyboardTarget<'a> {
    fn for_window(window: &'a Window) -> Option<Self> {
        // XWayland keyboard focus must go through X11Surface, not only
        // the backing wl_surface. Smithay's X11Surface KeyboardTarget
        // sends X11 SetInputFocus / WM_TAKE_FOCUS side effects.
        if let Some(x11) = window.x11_surface() {
            Some(Self::XWayland(x11))
        } else {
            window.wl_surface().map(Self::Wayland)
        }
    }

    fn enter(
        self,
        seat: &Seat<WaylandState>,
        data: &mut WaylandState,
        keys: Vec<KeysymHandle<'_>>,
        serial: Serial,
    ) {
        match self {
            Self::XWayland(x11) => {
                smithay::input::keyboard::KeyboardTarget::enter(x11, seat, data, keys, serial);
            }
            Self::Wayland(surface) => {
                smithay::input::keyboard::KeyboardTarget::enter(
                    surface.as_ref(),
                    seat,
                    data,
                    keys,
                    serial,
                );
            }
        }
    }

    fn leave(self, seat: &Seat<WaylandState>, data: &mut WaylandState, serial: Serial) {
        match self {
            Self::XWayland(x11) => {
                smithay::input::keyboard::KeyboardTarget::leave(x11, seat, data, serial);
            }
            Self::Wayland(surface) => {
                smithay::input::keyboard::KeyboardTarget::leave(
                    surface.as_ref(),
                    seat,
                    data,
                    serial,
                );
            }
        }
    }

    fn key(
        self,
        seat: &Seat<WaylandState>,
        data: &mut WaylandState,
        key: KeysymHandle<'_>,
        state: KeyState,
        serial: Serial,
        time: InputTime,
    ) {
        match self {
            Self::XWayland(x11) => {
                smithay::input::keyboard::KeyboardTarget::key(
                    x11, seat, data, key, state, serial, time,
                );
            }
            Self::Wayland(surface) => {
                smithay::input::keyboard::KeyboardTarget::key(
                    surface.as_ref(),
                    seat,
                    data,
                    key,
                    state,
                    serial,
                    time,
                );
            }
        }
    }

    fn key_repeat(
        self,
        seat: &Seat<WaylandState>,
        data: &mut WaylandState,
        key: KeysymHandle<'_>,
        serial: Serial,
        time: InputTime,
    ) {
        match self {
            Self::XWayland(x11) => {
                smithay::input::keyboard::KeyboardTarget::key_repeat(
                    x11, seat, data, key, serial, time,
                );
            }
            Self::Wayland(surface) => {
                smithay::input::keyboard::KeyboardTarget::key_repeat(
                    surface.as_ref(),
                    seat,
                    data,
                    key,
                    serial,
                    time,
                );
            }
        }
    }

    fn modifiers(
        self,
        seat: &Seat<WaylandState>,
        data: &mut WaylandState,
        modifiers: ModifiersState,
        serial: Serial,
    ) {
        match self {
            Self::XWayland(x11) => {
                smithay::input::keyboard::KeyboardTarget::modifiers(
                    x11, seat, data, modifiers, serial,
                );
            }
            Self::Wayland(surface) => {
                smithay::input::keyboard::KeyboardTarget::modifiers(
                    surface.as_ref(),
                    seat,
                    data,
                    modifiers,
                    serial,
                );
            }
        }
    }
}

// -- KeyboardTarget implementation --

impl smithay::input::keyboard::KeyboardTarget<WaylandState> for KeyboardFocusTarget {
    fn enter(
        &self,
        seat: &Seat<WaylandState>,
        data: &mut WaylandState,
        keys: Vec<KeysymHandle<'_>>,
        serial: Serial,
    ) {
        match self {
            KeyboardFocusTarget::Window(w) => {
                if let Some(target) = WindowKeyboardTarget::for_window(w) {
                    target.enter(seat, data, keys, serial);
                }
            }
            KeyboardFocusTarget::WlSurface(surface) => {
                smithay::input::keyboard::KeyboardTarget::enter(surface, seat, data, keys, serial);
            }
            KeyboardFocusTarget::Popup(p) => {
                smithay::input::keyboard::KeyboardTarget::enter(
                    p.wl_surface(),
                    seat,
                    data,
                    keys,
                    serial,
                );
            }
        }
    }

    fn leave(&self, seat: &Seat<WaylandState>, data: &mut WaylandState, serial: Serial) {
        match self {
            KeyboardFocusTarget::Window(w) => {
                if let Some(target) = WindowKeyboardTarget::for_window(w) {
                    target.leave(seat, data, serial);
                }
            }
            KeyboardFocusTarget::WlSurface(surface) => {
                smithay::input::keyboard::KeyboardTarget::leave(surface, seat, data, serial);
            }
            KeyboardFocusTarget::Popup(p) => {
                smithay::input::keyboard::KeyboardTarget::leave(p.wl_surface(), seat, data, serial);
            }
        }
    }

    fn key(
        &self,
        seat: &Seat<WaylandState>,
        data: &mut WaylandState,
        key: KeysymHandle<'_>,
        state: KeyState,
        serial: Serial,
        time: InputTime,
    ) {
        match self {
            KeyboardFocusTarget::Window(w) => {
                if let Some(target) = WindowKeyboardTarget::for_window(w) {
                    target.key(seat, data, key, state, serial, time);
                }
            }
            KeyboardFocusTarget::WlSurface(surface) => {
                smithay::input::keyboard::KeyboardTarget::key(
                    surface, seat, data, key, state, serial, time,
                );
            }
            KeyboardFocusTarget::Popup(p) => {
                smithay::input::keyboard::KeyboardTarget::key(
                    p.wl_surface(),
                    seat,
                    data,
                    key,
                    state,
                    serial,
                    time,
                );
            }
        }
    }

    fn key_repeat(
        &self,
        seat: &Seat<WaylandState>,
        data: &mut WaylandState,
        key: KeysymHandle<'_>,
        serial: Serial,
        time: InputTime,
    ) {
        match self {
            KeyboardFocusTarget::Window(w) => {
                if let Some(target) = WindowKeyboardTarget::for_window(w) {
                    target.key_repeat(seat, data, key, serial, time);
                }
            }
            KeyboardFocusTarget::WlSurface(surface) => {
                smithay::input::keyboard::KeyboardTarget::key_repeat(
                    surface, seat, data, key, serial, time,
                );
            }
            KeyboardFocusTarget::Popup(p) => {
                smithay::input::keyboard::KeyboardTarget::key_repeat(
                    p.wl_surface(),
                    seat,
                    data,
                    key,
                    serial,
                    time,
                );
            }
        }
    }

    fn modifiers(
        &self,
        seat: &Seat<WaylandState>,
        data: &mut WaylandState,
        modifiers: ModifiersState,
        serial: Serial,
    ) {
        match self {
            KeyboardFocusTarget::Window(w) => {
                if let Some(target) = WindowKeyboardTarget::for_window(w) {
                    target.modifiers(seat, data, modifiers, serial);
                }
            }
            KeyboardFocusTarget::WlSurface(surface) => {
                smithay::input::keyboard::KeyboardTarget::modifiers(
                    surface, seat, data, modifiers, serial,
                );
            }
            KeyboardFocusTarget::Popup(p) => {
                smithay::input::keyboard::KeyboardTarget::modifiers(
                    p.wl_surface(),
                    seat,
                    data,
                    modifiers,
                    serial,
                );
            }
        }
    }
}

// -- PointerTarget implementation --

fn record_pointer_position(
    data: &mut WaylandState,
    surface: &WlSurface,
    position: Point<f64, Logical>,
) {
    let last = &mut data.native.runtime.last_pointer_motion;
    if let Some((last_surface, last_position)) = last
        && last_surface == surface
    {
        *last_position = position;
    } else {
        *last = Some((surface.downgrade(), position));
    }
}

impl smithay::input::pointer::PointerTarget<WaylandState> for PointerFocusTarget {
    fn enter(
        &self,
        seat: &Seat<WaylandState>,
        data: &mut WaylandState,
        event: &smithay::input::pointer::MotionEvent,
    ) {
        self.with_surface(|surface| {
            record_pointer_position(data, surface, event.location);
            smithay::input::pointer::PointerTarget::enter(surface, seat, data, event);
            crate::backend::wayland::input::pointer::activate_for_focus(
                &data.native.pointer,
                surface,
                event.location,
            );
        });
    }

    fn motion(
        &self,
        seat: &Seat<WaylandState>,
        data: &mut WaylandState,
        event: &smithay::input::pointer::MotionEvent,
    ) {
        self.with_surface(|surface| {
            record_pointer_position(data, surface, event.location);
            smithay::input::pointer::PointerTarget::motion(surface, seat, data, event);
            crate::backend::wayland::input::pointer::activate_for_focus(
                &data.native.pointer,
                surface,
                event.location,
            );
        });
    }

    fn relative_motion(
        &self,
        seat: &Seat<WaylandState>,
        data: &mut WaylandState,
        event: &smithay::input::pointer::RelativeMotionEvent,
    ) {
        self.with_surface(|surface| {
            smithay::input::pointer::PointerTarget::relative_motion(surface, seat, data, event)
        });
    }

    fn button(
        &self,
        seat: &Seat<WaylandState>,
        data: &mut WaylandState,
        event: &smithay::input::pointer::ButtonEvent,
    ) {
        self.with_surface(|surface| {
            smithay::input::pointer::PointerTarget::button(surface, seat, data, event)
        });
    }

    fn axis(
        &self,
        seat: &Seat<WaylandState>,
        data: &mut WaylandState,
        frame: smithay::input::pointer::AxisFrame,
    ) {
        self.with_surface(|surface| {
            smithay::input::pointer::PointerTarget::axis(surface, seat, data, frame)
        });
    }

    fn frame(&self, seat: &Seat<WaylandState>, data: &mut WaylandState) {
        self.with_surface(|surface| {
            smithay::input::pointer::PointerTarget::frame(surface, seat, data)
        });
    }

    fn gesture_swipe_begin(
        &self,
        seat: &Seat<WaylandState>,
        data: &mut WaylandState,
        event: &smithay::input::pointer::GestureSwipeBeginEvent,
    ) {
        self.with_surface(|surface| {
            smithay::input::pointer::PointerTarget::gesture_swipe_begin(surface, seat, data, event)
        });
    }

    fn gesture_swipe_update(
        &self,
        seat: &Seat<WaylandState>,
        data: &mut WaylandState,
        event: &smithay::input::pointer::GestureSwipeUpdateEvent,
    ) {
        self.with_surface(|surface| {
            smithay::input::pointer::PointerTarget::gesture_swipe_update(surface, seat, data, event)
        });
    }

    fn gesture_swipe_end(
        &self,
        seat: &Seat<WaylandState>,
        data: &mut WaylandState,
        event: &smithay::input::pointer::GestureSwipeEndEvent,
    ) {
        self.with_surface(|surface| {
            smithay::input::pointer::PointerTarget::gesture_swipe_end(surface, seat, data, event)
        });
    }

    fn gesture_pinch_begin(
        &self,
        seat: &Seat<WaylandState>,
        data: &mut WaylandState,
        event: &smithay::input::pointer::GesturePinchBeginEvent,
    ) {
        self.with_surface(|surface| {
            smithay::input::pointer::PointerTarget::gesture_pinch_begin(surface, seat, data, event)
        });
    }

    fn gesture_pinch_update(
        &self,
        seat: &Seat<WaylandState>,
        data: &mut WaylandState,
        event: &smithay::input::pointer::GesturePinchUpdateEvent,
    ) {
        self.with_surface(|surface| {
            smithay::input::pointer::PointerTarget::gesture_pinch_update(surface, seat, data, event)
        });
    }

    fn gesture_pinch_end(
        &self,
        seat: &Seat<WaylandState>,
        data: &mut WaylandState,
        event: &smithay::input::pointer::GesturePinchEndEvent,
    ) {
        self.with_surface(|surface| {
            smithay::input::pointer::PointerTarget::gesture_pinch_end(surface, seat, data, event)
        });
    }

    fn gesture_hold_begin(
        &self,
        seat: &Seat<WaylandState>,
        data: &mut WaylandState,
        event: &smithay::input::pointer::GestureHoldBeginEvent,
    ) {
        self.with_surface(|surface| {
            smithay::input::pointer::PointerTarget::gesture_hold_begin(surface, seat, data, event)
        });
    }

    fn gesture_hold_end(
        &self,
        seat: &Seat<WaylandState>,
        data: &mut WaylandState,
        event: &smithay::input::pointer::GestureHoldEndEvent,
    ) {
        self.with_surface(|surface| {
            smithay::input::pointer::PointerTarget::gesture_hold_end(surface, seat, data, event)
        });
    }

    fn leave(
        &self,
        seat: &Seat<WaylandState>,
        data: &mut WaylandState,
        serial: Serial,
        time: InputTime,
    ) {
        data.native.runtime.last_pointer_motion = None;
        self.with_surface(|surface| {
            smithay::input::pointer::PointerTarget::leave(surface, seat, data, serial, time)
        });
    }
}

// -- TouchTarget implementation --

impl smithay::input::touch::TouchTarget<WaylandState> for PointerFocusTarget {
    fn down(
        &self,
        seat: &Seat<WaylandState>,
        data: &mut WaylandState,
        event: &smithay::input::touch::DownEvent,
    ) {
        self.with_surface(|surface| {
            smithay::input::touch::TouchTarget::down(surface, seat, data, event)
        });
    }

    fn up(
        &self,
        seat: &Seat<WaylandState>,
        data: &mut WaylandState,
        event: &smithay::input::touch::UpEvent,
    ) {
        self.with_surface(|surface| {
            smithay::input::touch::TouchTarget::up(surface, seat, data, event)
        });
    }

    fn motion(
        &self,
        seat: &Seat<WaylandState>,
        data: &mut WaylandState,
        event: &smithay::input::touch::MotionEvent,
    ) {
        self.with_surface(|surface| {
            smithay::input::touch::TouchTarget::motion(surface, seat, data, event)
        });
    }

    fn frame(
        &self,
        seat: &Seat<WaylandState>,
        data: &mut WaylandState,
        marker: smithay::input::touch::FrameMarker,
    ) {
        self.with_surface(|surface| {
            smithay::input::touch::TouchTarget::frame(surface, seat, data, marker)
        });
    }

    fn cancel(
        &self,
        seat: &Seat<WaylandState>,
        data: &mut WaylandState,
        marker: smithay::input::touch::FrameMarker,
    ) {
        self.with_surface(|surface| {
            smithay::input::touch::TouchTarget::cancel(surface, seat, data, marker)
        });
    }

    fn shape(
        &self,
        seat: &Seat<WaylandState>,
        data: &mut WaylandState,
        event: &smithay::input::touch::ShapeEvent,
    ) {
        self.with_surface(|surface| {
            smithay::input::touch::TouchTarget::shape(surface, seat, data, event)
        });
    }

    fn orientation(
        &self,
        seat: &Seat<WaylandState>,
        data: &mut WaylandState,
        event: &smithay::input::touch::OrientationEvent,
    ) {
        self.with_surface(|surface| {
            smithay::input::touch::TouchTarget::orientation(surface, seat, data, event)
        });
    }

    fn last_frame(
        &self,
        seat: &Seat<WaylandState>,
        data: &mut WaylandState,
    ) -> Option<smithay::input::touch::FrameMarker> {
        let surface = self.wl_surface()?;
        smithay::input::touch::TouchTarget::last_frame(surface.as_ref(), seat, data)
    }
}
