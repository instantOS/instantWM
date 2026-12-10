//! XRender image upload and caching for [`DrawContext`].

use super::super::ffi::{
    PICT_OP_OVER, PICT_STANDARD_ARGB32, XCreateImage, XDestroyImage, XPutImage, XRenderComposite,
    XRenderCreatePicture, XRenderFindStandardFormat, XRenderFindVisualFormat, Z_PIXMAP,
};
use super::*;
use crate::bar::image::Rgba8Image;
use crate::types::Size;
use std::sync::Arc;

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
pub(super) struct RgbaPictureKey {
    source: *const u8,
    source_len: usize,
    source_size: Size,
    rendered_size: Size,
}

/// An uploaded depth-32 XRender source picture plus the pixmap backing it.
pub(super) struct CachedRgbaPicture {
    pub(super) picture: XRenderPicture,
    pub(super) pixmap: Drawable,
    /// Keep the `Arc<[u8]>` backing `key.source` alive for this entry's lifetime.
    _source: Arc<[u8]>,
}

impl DrawContext {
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
