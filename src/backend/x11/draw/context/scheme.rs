//! Color allocation and bar scheme caching for [`DrawContext`].

use super::super::color::Color;
use super::super::ffi::{XRenderColor, XftColorAllocName, XftColorAllocValue};
use super::*;

const BAR_SCHEME_CACHE_LIMIT: usize = 256;

pub(super) struct CachedBarScheme {
    scheme: AllocScheme,
    // Keep the original allocation values (before alpha adjustment) for Xft.
    pub(super) allocations: Vec<XftColor>,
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

/// Cache key for an allocated bar scheme: `[foreground, background, detail]`,
/// quantized to
/// bytes.
///
/// Keying on the quantized components rather than the raw `f32` bits means
/// `-0.0` and `0.0` — and every pair that renders to the same pixel — share a
/// single entry instead of each allocating their own Xft color.
pub(super) type BarSchemeKey = [crate::types::Rgba8; 3];

fn bar_scheme_key(scheme: &crate::types::ColorScheme) -> BarSchemeKey {
    [
        scheme.foreground.to_rgba8(),
        scheme.background.to_rgba8(),
        scheme.detail.to_rgba8(),
    ]
}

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{ColorScheme, Rgba};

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
