#![allow(clippy::too_many_arguments)]
//! The [`DrawContext`] drawing context.
//!
//! `DrawContext` owns an X11 display connection, a pixmap, a GC, and a fontset.
//! All bar rendering goes through this type.
//!
//! # Lifecycle
//!
//! ```text
//! DrawContext::new()          – open display, create pixmap + GC
//!   └─ fontset_create – load fonts into the fontset vector
//!   └─ set_scheme     – choose the active color scheme
//!   └─ text / rect / circ / arrow  – render into the pixmap
//!   └─ map            – blit the pixmap to the target window
//! Drop                – free pixmap, GC, close display
//! ```
//!
//! This file owns the context's X11 resources, presentation targets and
//! drawing primitives. Image uploads, color allocation and text rendering
//! live in the `image`, `scheme` and `text` sub-modules.

mod image;
mod scheme;
mod text;

use image::{CachedRgbaPicture, RgbaPictureKey};
use scheme::{BarSchemeKey, CachedBarScheme};
use text::zero_glyph_info;

use std::ffi::CString;
use std::os::raw::{c_int, c_ulong};
use std::ptr;

use x11rb::protocol::xproto::{Drawable, Window};

use std::collections::{HashMap, VecDeque};

use super::color::{AllocScheme, Cursor};
use super::ffi::{
    FC_CHARSET, FC_MATCH_PATTERN, FC_SCALABLE, FC_TRUE, FcCharSetAddChar, FcCharSetCreate,
    FcCharSetDestroy, FcConfigSubstitute, FcDefaultSubstitute, FcInit, FcNameParse, FcPattern,
    FcPatternAddBool, FcPatternAddCharSet, FcPatternDestroy, FcPatternDuplicate, XCloseDisplay,
    XCopyArea, XCreateFontCursor, XCreateGC, XCreatePixmap, XDefaultColormap, XDefaultDepth,
    XDefaultRootWindow, XDefaultScreen, XDefaultVisual, XDrawArc, XDrawRectangle, XFillArc,
    XFillPolygon, XFillRectangle, XFlush, XFreeCursor, XFreeGC, XFreePixmap, XGlyphInfo,
    XMapWindow, XMoveResizeWindow, XOpenDisplay, XPoint, XRenderFreePicture, XRenderPicture,
    XSetForeground, XSetLineAttributes, XUnmapWindow, XftCharExists, XftColor, XftColorFree,
    XftDraw, XftDrawCreate, XftDrawDestroy, XftDrawStringUtf8, XftFont, XftFontClose, XftFontMatch,
    XftFontOpenName, XftFontOpenPattern, XftInit, XftResult, XftTextExtentsUtf8, XlibGc,
};
use super::font::Fnt;

use crate::types::Rect as WmRect;

/// How many "no-match" codepoints we remember to avoid repeatedly trying to
/// find a fallback font for the same unrenderable character.
const NOMATCHES_LEN: usize = 64;
const TEXT_WIDTH_CACHE_LIMIT: usize = 2048;

// ── DrawContext ──────────────────────────────────────────────────────────────────────

/// The main drawing context.
///
/// Wraps an Xlib display, a server-side pixmap used as an off-screen buffer,
/// a graphics context (GC), the active color scheme, and the fontset.
// Note: the name `DrawContext` matches dwm's drawing context naming.
pub struct DrawContext {
    /// Pixmap / drawable width.
    pub w: u32,
    /// Pixmap / drawable height.
    pub h: u32,

    pub(super) display: *mut libc::c_void,
    pub(super) screen: i32,
    pub(super) root: Window,

    /// Off-screen pixmap — all drawing happens here, then [`DrawContext::map`] blits
    /// it to the real window.
    pub(super) drawable: Drawable,
    pub(super) gc: XlibGc,
    /// Xft surface bound to `drawable`, reused by every text cell until the
    /// backing pixmap changes.
    pub(super) xft_draw: *mut XftDraw,

    /// Active color scheme.
    scheme: Option<AllocScheme>,

    /// Bar colors allocated on this X display. Keeping this cache with the
    /// owning context avoids allocating the same Xft colors on every redraw.
    bar_scheme_cache: HashMap<BarSchemeKey, CachedBarScheme>,
    bar_scheme_order: VecDeque<BarSchemeKey>,
    allocated_colors: Vec<XftColor>,

