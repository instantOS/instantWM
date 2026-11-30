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

mod text;
use text::zero_glyph_info;

use std::ffi::CString;
use std::os::raw::{c_int, c_ulong};
use std::ptr;
use std::sync::Arc;

use x11rb::protocol::xproto::{Drawable, Window};

use std::collections::{HashMap, VecDeque};

use crate::types::Size;

use super::color::{AllocScheme, Color, Cursor};
use super::ffi::{
    FC_CHARSET, FC_MATCH_PATTERN, FC_SCALABLE, FC_TRUE, FcCharSetAddChar, FcCharSetCreate,
    FcCharSetDestroy, FcConfigSubstitute, FcDefaultSubstitute, FcInit, FcNameParse, FcPattern,
    FcPatternAddBool, FcPatternAddCharSet, FcPatternDestroy, FcPatternDuplicate, PICT_OP_OVER,
    PICT_STANDARD_ARGB32, XCloseDisplay, XCopyArea, XCreateFontCursor, XCreateGC, XCreateImage,
    XCreatePixmap, XDefaultColormap, XDefaultDepth, XDefaultRootWindow, XDefaultScreen,
    XDefaultVisual, XDestroyImage, XDrawArc, XDrawRectangle, XFillArc, XFillPolygon,
    XFillRectangle, XFlush, XFreeCursor, XFreeGC, XFreePixmap, XGlyphInfo, XMapWindow,
    XMoveResizeWindow, XOpenDisplay, XPoint, XPutImage, XRenderColor, XRenderComposite,
    XRenderCreatePicture, XRenderFindStandardFormat, XRenderFindVisualFormat, XRenderFreePicture,
    XRenderPicture, XSetForeground, XSetLineAttributes, XUnmapWindow, XftCharExists, XftColor,
    XftColorAllocName, XftColorAllocValue, XftColorFree, XftDraw, XftDrawCreate, XftDrawDestroy,
    XftDrawStringUtf8, XftFont, XftFontClose, XftFontMatch, XftFontOpenName, XftFontOpenPattern,
    XftInit, XftResult, XftTextExtentsUtf8, XlibGc, Z_PIXMAP,
};
use super::font::Fnt;

use crate::bar::image::Rgba8Image;
use crate::types::Rect as WmRect;

/// How many "no-match" codepoints we remember to avoid repeatedly trying to
/// find a fallback font for the same unrenderable character.
const NOMATCHES_LEN: usize = 64;
const TEXT_WIDTH_CACHE_LIMIT: usize = 2048;
const BAR_SCHEME_CACHE_LIMIT: usize = 256;

struct CachedBarScheme {
    scheme: AllocScheme,
    // Keep the original allocation values (before alpha adjustment) for Xft.
    allocations: Vec<XftColor>,
}

impl Clone for CachedBarScheme {
    fn clone(&self) -> Self {
        Self {
            scheme: self.scheme.clone(),
            // Shallow drawing contexts borrow the original's colors.
            allocations: Vec::new(),
        }
    }
}

/// Number of cached XRender source pictures kept for [`DrawContext::blit_rgba`].
const RGBA_PICTURE_CACHE_LIMIT: usize = 64;

/// Upper bound on icon pixel bytes retained by cached source pictures. Entries
/// keep their source `Arc` alive, so stale icons (and icons of removed tray
/// items) stay pinned until evicted. Real tray artwork is a few KiB; this cap
/// only matters under churn.
const RGBA_PICTURE_CACHE_BYTES: usize = 512 * 1024;

/// Largest source bitmap worth caching. Uploads are already scaled to the
/// rendered size, so caching a huge source saves almost no per-repaint work
/// while pinning its bytes for as long as the entry lives. Typical tray icons
/// (16–64 px) are well under this; 1M-pixel `IconPixmap` payloads are not
/// cached and keep the old per-call path.
const RGBA_PICTURE_CACHE_MAX_SOURCE_BYTES: usize = 64 * 1024;

/// Key for an uploaded XRender source picture in `DrawContext::rgba_picture_cache`.
///
/// `source` is the data pointer of the `Arc<[u8]>` icon pixels. The cache holds
/// an `Arc` clone ([`CachedRgbaPicture`]) so a live entry's pointer can
/// never be recycled by a later allocation, and icon pixels are replaced —
/// never mutated in place — when they change, so a stable pointer means stable
/// contents. `rendered_size` is the destination size the picture is pre-scaled
/// to; destination *position* is applied at composite time and is not part of
/// the key.
#[derive(Clone, PartialEq, Eq, Hash)]
struct RgbaPictureKey {
    source: *const u8,
    source_len: usize,
    source_size: Size,
    rendered_size: Size,
}

/// An uploaded depth-32 XRender source picture plus the pixmap backing it.
struct CachedRgbaPicture {
    picture: XRenderPicture,
    pixmap: Drawable,
    /// Keep the `Arc<[u8]>` backing `key.source` alive for this entry's lifetime.
    _source: Arc<[u8]>,
}

/// Cache key for an allocated bar scheme: `[foreground, background, detail]`,
/// quantized to
/// bytes.
///
/// Keying on the quantized components rather than the raw `f32` bits means
/// `-0.0` and `0.0` — and every pair that renders to the same pixel — share a
/// single entry instead of each allocating their own Xft color.
type BarSchemeKey = [crate::types::Rgba8; 3];

fn bar_scheme_key(scheme: &crate::types::ColorScheme) -> BarSchemeKey {
    [
        scheme.foreground.to_rgba8(),
        scheme.background.to_rgba8(),
        scheme.detail.to_rgba8(),
    ]
}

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

    /// Composite non-premultiplied RGBA8 pixels over the off-screen pixmap.
    ///
    /// The source is scaled to exactly fill `bounds`, uploaded to a depth-32
    /// pixmap and alpha-composited with XRender `PictOpOver`. Which source
    /// pixel lands on which destination pixel is decided by [`Rgba8Image`],
    /// shared with the Wayland painter; only the conversion to X11's
    /// premultiplied BGRA is local.
    ///
    /// Pixels arrive as a shared [`Arc`]; callers replace the `Arc` (never
    /// mutate it in place) when icon pixels change. On the original context
    /// the uploaded XRender source picture is **cached** keyed by the icon
    /// `Arc`'s identity plus source and rendered sizes, so a repaint that
    /// re-draws an unchanged icon skips rescaling, the pixel upload, the
    /// temporary pixmap/GC, and picture creation; per repaint only
    /// `XRenderComposite` is emitted. The cached `Arc` keeps the keyed pointer
    /// valid. The destination picture on the off-screen pixmap is likewise
    /// reused across calls until [`DrawContext::resize`] recreates the pixmap.
    /// Sources larger than [`RGBA_PICTURE_CACHE_MAX_SOURCE_BYTES`] take the
    /// uncached path: their upload is already rendered-size, so caching them
    /// would pin megabytes for almost no saved work. The cache is bounded by
    /// entry count and retained icon bytes (least-recently-used eviction frees
    /// server resources); shallow clones
    /// never cache. Everything cached is released on drop. Every bar draw ends with `map`, which flushes once, so icon
    /// uploads pipeline into the same non-blocking presentation batch.
    pub fn blit_rgba(&mut self, bounds: WmRect, source_size: Size, src_rgba: &Arc<[u8]>) {
        if self.display.is_null() || !bounds.size().is_positive() {
            return;
        }
        let src_pixels: &[u8] = src_rgba.as_ref();
        let Some(source) = Rgba8Image::new(src_pixels, source_size) else {
            return;
        };

        let rendered_size = Size::new(bounds.w, bounds.h);
        let display = self.display;

        // ── Source picture: premultiplied, scaled icon on a depth-32 pixmap ──
        // The destination picture is always cacheable; the source only while
        // retaining its pixels is cheap (see `RGBA_PICTURE_CACHE_MAX_SOURCE_BYTES`).
        let use_cache = self.owns_resources;
        let cache_key = (use_cache && src_pixels.len() <= RGBA_PICTURE_CACHE_MAX_SOURCE_BYTES)
            .then(|| RgbaPictureKey {
                source: Arc::as_ptr(src_rgba).cast::<u8>(),
                source_len: src_pixels.len(),
                source_size,
                rendered_size,
            });
        let mut temp_pixmap: Drawable = 0;
        let mut temp_picture: XRenderPicture = 0;

        let cached_src = match &cache_key {
            Some(key) => self.cached_source_picture(key),
            None => None,
        };

        let src_picture = if let Some(picture) = cached_src {
            picture
        } else {
            // Scale to destination size and convert to premultiplied BGRA, the
            // byte order of depth-32 ZPixmap pixels on little-endian hosts.
            // The big-endian layout stores the same 0xAARRGGBB word
            // most-significant byte first.
            let buffer = premultiplied_scaled(&source, rendered_size);
            let Some((picture, pixmap)) = (unsafe {
                upload_source_picture(display, self.visual, self.root, rendered_size, &buffer)
            }) else {
                return;
            };
            if let Some(key) = cache_key {
                // The cached `Arc` clone keeps `key.source` alive.
                self.insert_cached_source_picture(key, picture, pixmap, src_rgba.clone());
            } else {
                temp_pixmap = pixmap;
                temp_picture = picture;
            }
            picture
        };

        // ── Destination picture: the off-screen pixmap ──
        let mut temp_dst_picture: XRenderPicture = 0;
        let dst_picture = unsafe { self.destination_picture(use_cache, &mut temp_dst_picture) };

        unsafe {
            if let Some(dst_picture) = dst_picture {
                XRenderComposite(
                    display,
                    PICT_OP_OVER,
                    src_picture,
                    0,
                    dst_picture,
                    0,
                    0,
                    0,
                    0,
                    bounds.x,
                    bounds.y,
                    bounds.w as u32,
                    bounds.h as u32,
                );
            }
            // Release per-call temporaries; cached pictures stay alive.
            if temp_dst_picture != 0 {
                XRenderFreePicture(display, temp_dst_picture);
            }
            if temp_picture != 0 {
                XRenderFreePicture(display, temp_picture);
            }
            if temp_pixmap != 0 {
                XFreePixmap(display, temp_pixmap);
            }
        }
    }

    /// Look up a cached `blit_rgba` source picture, refreshing its
    /// least-recently-used position.
    fn cached_source_picture(&mut self, key: &RgbaPictureKey) -> Option<XRenderPicture> {
        let picture = self.rgba_picture_cache.get(key)?.picture;
        if let Some(position) = self.rgba_picture_order.iter().position(|k| k == key) {
            let key = self
                .rgba_picture_order
                .remove(position)
                .expect("position checked");
            self.rgba_picture_order.push_back(key);
        }
        Some(picture)
    }

    /// Insert a newly uploaded `blit_rgba` source picture, evicting the
    /// least-recently-used entry (freeing its server resources) while the
    /// cache exceeds [`RGBA_PICTURE_CACHE_LIMIT`] or
    /// [`RGBA_PICTURE_CACHE_BYTES`]. The newest entry is always kept, even if
    /// it alone exceeds the byte budget.
    fn insert_cached_source_picture(
        &mut self,
        key: RgbaPictureKey,
        picture: XRenderPicture,
        pixmap: Drawable,
        source: Arc<[u8]>,
    ) {
        self.rgba_picture_order.push_back(key.clone());
        self.rgba_picture_cache.insert(
            key,
            CachedRgbaPicture {
                picture,
                pixmap,
                _source: source,
            },
        );
        let mut retained: usize = self
            .rgba_picture_cache
            .values()
            .map(|cached| cached._source.len())
            .sum();
        while (self.rgba_picture_cache.len() > RGBA_PICTURE_CACHE_LIMIT
            || (retained > RGBA_PICTURE_CACHE_BYTES && self.rgba_picture_cache.len() > 1))
            && let Some(oldest) = self.rgba_picture_order.pop_front()
            && let Some(cached) = self.rgba_picture_cache.remove(&oldest)
        {
            retained = retained.saturating_sub(cached._source.len());
            unsafe {
                XRenderFreePicture(self.display, cached.picture);
                XFreePixmap(self.display, cached.pixmap);
            }
        }
    }

    /// XRender picture wrapping `drawable` used as the `blit_rgba`
    /// destination. Cached on the original context; recreated by
    /// [`DrawContext::resize`]. Otherwise a per-call temporary is written to
    /// `temp` and returned for the caller to free.
    unsafe fn destination_picture(
        &mut self,
        cached: bool,
        temp: &mut XRenderPicture,
    ) -> Option<XRenderPicture> {
        if cached && let Some(picture) = self.drawable_picture {
            return Some(picture);
        }
        // SAFETY: caller guarantees a live display; `drawable` is live while
        // `self` is, and `format` comes from `XRenderFindVisualFormat`.
        let picture = unsafe {
            let format = XRenderFindVisualFormat(self.display, self.visual);
            if format.is_null() {
                return None;
            }
            XRenderCreatePicture(self.display, self.drawable, format, 0, std::ptr::null())
        };
        if picture == 0 {
            return None;
        }
        if cached {
            self.drawable_picture = Some(picture);
        } else {
            *temp = picture;
        }
        Some(picture)
    }
}