    /// XRender source pictures uploaded for [`DrawContext::blit_rgba`], keyed
    /// by icon identity and sizes, bounded LRU by count and retained bytes.
    /// Only the original context (`owns_resources`) caches; shallow clones
    /// always upload per call.
    rgba_picture_cache: HashMap<RgbaPictureKey, CachedRgbaPicture>,
    rgba_picture_order: VecDeque<RgbaPictureKey>,
    /// XRender picture wrapping `drawable` reused as the `blit_rgba`
    /// destination; invalidated when `drawable` is recreated. Only the
    /// original context caches.
    drawable_picture: Option<XRenderPicture>,

    /// Loaded fontset (vector of fonts for fallback chain).
    pub fonts: Option<Vec<Fnt>>,

    depth: u8,
    visual: *mut libc::c_void,
    colormap: c_ulong,

    /// Ring buffer of codepoints for which no fallback font was found.
    nomatches: VecDeque<u32>,
    text_width_cache: HashMap<String, u32>,
    text_width_insertion_order: VecDeque<String>,

    /// Letter-spacing (px) applied to a font-run's first glyph when it follows
    /// an inline icon, giving icons symmetric breathing room; see
    /// [`crate::bar::text::boundary_gap_between`].
    icon_gap_px: u32,

    /// `true` only for the *original* `DrawContext` — clones do **not** own resources.
    owns_resources: bool,
}

// SAFETY: instantWM is single-threaded; no concurrent mutation.
unsafe impl Send for DrawContext {}
unsafe impl Sync for DrawContext {}

impl Clone for DrawContext {
    /// Produces a shallow clone that shares raw pointers but does **not** free
    /// them on drop.  Useful for short-lived drawing in helper functions.
    fn clone(&self) -> Self {
        Self {
            w: self.w,
            h: self.h,
            display: self.display,
            screen: self.screen,
            root: self.root,
            drawable: self.drawable,
            gc: self.gc,
            xft_draw: self.xft_draw,
            scheme: self.scheme.clone(),
            bar_scheme_cache: self.bar_scheme_cache.clone(),
            bar_scheme_order: self.bar_scheme_order.clone(),
            // A shallow context borrows color handles owned by the original.
            allocated_colors: Vec::new(),
            // Shallow clones never cache XRender pictures; only the original owns them.
            rgba_picture_cache: HashMap::new(),
            rgba_picture_order: VecDeque::new(),
            drawable_picture: None,
            fonts: self.fonts.clone(),
            depth: self.depth,
            visual: self.visual,
            colormap: self.colormap,
            nomatches: self.nomatches.clone(),
            text_width_cache: self.text_width_cache.clone(),
            text_width_insertion_order: self.text_width_insertion_order.clone(),
            icon_gap_px: self.icon_gap_px,
            owns_resources: false,
        }
    }
}

impl Drop for DrawContext {
    fn drop(&mut self) {
        // Drop fonts while the X display is still valid. `Fnt::drop()`
        // calls `XftFontClose`, which requires a live display.
        self.fonts.take();

        // Every context frees colors it allocated itself; only the original
        // context owns the shared pixmap, GC, fonts, and display connection.
        unsafe {
            if !self.display.is_null() {
                for entry in self.bar_scheme_cache.values_mut() {
                    for color in &mut entry.allocations {
                        XftColorFree(self.display, self.visual, self.colormap, color);
                    }
                }
                for color in &mut self.allocated_colors {
                    XftColorFree(self.display, self.visual, self.colormap, color);
                }
            }
            if self.owns_resources && !self.display.is_null() {
                // Free cached XRender pictures before their pixmaps and the
                // drawable they reference, and before closing the display.
                for (_, cached) in self.rgba_picture_cache.drain() {
                    XRenderFreePicture(self.display, cached.picture);
                    XFreePixmap(self.display, cached.pixmap);
                }
                if let Some(picture) = self.drawable_picture.take() {
                    XRenderFreePicture(self.display, picture);
                }
                if !self.xft_draw.is_null() {
                    XftDrawDestroy(self.xft_draw);
                }
                XFreePixmap(self.display, self.drawable);
                XFreeGC(self.display, self.gc);
                XCloseDisplay(self.display);
            }
        }
    }
}

// ── Construction & display accessors ─────────────────────────────────────────

impl DrawContext {
    /// Open an X display and initialise the drawing context.
    ///
    /// `display_name` overrides `$DISPLAY` when `Some`.
    pub fn new(display_name: Option<&str>) -> Result<Self, String> {
        unsafe {
            FcInit();
            XftInit();
        }

        let display_name_str = display_name
            .map(|s| s.to_string())
            .or_else(|| std::env::var("DISPLAY").ok());

        let display_name_cstring = display_name_str
            .as_ref()
            .and_then(|s| CString::new(s.as_str()).ok());
        let name_ptr = display_name_cstring
            .as_ref()
            .map(|cs| cs.as_ptr())
            .unwrap_or(ptr::null());

        let display = unsafe { XOpenDisplay(name_ptr) };
        if display.is_null() {
            return Err("cannot open display".to_string());
        }

        unsafe {
            let screen = XDefaultScreen(display);
            let root = XDefaultRootWindow(display);
            if root == 0 {
                XCloseDisplay(display);
                return Err("cannot get root window".to_string());
            }

            let visual = XDefaultVisual(display, screen);
            if visual.is_null() {
                XCloseDisplay(display);
                return Err("cannot get default visual".to_string());
            }

            let colormap = XDefaultColormap(display, screen);
            if colormap == 0 {
                XCloseDisplay(display);
                return Err("cannot get default colormap".to_string());
            }

            let depth = XDefaultDepth(display, screen);
            if depth <= 0 {
                XCloseDisplay(display);
                return Err("cannot get default depth".to_string());
            }

            let drawable = XCreatePixmap(display, root, 1, 1, depth as u32);
            if drawable == 0 {
                XCloseDisplay(display);
                return Err("cannot create pixmap".to_string());
            }

            let gc = XCreateGC(display, root, 0, ptr::null_mut());
            if gc.is_null() {
                XFreePixmap(display, drawable);
                XCloseDisplay(display);
                return Err("cannot create graphics context".to_string());
            }

            XSetLineAttributes(display, gc, 1, 0, 0, 0);

            let xft_draw = XftDrawCreate(display, drawable, visual, colormap);
            if xft_draw.is_null() {
                XFreeGC(display, gc);
                XFreePixmap(display, drawable);
                XCloseDisplay(display);
                return Err("cannot create Xft drawing surface".to_string());
            }

            Ok(Self {
                w: 1,
                h: 1,
                display,
                screen,
                root,
                drawable,
                gc,
                xft_draw,
                scheme: None,
                bar_scheme_cache: HashMap::new(),
                bar_scheme_order: VecDeque::new(),
                allocated_colors: Vec::new(),
                rgba_picture_cache: HashMap::new(),
                rgba_picture_order: VecDeque::new(),
                drawable_picture: None,
                fonts: None,
                depth: depth as u8,
                visual,
                colormap,
                nomatches: VecDeque::with_capacity(NOMATCHES_LEN),
                text_width_cache: HashMap::new(),
                text_width_insertion_order: VecDeque::new(),
                icon_gap_px: 0,
                owns_resources: true,
            })
        }
    }

    /// Raw Xlib display pointer (for callers that must call Xlib directly).
    #[inline]
    pub fn display(&self) -> *mut libc::c_void {
        self.display
    }

    /// True when the X11 display pointer is valid.
    #[inline]
    pub fn has_display(&self) -> bool {
        !self.display.is_null()
    }

    /// X screen number.
    #[inline]
    pub fn screen(&self) -> i32 {
        self.screen
    }

    /// Root window id.
    #[inline]
    pub fn root(&self) -> Window {
        self.root
    }

    /// Current off-screen drawable id.
    #[inline]
    pub fn drawable(&self) -> Drawable {
        self.drawable
    }

    /// Current graphics context handle.
    #[inline]
    pub fn gc(&self) -> XlibGc {
        self.gc
    }
}

// ── Pixmap / target management ───────────────────────────────────────────────

impl DrawContext {
    /// Resize the off-screen pixmap to `w × h` pixels.
    pub fn resize(&mut self, w: u32, h: u32) {
        if self.display.is_null() {
            return;
        }
        if w == 0 || h == 0 {
            return;
        }
        if self.w == w && self.h == h {
            return;
        }
        unsafe {
            let new_drawable = XCreatePixmap(self.display, self.root, w, h, self.depth as u32);
            if new_drawable == 0 {
                return;
            }
            let new_xft_draw =
                XftDrawCreate(self.display, new_drawable, self.visual, self.colormap);
            if new_xft_draw.is_null() {
                XFreePixmap(self.display, new_drawable);
                return;
            }
            if !self.xft_draw.is_null() {
                XftDrawDestroy(self.xft_draw);
            }
            // The cached destination picture references the old drawable;
            // release it before the pixmap is freed.
            if let Some(picture) = self.drawable_picture.take() {
                XRenderFreePicture(self.display, picture);
            }
            if self.drawable != 0 {
                XFreePixmap(self.display, self.drawable);
            }
            self.drawable = new_drawable;
            self.xft_draw = new_xft_draw;
        }
        self.w = w;
        self.h = h;
    }