/// Scale `source` to `rendered_size` and convert to premultiplied BGRA, the
/// byte order of depth-32 ZPixmap pixels on little-endian hosts. The big-endian
/// layout stores the same 0xAARRGGBB word most-significant byte first. Sampling
/// is independent of destination position, so a synthetic origin-0 rectangle is
/// used. `rendered_size` must be positive.
fn premultiplied_scaled(source: &Rgba8Image<'_>, rendered_size: Size) -> Vec<u8> {
    let premultiply =
        |value: u8, alpha: u32| -> u8 { ((u16::from(value) * alpha as u16 + 127) / 255) as u8 };
    let width = rendered_size.w as usize;
    let height = rendered_size.h as usize;
    let dst = WmRect::new(0, 0, rendered_size.w, rendered_size.h);
    let mut buffer = vec![0u8; width * height * 4];
    for row in 0..rendered_size.h {
        let Some(source_row) = source.scaled_row(dst, row) else {
            continue;
        };
        for col in 0..rendered_size.w {
            let Some(color) = source_row.sample_scaled(col) else {
                continue;
            };
            let [r, g, b, a] = color.components();
            let alpha = u32::from(a);
            let di = (row as usize * width + col as usize) * 4;
            if cfg!(target_endian = "little") {
                buffer[di] = premultiply(b, alpha);
                buffer[di + 1] = premultiply(g, alpha);
                buffer[di + 2] = premultiply(r, alpha);
                buffer[di + 3] = a;
            } else {
                buffer[di] = a;
                buffer[di + 1] = premultiply(r, alpha);
                buffer[di + 2] = premultiply(g, alpha);
                buffer[di + 3] = premultiply(b, alpha);
            }
        }
    }
    buffer
}

/// Upload `buffer` (premultiplied BGRA, `size.w * size.h * 4` bytes) to a new
/// depth-32 pixmap and wrap it in an XRender `PictStandardARGB32` picture.
/// Returns the picture and its backing pixmap; the caller decides when to
/// free them. On failure any partial resource is released.
///
/// # Safety
/// `display` must be a valid `Display*`, `visual` a valid `Visual*`, `root` a
/// valid drawable on `display`, and `buffer` must hold `size.w * size.h * 4`
/// bytes. `size` must be positive.
unsafe fn upload_source_picture(
    display: *mut libc::c_void,
    visual: *mut libc::c_void,
    root: Window,
    size: Size,
    buffer: &[u8],
) -> Option<(XRenderPicture, Drawable)> {
    unsafe {
        // The upload buffer must come from libc's allocator because the
        // default XImage destructor calls `free` on it.
        let data_ptr = libc::malloc(buffer.len());
        if data_ptr.is_null() {
            return None;
        }
        std::ptr::copy_nonoverlapping(buffer.as_ptr(), data_ptr.cast(), buffer.len());

        let pixmap = XCreatePixmap(display, root, size.w as u32, size.h as u32, 32);
        if pixmap == 0 {
            libc::free(data_ptr);
            return None;
        }

        let image = XCreateImage(
            display,
            visual,
            32,
            Z_PIXMAP,
            0,
            data_ptr.cast(),
            size.w as u32,
            size.h as u32,
            32,
            0,
        );
        if image.is_null() {
            XFreePixmap(display, pixmap);
            libc::free(data_ptr);
            return None;
        }

        // Core-protocol PutImage requires the GC to match the destination
        // depth. `self.gc` belongs to the default visual (usually 24-bit),
        // so using it on a depth-32 pixmap is a BadMatch that would take
        // down the process; this upload needs its own depth-32 GC.
        let gc32 = XCreateGC(display, pixmap, 0, std::ptr::null_mut());
        if gc32.is_null() {
            XDestroyImage(image);
            XFreePixmap(display, pixmap);
            return None;
        }
        XPutImage(
            display,
            pixmap,
            gc32,
            image,
            0,
            0,
            0,
            0,
            size.w as u32,
            size.h as u32,
        );
        XFreeGC(display, gc32);
        XDestroyImage(image);

        let argb_format = XRenderFindStandardFormat(display, PICT_STANDARD_ARGB32);
        if argb_format.is_null() {
            XFreePixmap(display, pixmap);
            return None;
        }
        let picture = XRenderCreatePicture(display, pixmap, argb_format, 0, std::ptr::null());
        if picture == 0 {
            XFreePixmap(display, pixmap);
            return None;
        }
        Some((picture, pixmap))
    }
}