    /// Submit geometry and visibility on the painting connection so later
    /// copies cannot run against an old size or an unmapped target.
    pub fn present_window(&self, window: Window, bounds: WmRect, visible: bool) {
        if self.display.is_null() || window == 0 {
            return;
        }
        unsafe {
            if !visible || !bounds.size().is_positive() {
                XUnmapWindow(self.display, window.into());
            }
            if !bounds.size().is_positive() {
                return;
            }
            XMoveResizeWindow(
                self.display,
                window.into(),
                bounds.x,
                bounds.y,
                bounds.w as u32,
                bounds.h as u32,
            );
            if visible {
                XMapWindow(self.display, window.into());
            }
        }
    }

    /// Commit presentation even when hidden bars have no snapshot to paint.
    pub fn flush(&self) {
        if !self.display.is_null() {
            unsafe {
                XFlush(self.display);
            }
        }
    }

    /// Blit a region of the off-screen pixmap to `window`.
    pub fn map(&self, window: Window, bounds: WmRect) {
        if self.display.is_null()
            || window == 0
            || self.drawable == 0
            || !bounds.size().is_positive()
        {
            return;
        }
        unsafe {
            XCopyArea(
                self.display,
                self.drawable,
                window,
                self.gc,
                bounds.x,
                bounds.y,
                bounds.w as u32,
                bounds.h as u32,
                bounds.x,
                bounds.y,
            );
            let _ = XFlush(self.display);
        }
    }
}

// ── Cursor management ─────────────────────────────────────────────────────────

impl DrawContext {
    /// Create a cursor from one of the standard X11 cursor shapes.
    pub fn cur_create(&self, shape: u32) -> Cursor {
        if self.display.is_null() {
            return Cursor::new(0);
        }
        let cursor = unsafe { XCreateFontCursor(self.display, shape) };
        Cursor::new(cursor)
    }

    /// Free a cursor previously created with [`cur_create`].
    pub fn cur_free(&self, cursor: &Cursor) {
        if self.display.is_null() || cursor.cursor == 0 {
            return;
        }
        unsafe { XFreeCursor(self.display, cursor.cursor) };
    }
}

// ── Font / fontset management ─────────────────────────────────────────────────

impl DrawContext {
    /// Set the pixel gap inserted before a font-run whose first glyph borders
    /// an inline icon (symmetric nerd-font breathing room). Measured from the
    /// configured text size; see [`crate::bar::text::icon_boundary_pad_px`].
    pub fn set_icon_gap_px(&mut self, gap_px: u32) {
        self.icon_gap_px = gap_px;
    }

    /// Load a fontset from role-tagged font name strings.
    ///
    /// Role metadata survives missing faces, so the renderer never relies on
    /// a fragile "second successfully loaded font is icons" convention.
    pub(crate) fn fontset_create(
        &mut self,
        font_names: &[(crate::bar::text::FontRole, &str)],
    ) -> Result<(), String> {
        if self.display.is_null() {
            return Err("cannot load fonts without an X11 display".to_string());
        }
        let mut fonts = Vec::new();
        for &(role, name) in font_names {
            if let Some(fnt) = self.load_font_by_name(role, name)? {
                fonts.push(fnt);
            }
        }
        if fonts.is_empty() {
            return Err("none of the configured fonts could be loaded".to_string());
        }
        for &(role, name) in font_names {
            if !fonts.iter().any(|font| font.role == role) {
                return Err(format!(
                    "configured {role:?} font '{name}' could not be loaded"
                ));
            }
        }
        self.fonts = Some(fonts);
        self.text_width_cache.clear();
        self.text_width_insertion_order.clear();
        Ok(())
    }

    /// Load a single font by name string, returning a [`Fnt`].
    fn load_font_by_name(
        &self,
        role: crate::bar::text::FontRole,
        name: &str,
    ) -> Result<Option<Fnt>, String> {
        self.xfont_create(role, Some(name), None)
    }

    /// Core font-loading helper: either open by name or by Fontconfig pattern.
    ///
    /// Exactly one of `fontname` / `fontpattern` must be `Some`.
    pub(super) fn xfont_create(
        &self,
        role: crate::bar::text::FontRole,
        fontname: Option<&str>,
        fontpattern: Option<*mut FcPattern>,
    ) -> Result<Option<Fnt>, String> {
        if self.display.is_null() {
            return Ok(None);
        }
        let xfont: *mut XftFont;
        let pattern: *mut FcPattern;
        let owns_pattern: bool;

        if let Some(name) = fontname {
            let c_name = CString::new(name).map_err(|_| "Invalid font name")?;
            xfont = unsafe { XftFontOpenName(self.display, self.screen, c_name.as_ptr()) };
            if xfont.is_null() {
                eprintln!("draw: cannot load font '{}'", name);
                return Ok(None);
            }
            pattern = unsafe { FcNameParse(c_name.as_ptr() as *const u8) };
            owns_pattern = true;
            if pattern.is_null() {
                eprintln!("draw: cannot parse font name '{}' to Fc pattern", name);
                unsafe { XftFontClose(self.display, xfont) };
                return Ok(None);
            }
        } else if let Some(pat) = fontpattern {
            xfont = unsafe { XftFontOpenPattern(self.display, pat) };
            if xfont.is_null() {
                eprintln!("draw: cannot load font from Fc pattern");
                return Ok(None);
            }
            pattern = pat;
            owns_pattern = false;
        } else {
            return Err("xfont_create: no font name or pattern provided".to_string());
        }

        let (ascent, descent) = unsafe { ((*xfont).ascent, (*xfont).descent) };

        Ok(Some(Fnt {
            role,
            display: self.display,
            h: (ascent + descent) as u32,
            xfont,
            pattern,
            owns_pattern,
            ascent,
            owns_resources: true,
        }))
    }
}

// ── Text metrics ─────────────────────────────────────────────────────────────

impl DrawContext {
    /// Return the pixel width of `text` rendered with the current fontset.
    ///
    /// Returns `0` if no fontset is loaded or `text` is empty.
    pub fn fontset_getwidth(&mut self, text: &str) -> u32 {
        if self.fonts.is_none() || text.is_empty() {
            return 0;
        }
        if let Some(width) = self.text_width_cache.get(text) {
            return *width;
        }
        // `text(x=0, y=0, w=0, h=0, …)` measures without rendering.
        let width = self.text(WmRect::default(), 0, text, false, 0) as u32;
        if self.text_width_cache.len() >= TEXT_WIDTH_CACHE_LIMIT
            && let Some(oldest) = self.text_width_insertion_order.pop_front()
        {
            self.text_width_cache.remove(oldest.as_str());
        }
        let owned = text.to_owned();
        self.text_width_cache.insert(owned.clone(), width);
        self.text_width_insertion_order.push_back(owned);
        width
    }

    /// Return the advance width (in pixels) of `text` rendered with `font`.
    pub fn font_getexts(&self, font: &Fnt, text: &[u8]) -> u32 {
        if text.is_empty() {
            return 0;
        }
        if self.display.is_null() {
            return 0;
        }
        let mut ext = zero_glyph_info();
        unsafe {
            XftTextExtentsUtf8(
                self.display,
                font.xfont,
                text.as_ptr(),
                text.len() as c_int,
                &mut ext,
            );
        }
        ext.x_off as u32
    }
}

// ── Primitive drawing ─────────────────────────────────────────────────────────

impl DrawContext {
    /// Fill or stroke a rectangle.
    ///
    /// * `filled` — fill if `true`, stroke outline if `false`.
    /// * `invert` — swap foreground/background colors.
    pub fn rect(&self, bounds: WmRect, filled: bool, invert: bool) {
        if self.display.is_null() || !bounds.size().is_positive() {
            return;
        }
        let Some(ref scheme) = self.scheme else {
            return;
        };

        let pixel = if invert {
            scheme.background.pixel()
        } else {
            scheme.foreground.pixel()
        };
        let WmRect { x, y, w, h } = bounds;
        let width = w as u32;
        let height = h as u32;

        unsafe {
            XSetForeground(self.display, self.gc, pixel as c_ulong);
            if filled {
                XFillRectangle(self.display, self.drawable, self.gc, x, y, width, height);
            } else {
                XDrawRectangle(
                    self.display,
                    self.drawable,
                    self.gc,
                    x,
                    y,
                    width.saturating_sub(1),
                    height.saturating_sub(1),
                );
            }
        }
    }