// ── Color scheme ─────────────────────────────────────────────────────────────

impl DrawContext {
    /// Replace the active color scheme.
    pub fn set_scheme(&mut self, scheme: AllocScheme) {
        self.scheme = Some(scheme);
    }

    /// Select a backend-neutral bar scheme from a bounded cache. Status
    /// producers can change colors indefinitely, so evicted schemes release
    /// their Xft allocations instead of retaining them until display shutdown.
    pub(crate) fn set_bar_scheme(&mut self, scheme: &crate::types::ColorScheme) {
        let key = bar_scheme_key(scheme);
        let allocated = if let Some(existing) = self.bar_scheme_cache.get(&key) {
            existing.scheme.clone()
        } else {
            let allocation_start = self.allocated_colors.len();
            let allocated = AllocScheme {
                foreground: self.clr_create_rgba(scheme.foreground),
                background: self.clr_create_rgba(scheme.background),
                detail: self.clr_create_rgba(scheme.detail),
            };
            let allocations = self.allocated_colors.split_off(allocation_start);
            self.bar_scheme_cache.insert(
                key,
                CachedBarScheme {
                    scheme: allocated.clone(),
                    allocations,
                },
            );
            self.bar_scheme_order.push_back(key);
            allocated
        };
        self.set_scheme(allocated);
        if self.bar_scheme_cache.len() > BAR_SCHEME_CACHE_LIMIT
            && let Some(oldest) = self.bar_scheme_order.pop_front()
            && let Some(mut entry) = self.bar_scheme_cache.remove(&oldest)
        {
            for color in &mut entry.allocations {
                unsafe { XftColorFree(self.display, self.visual, self.colormap, color) };
            }
        }
    }

    /// Read-only access to the active color scheme, if one is set.
    pub fn get_scheme(&self) -> Option<&AllocScheme> {
        self.scheme.as_ref()
    }

    /// Allocate a single color by name (e.g. `"#ff0000"` or `"red"`).
    pub fn clr_create(&mut self, clrname: &str) -> Result<Color, String> {
        if self.display.is_null() {
            return Err("X11 display not available".to_string());
        }
        let c_name = CString::new(clrname).map_err(|_| "Invalid color name")?;

        let mut color = XftColor {
            pixel: 0,
            color: XRenderColor {
                red: 0,
                green: 0,
                blue: 0,
                alpha: 0xFFFF,
            },
        };

        unsafe {
            let ok = XftColorAllocName(
                self.display,
                self.visual,
                self.colormap,
                c_name.as_ptr(),
                &mut color,
            );
            if ok == 0 {
                return Err(format!("cannot allocate color '{}'", clrname));
            }
            self.allocated_colors.push(color.clone());
            // Xlib drops the high byte; restore the full alpha.
            color.pixel |= 0xff << 24;
        }

        Ok(Color { color })
    }

    pub fn clr_create_rgba(&mut self, rgba: crate::types::color::Rgba) -> Color {
        let clamp = |v: f32| -> u16 {
            let v = v.clamp(0.0, 1.0);
            (v * 65535.0).round() as u16
        };
        let mut color = XftColor {
            pixel: 0,
            color: XRenderColor {
                red: clamp(rgba.r()),
                green: clamp(rgba.g()),
                blue: clamp(rgba.b()),
                alpha: clamp(rgba.a()),
            },
        };

        if self.display.is_null() {
            return Color { color };
        }

        unsafe {
            let mut render = color.color;
            let ok = XftColorAllocValue(
                self.display,
                self.visual,
                self.colormap,
                &mut render,
                &mut color,
            );
            if ok != 0 {
                self.allocated_colors.push(color.clone());
                color.pixel |= 0xff << 24;
            }
        }

        Color { color }
    }