    /// Fill or stroke an ellipse inscribed in the given bounding box.
    ///
    /// * `filled` — fill if `true`, stroke if `false`.
    /// * `invert` — swap foreground/background colors.
    pub fn circ(&self, bounds: WmRect, filled: bool, invert: bool) {
        if self.display.is_null() || !bounds.size().is_positive() {
            return;
        }
        let Some(ref scheme) = self.scheme else {
            return;
        };

        let pixel = if invert {
            scheme.background.pixel()
        } else {
            scheme.foreground.pixel()
        };
        let WmRect { x, y, w, h } = bounds;
        let width = w as u32;
        let height = h as u32;

        let (aw, ah) = if filled {
            (width, height)
        } else {
            (width.saturating_sub(1), height.saturating_sub(1))
        };

        unsafe {
            XSetForeground(self.display, self.gc, pixel as c_ulong);
            if filled {
                XFillArc(
                    self.display,
                    self.drawable,
                    self.gc,
                    x,
                    y,
                    aw,
                    ah,
                    0,
                    360 * 64,
                );
            } else {
                XDrawArc(
                    self.display,
                    self.drawable,
                    self.gc,
                    x,
                    y,
                    aw,
                    ah,
                    0,
                    360 * 64,
                );
            }
        }
    }

    /// Draw a filled arrow (triangle) pointing left or right.
    ///
    /// * `direction` — `true` = left-to-right, `false` = right-to-left.
    /// * `slash`     — if `true` the trailing edge is a vertical slash rather
    ///   than a horizontal midpoint.
    pub fn arrow(&self, bounds: WmRect, direction: bool, slash: bool) {
        if self.display.is_null() || !bounds.size().is_positive() {
            return;
        }
        let Some(ref scheme) = self.scheme else {
            return;
        };

        let (Ok(x), Ok(y), Ok(width), Ok(height)) = (
            i16::try_from(bounds.x),
            i16::try_from(bounds.y),
            i16::try_from(bounds.w),
            i16::try_from(bounds.h),
        ) else {
            return;
        };
        let origin_x = if direction { x } else { x + width };
        let delta_x = if direction { width } else { -width };
        let tip_y = if slash {
            if direction { 0 } else { height }
        } else {
            height / 2
        };

        unsafe {
            XSetForeground(self.display, self.gc, scheme.background.pixel() as c_ulong);
            let mut pts = [
                XPoint { x: origin_x, y },
                XPoint {
                    x: (origin_x as i32 + delta_x as i32) as i16,
                    y: y + tip_y,
                },
                XPoint {
                    x: origin_x,
                    y: y + height,
                },
            ];
            XFillPolygon(
                self.display,
                self.drawable,
                self.gc,
                pts.as_mut_ptr(),
                3,
                1, // Complex shape
                0, // CoordModeOrigin
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ColorScheme;
    use crate::types::Rgba;

    #[test]
    #[ignore = "requires a dedicated Xvfb display"]
    fn presentation_resizes_and_maps_before_copying_pixels() {
        use x11rb::connection::Connection;
        use x11rb::protocol::xproto::{ConnectionExt, CreateWindowAux, ImageFormat, WindowClass};
        let (conn, screen) = x11rb::connect(None).unwrap();
        let root = conn.setup().roots[screen].root;
        let window = conn.generate_id().unwrap();
        conn.create_window(
            0,
            window,
            root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_OUTPUT,
            0,
            &CreateWindowAux::new(),
        )
        .unwrap()
        .check()
        .unwrap();
        let mut ctx = DrawContext::new(None).unwrap();
        ctx.resize(80, 40);
        let white = Rgba::rgb(1.0, 1.0, 1.0);
        ctx.set_bar_scheme(&ColorScheme {
            foreground: white,
            background: white,
            detail: white,
        });
        let bounds = WmRect::new(0, 0, 80, 40);
        ctx.rect(bounds, true, false);
        ctx.present_window(window, bounds, true);
        ctx.map(window, bounds);
        // Wait for the painting connection only after the copy. This must
        // also complete its preceding resize and map, without an expose redraw.
        unsafe extern "C" {
            fn XSync(display: *mut libc::c_void, discard: c_int) -> c_int;
        }
        unsafe {
            XSync(ctx.display, 0);
        }
        let pixel = conn
            .get_image(ImageFormat::Z_PIXMAP, window, 79, 39, 1, 1, u32::MAX)
            .unwrap()
            .reply()
            .unwrap();
        assert_eq!(&pixel.data[..3], &[255, 255, 255]);
        conn.destroy_window(window).unwrap().check().unwrap();
    }
}