    /// Allocate a color scheme from a slice of color name strings.
    ///
    /// Requires exactly 3 colors: foreground, background, detail.
    pub fn scm_create(&mut self, clrnames: &[&str]) -> Result<AllocScheme, String> {
        if clrnames.len() != 3 {
            return Err(format!(
                "scm_create requires exactly 3 colors (foreground, background, detail), got {}",
                clrnames.len()
            ));
        }
        let foreground = self.clr_create(clrnames[0])?;
        let background = self.clr_create(clrnames[1])?;
        let detail = self.clr_create(clrnames[2])?;
        Ok(AllocScheme {
            foreground,
            background,
            detail,
        })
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
mod cache_tests {
    use super::*;
    use crate::types::ColorScheme;
    use crate::types::Rgba;

    /// `premultiplied_scaled` scales nearest-neighbour, premultiplies, and
    /// emits premultiplied BGRA on little-endian hosts — the exact bytes a
    /// depth-32 upload needs. Destination position is irrelevant.
    #[test]
    fn premultiplied_scaled_scales_and_premultiplies() {
        // 1x1 opaque-red source upscaled 1x1 -> 2x2 replicates the pixel.
        let image = Rgba8Image::new(&[255, 0, 0, 255], Size::new(1, 1)).unwrap();
        let buffer = premultiplied_scaled(&image, Size::new(2, 2));
        let pixel = if cfg!(target_endian = "little") {
            [0, 0, 255, 255]
        } else {
            [255, 255, 0, 0]
        };
        assert_eq!(buffer, pixel.repeat(4));

        // 50% alpha premultiplies color; byte order flips on big-endian.
        let image = Rgba8Image::new(&[200, 100, 50, 128], Size::new(1, 1)).unwrap();
        let buffer = premultiplied_scaled(&image, Size::new(1, 1));
        let premultiply =
            |value: u8, alpha: u32| -> u8 { ((u16::from(value) * alpha as u16 + 127) / 255) as u8 };
        let a = 128u32;
        let (r, g, b) = (premultiply(200, a), premultiply(100, a), premultiply(50, a));
        let expected = if cfg!(target_endian = "little") {
            vec![b, g, r, 128]
        } else {
            vec![128, r, g, b]
        };
        assert_eq!(buffer, expected);
    }

    /// The restructured `premultiplied_scaled` emits exactly the bytes the
    /// original inline loop did for arbitrary bounds (including non-zero
    /// origins) and rendered sizes.
    #[test]
    fn premultiplied_scaled_matches_original_loop() {
        // Deterministic pseudo-random source.
        let (sw, sh) = (5i32, 4i32);
        let mut src = vec![0u8; (sw * sh * 4) as usize];
        let mut state = 0x12345678u32;
        for byte in &mut src {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            *byte = (state >> 24) as u8;
        }
        let image = Rgba8Image::new(&src, Size::new(sw, sh)).unwrap();

        // Reference: the original `blit_rgba` conversion, verbatim.
        let original = |bounds: WmRect| -> Vec<u8> {
            let premultiply = |value: u8, alpha: u32| -> u8 {
                ((u16::from(value) * alpha as u16 + 127) / 255) as u8
            };
            let origin = bounds.position();
            let mut buffer = vec![0u8; bounds.w as usize * bounds.h as usize * 4];
            for row in 0..bounds.h {
                let Some(source_row) = image.scaled_row(bounds, origin.y + row) else {
                    continue;
                };
                for col in 0..bounds.w {
                    let Some(color) = source_row.sample_scaled(origin.x + col) else {
                        continue;
                    };
                    let [r, g, b, a] = color.components();
                    let alpha = u32::from(a);
                    let di = (row as usize * bounds.w as usize + col as usize) * 4;
                    if cfg!(target_endian = "little") {
                        buffer[di] = premultiply(b, alpha);
                        buffer[di + 1] = premultiply(g, alpha);
                        buffer[di + 2] = premultiply(r, alpha);
                        buffer[di + 3] = a;
                    } else {
                        buffer[di] = a;
                        buffer[di + 1] = premultiply(r, alpha);
                        buffer[di + 2] = premultiply(g, alpha);
                        buffer[di + 3] = premultiply(b, alpha);
                    }
                }
            }
            buffer
        };

        for &(x, y) in &[(0, 0), (3, 7), (-2, 5), (100, -100)] {
            for &(w, h) in &[(1, 1), (2, 3), (7, 5), (16, 16)] {
                let bounds = WmRect::new(x, y, w, h);
                assert_eq!(
                    premultiplied_scaled(&image, Size::new(w, h)),
                    original(bounds),
                    "bounds: {bounds:?}"
                );
            }
        }
    }

    /// Cached `blit_rgba` uploads once per unchanged icon and rendered size,
    /// reuses the destination picture, keys on icon identity, and stays
    /// bounded.
    #[test]
    #[ignore = "requires a dedicated Xvfb display"]
    fn blit_rgba_caches_uploaded_picture_per_icon() {
        let mut ctx = DrawContext::new(None).expect("test requires Xvfb");
        ctx.resize(64, 64);
        let icon: Arc<[u8]> = Arc::from(vec![255u8; 16 * 16 * 4]);
        let source_size = Size::new(16, 16);
        let bounds = WmRect::new(4, 4, 8, 8);

        assert!(ctx.rgba_picture_cache.is_empty());
        assert!(ctx.drawable_picture.is_none());

        ctx.blit_rgba(bounds, source_size, &icon);
        assert_eq!(ctx.rgba_picture_cache.len(), 1);
        assert!(ctx.drawable_picture.is_some());

        // Same icon, same rendered size, different destination position:
        // no new upload.
        ctx.blit_rgba(WmRect::new(0, 0, 8, 8), source_size, &icon);
        assert_eq!(ctx.rgba_picture_cache.len(), 1);

        // An alias of the same `Arc` is the same icon.
        let alias = Arc::clone(&icon);
        ctx.blit_rgba(bounds, source_size, &alias);
        assert_eq!(ctx.rgba_picture_cache.len(), 1);

        // A different rendered size is a separate entry.
        ctx.blit_rgba(WmRect::new(4, 4, 16, 16), source_size, &icon);
        assert_eq!(ctx.rgba_picture_cache.len(), 2);

        // Replacing pixels (a new `Arc`) is a separate entry.
        let changed: Arc<[u8]> = Arc::from(vec![128u8; 16 * 16 * 4]);
        ctx.blit_rgba(bounds, source_size, &changed);
        assert_eq!(ctx.rgba_picture_cache.len(), 3);
        assert_eq!(ctx.rgba_picture_order.len(), 3);

        // Resizing the drawable invalidates the destination picture; the next
        // paint recreates it (picture XIDs may be reused, so only presence is
        // asserted).
        ctx.resize(32, 32);
        assert!(ctx.drawable_picture.is_none());
        ctx.blit_rgba(bounds, source_size, &icon);
        assert!(ctx.drawable_picture.is_some());

        // Bounded by entry count: many distinct icons evict
        // least-recently-used entries.
        for i in 0..(RGBA_PICTURE_CACHE_LIMIT * 2) {
            let pixels: Arc<[u8]> = Arc::from(vec![i as u8; 16 * 16 * 4]);
            ctx.blit_rgba(bounds, source_size, &pixels);
        }
        assert!(ctx.rgba_picture_cache.len() <= RGBA_PICTURE_CACHE_LIMIT);
        assert_eq!(ctx.rgba_picture_order.len(), ctx.rgba_picture_cache.len());

        // Sources above the per-entry threshold are drawn but never cached:
        // retaining megabytes would buy almost nothing because the upload is
        // already rendered-size.
        let huge_source = Size::new(512, 512);
        let before = ctx.rgba_picture_cache.len();
        let huge: Arc<[u8]> = Arc::from(vec![7u8; (512 * 512 * 4) as usize]);
        ctx.blit_rgba(bounds, huge_source, &huge);
        assert_eq!(ctx.rgba_picture_cache.len(), before);
        assert!(ctx.drawable_picture.is_some());

        // Bounded by retained icon bytes: entries keep their source `Arc`
        // alive, so cacheable-but-large icons must not accumulate.
        let big_source = Size::new(128, 128); // 64 KiB, exactly the threshold
        for i in 0..12 {
            let pixels: Arc<[u8]> = Arc::from(vec![i as u8; (128 * 128 * 4) as usize]);
            ctx.blit_rgba(bounds, big_source, &pixels);
        }
        let retained: usize = ctx
            .rgba_picture_cache
            .values()
            .map(|cached| cached._source.len())
            .sum();
        assert!(
            retained <= RGBA_PICTURE_CACHE_BYTES,
            "retained {retained} bytes"
        );
        assert!(ctx.rgba_picture_cache.len() <= RGBA_PICTURE_CACHE_LIMIT);
    }

    /// Cached `blit_rgba` produces pixel-identical output to the first,
    /// uncached draw.
    #[test]
    #[ignore = "requires a dedicated Xvfb display"]
    fn blit_rgba_cached_second_draw_matches_first() {
        use x11rb::protocol::xproto::{ConnectionExt, ImageFormat};
        use x11rb::wrapper::ConnectionExt as _;

        let (conn, _screen) = x11rb::connect(None).unwrap();
        let mut ctx = DrawContext::new(None).expect("test requires Xvfb");
        ctx.resize(8, 8);
        let black = ctx.clr_create("#000000").unwrap();
        ctx.set_scheme(AllocScheme::from_single(black));
        let icon: Arc<[u8]> = Arc::from(vec![255u8, 0, 0, 255]); // 1x1 opaque red
        let bounds = WmRect::new(0, 0, 4, 4);

        unsafe extern "C" {
            fn XSync(display: *mut libc::c_void, discard: c_int) -> c_int;
        }
        let readback = |ctx: &DrawContext| -> Vec<u8> {
            unsafe { XSync(ctx.display, 0) };
            conn.sync().unwrap();
            conn.get_image(ImageFormat::Z_PIXMAP, ctx.drawable(), 0, 0, 8, 8, u32::MAX)
                .unwrap()
                .reply()
                .unwrap()
                .data
        };

        ctx.rect(WmRect::new(0, 0, 8, 8), true, false);
        ctx.blit_rgba(bounds, Size::new(1, 1), &icon); // uncached upload
        let first = readback(&ctx);

        ctx.rect(WmRect::new(0, 0, 8, 8), true, false);
        ctx.blit_rgba(bounds, Size::new(1, 1), &icon); // cached source picture
        let second = readback(&ctx);

        assert_eq!(first, second, "cached draw must match uncached draw");
        assert_eq!(ctx.rgba_picture_cache.len(), 1);
        // The composited 4x4 block is red; surrounding pixels stay black.
        assert!(first.contains(&255), "red block present");
    }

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

    #[test]
    #[ignore = "requires a dedicated Xvfb display"]
    fn changing_status_colors_keeps_allocations_bounded() {
        let mut ctx = DrawContext::new(None).expect("test requires Xvfb");
        // Theme colors have a separate lifetime and must survive eviction.
        let theme = ctx.clr_create("#ffffff").unwrap();
        for index in 0..BAR_SCHEME_CACHE_LIMIT * 3 {
            let scheme = ColorScheme {
                foreground: Rgba::rgb(index as f32 / 1024.0, 0.5, 0.0),
                background: Rgba::rgb(0.0, 0.0, 0.0),
                detail: Rgba::rgb(1.0, 1.0, 1.0),
            };
            ctx.set_bar_scheme(&scheme);
            let count = ctx.bar_scheme_cache.len();
            let selected = ctx.get_scheme().unwrap().clone();
            ctx.set_bar_scheme(&scheme);
            assert_eq!(ctx.get_scheme(), Some(&selected));
            assert_eq!(ctx.bar_scheme_cache.len(), count);
            assert!(count <= BAR_SCHEME_CACHE_LIMIT);
            assert_eq!(ctx.bar_scheme_order.len(), count);
            assert_eq!(ctx.allocated_colors.len(), 1);
            assert_eq!(
                ctx.bar_scheme_cache
                    .values()
                    .map(|entry| entry.allocations.len())
                    .sum::<usize>(),
                count * 3,
            );
            ctx.rect(WmRect::new(0, 0, 1, 1), true, false);
        }
        let clone = ctx.clone();
        assert!(
            clone
                .bar_scheme_cache
                .values()
                .all(|entry| entry.allocations.is_empty())
        );
        drop(clone);
        ctx.set_scheme(AllocScheme::from_single(theme));
        ctx.rect(WmRect::new(0, 0, 1, 1), true, false);
        unsafe extern "C" {
            fn XSync(display: *mut libc::c_void, discard: c_int) -> c_int;
        }
        unsafe { XSync(ctx.display, 0) };
    }
}
