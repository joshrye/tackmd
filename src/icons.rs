use crate::win::{scale, wide};
use std::{ffi::c_void, ptr::null_mut};
use windows_sys::Win32::{Foundation::*, Graphics::Gdi::*};

/// Ordered icon font family stack: Windows 11 uses Segoe Fluent Icons and
/// Windows 10 falls back to Segoe MDL2 Assets.
pub const FONT_STACK: &str = "Segoe Fluent Icons, Segoe MDL2 Assets";

/// Isotropic 2D stroke widening radius (in 96-DPI pixels) applied per edge.
const BASE_DILATION_PX: f32 = 0.30;
const MAX_CACHED_MASKS: usize = 64;
const MAX_CACHED_BITMAPS: usize = 64;

const IDENTITY_MAT2: MAT2 = MAT2 {
    eM11: FIXED { fract: 0, value: 1 },
    eM12: FIXED { fract: 0, value: 0 },
    eM21: FIXED { fract: 0, value: 0 },
    eM22: FIXED { fract: 0, value: 1 },
};

#[derive(Clone, Copy, PartialEq, Eq)]
struct MaskKey {
    glyph: char,
    overlay: Option<char>,
    size_px: i32,
    dilate_q: u16,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct BitmapKey {
    mask: MaskKey,
    color: u32,
}

struct Mask {
    key: MaskKey,
    width: i32,
    height: i32,
    alpha: Vec<u8>,
}

struct CachedBitmap {
    key: BitmapKey,
    bitmap: HBITMAP,
    width: i32,
    height: i32,
}

/// Rasterizes icon font glyphs with uniform 2D stroke dilation and caches the
/// resulting 32-bit premultiplied BGRA bitmaps for fast `GdiAlphaBlend` draws.
#[derive(Default)]
pub struct Icons {
    mem_dc: HDC,
    masks: Vec<Mask>,
    bitmaps: Vec<CachedBitmap>,
}

impl Icons {
    /// Draws `glyph` centered in `rect` at `size_dip` scaled for `dpi` in `color`.
    pub fn draw(&mut self, dc: HDC, glyph: char, rect: RECT, size_dip: i32, dpi: u32, color: u32) {
        self.draw_masked(dc, (glyph, None), rect, size_dip, dpi, color);
    }

    /// Draws `base` with `overlay` composited in the same em-square, centered in `rect`.
    pub fn draw_composite(
        &mut self,
        dc: HDC,
        glyphs: (char, char),
        rect: RECT,
        size_dip: i32,
        dpi: u32,
        color: u32,
    ) {
        self.draw_masked(dc, (glyphs.0, Some(glyphs.1)), rect, size_dip, dpi, color);
    }

    fn draw_masked(
        &mut self,
        dc: HDC,
        glyphs: (char, Option<char>),
        rect: RECT,
        size_dip: i32,
        dpi: u32,
        color: u32,
    ) {
        if dc.is_null() || rect.right <= rect.left || rect.bottom <= rect.top {
            return;
        }
        let size_px = scale(size_dip, dpi).max(1);
        let dilate_px = BASE_DILATION_PX * (dpi.max(1) as f32 / 96.0);
        let dilate_q = (dilate_px * 100.0 + 0.5) as u16;
        let key = BitmapKey {
            mask: MaskKey {
                glyph: glyphs.0,
                overlay: glyphs.1,
                size_px,
                dilate_q,
            },
            color: color & 0x00ff_ffff,
        };
        let Some((bitmap, width, height)) = self.get_or_create_bitmap(key) else {
            return;
        };
        let Some(mem_dc) = self.ensure_dc() else {
            return;
        };
        let x = rect.left + (rect.right - rect.left - width) / 2;
        let y = rect.top + (rect.bottom - rect.top - height) / 2;
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        unsafe {
            let previous = SelectObject(mem_dc, bitmap);
            GdiAlphaBlend(dc, x, y, width, height, mem_dc, 0, 0, width, height, blend);
            SelectObject(mem_dc, previous);
        }
    }

    fn ensure_dc(&mut self) -> Option<HDC> {
        if self.mem_dc.is_null() {
            self.mem_dc = unsafe { CreateCompatibleDC(null_mut()) };
        }
        (!self.mem_dc.is_null()).then_some(self.mem_dc)
    }

    fn get_or_create_bitmap(&mut self, key: BitmapKey) -> Option<(HBITMAP, i32, i32)> {
        if let Some(pos) = self.bitmaps.iter().position(|entry| entry.key == key) {
            let last = self.bitmaps.len() - 1;
            if pos < last {
                self.bitmaps[pos..].rotate_left(1);
            }
            let entry = &self.bitmaps[last];
            return Some((entry.bitmap, entry.width, entry.height));
        }
        let mask_idx = self.get_or_create_mask(key.mask)?;
        let (width, height, bitmap) = {
            let mask = &self.masks[mask_idx];
            let bitmap = create_tinted_bitmap(mask, key.color)?;
            (mask.width, mask.height, bitmap)
        };
        if self.bitmaps.len() >= MAX_CACHED_BITMAPS {
            let evicted = self.bitmaps.remove(0);
            unsafe {
                DeleteObject(evicted.bitmap);
            }
        }
        self.bitmaps.push(CachedBitmap {
            key,
            bitmap,
            width,
            height,
        });
        Some((bitmap, width, height))
    }

    fn get_or_create_mask(&mut self, key: MaskKey) -> Option<usize> {
        if let Some(pos) = self.masks.iter().position(|entry| entry.key == key) {
            let last = self.masks.len() - 1;
            if pos < last {
                self.masks[pos..].rotate_left(1);
            }
            return Some(last);
        }
        let dc = self.ensure_dc()?;
        let dilate_px = f32::from(key.dilate_q) / 100.0;
        let mask = rasterize_mask(
            dc,
            FONT_STACK,
            key.glyph,
            key.overlay,
            key.size_px,
            dilate_px,
        )?;
        if self.masks.len() >= MAX_CACHED_MASKS {
            self.masks.remove(0);
        }
        self.masks.push(mask);
        Some(self.masks.len() - 1)
    }
}

impl Drop for Icons {
    fn drop(&mut self) {
        for entry in self.bitmaps.drain(..) {
            unsafe {
                DeleteObject(entry.bitmap);
            }
        }
        if !self.mem_dc.is_null() {
            unsafe {
                DeleteDC(self.mem_dc);
            }
        }
    }
}

struct Outline {
    width: i32,
    height: i32,
    stride: i32,
    origin_x: i32,
    origin_y: i32,
    gray: Vec<u8>,
}

fn supersample_factor(size_px: i32) -> i32 {
    if size_px <= 24 {
        8
    } else if size_px <= 48 {
        6
    } else {
        4
    }
}

fn rasterize_mask(
    dc: HDC,
    font_stack: &str,
    glyph: char,
    overlay: Option<char>,
    size_px: i32,
    dilate_px: f32,
) -> Option<Mask> {
    let k = supersample_factor(size_px);
    let em = size_px * k;
    let outlines = font_stack
        .split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .find_map(|family| extract_glyph_outlines(dc, family, glyph, overlay, em))?;

    let min_x = outlines.iter().map(|o| o.origin_x).min()?;
    let min_y = outlines.iter().map(|o| -o.origin_y).min()?;
    let max_x = outlines.iter().map(|o| o.origin_x + o.width).max()?;
    let max_y = outlines.iter().map(|o| -o.origin_y + o.height).max()?;
    let union_w = (max_x - min_x).max(1);
    let union_h = (max_y - min_y).max(1);

    let pad_px = (dilate_px.ceil() as i32 + 1).max(2);
    let pad = pad_px * k;
    let ow = (union_w + pad * 2 + k - 1) / k;
    let oh = (union_h + pad * 2 + k - 1) / k;
    let cw = ow * k;
    let ch = oh * k;
    let base_x = (cw - union_w) / 2 - min_x;
    let base_y = (ch - union_h) / 2 - min_y;

    let mut cov = vec![0.0f32; (cw * ch) as usize];
    for outline in &outlines {
        let off_x = base_x + outline.origin_x;
        let off_y = base_y - outline.origin_y;
        for by in 0..outline.height {
            let dst_row = ((off_y + by) * cw + off_x) as usize;
            let src_row = (by * outline.stride) as usize;
            for bx in 0..outline.width {
                let v = (f32::from(outline.gray[src_row + bx as usize]) / 64.0).min(1.0);
                let idx = dst_row + bx as usize;
                if v > cov[idx] {
                    cov[idx] = v;
                }
            }
        }
    }

    let dilated = dilate_2d(&cov, cw, ch, dilate_px * k as f32);
    let area = (k * k) as f32;
    let mut alpha = vec![0u8; (ow * oh) as usize];
    for ty in 0..oh {
        let sy0 = ty * k;
        for tx in 0..ow {
            let sx0 = tx * k;
            let mut sum = 0.0f32;
            for yy in sy0..sy0 + k {
                let row = (yy * cw + sx0) as usize;
                for xx in 0..k as usize {
                    sum += dilated[row + xx];
                }
            }
            let a = (sum / area).clamp(0.0, 1.0);
            alpha[(ty * ow + tx) as usize] = (a * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
        }
    }

    Some(Mask {
        key: MaskKey {
            glyph,
            overlay,
            size_px,
            dilate_q: (dilate_px * 100.0 + 0.5) as u16,
        },
        width: ow,
        height: oh,
        alpha,
    })
}

fn dilate_2d(src: &[f32], cw: i32, ch: i32, radius: f32) -> Vec<f32> {
    if radius <= 0.0 {
        return src.to_vec();
    }
    let ir = (radius + 0.5).ceil() as i32;
    let mut kernel = Vec::new();
    for oy in -ir..=ir {
        for ox in -ir..=ir {
            let dist = ((ox * ox + oy * oy) as f32).sqrt();
            let weight = (radius + 0.5 - dist).clamp(0.0, 1.0);
            if weight > 0.0 {
                kernel.push((ox, oy, weight));
            }
        }
    }
    let mut out = vec![0.0f32; src.len()];
    for y in 0..ch {
        let row = y * cw;
        for x in 0..cw {
            let v = src[(row + x) as usize];
            if v == 0.0 {
                continue;
            }
            for &(ox, oy, weight) in &kernel {
                let nx = x + ox;
                let ny = y + oy;
                if nx >= 0 && nx < cw && ny >= 0 && ny < ch {
                    let idx = (ny * cw + nx) as usize;
                    let val = v * weight;
                    if val > out[idx] {
                        out[idx] = val;
                    }
                }
            }
        }
    }
    out
}

fn extract_glyph_outlines(
    dc: HDC,
    family: &str,
    glyph: char,
    overlay: Option<char>,
    em: i32,
) -> Option<Vec<Outline>> {
    let wide_family = wide(family);
    let font = unsafe {
        CreateFontW(
            -em,
            0,
            0,
            0,
            FW_NORMAL as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_TT_ONLY_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            ANTIALIASED_QUALITY as u32,
            DEFAULT_PITCH as u32,
            wide_family.as_ptr(),
        )
    };
    if font.is_null() {
        return None;
    }

    let previous = unsafe { SelectObject(dc, font) };
    let outlines = (|| -> Option<Vec<Outline>> {
        // Verify GDI actually selected the requested family rather than substituting.
        let mut face_buf = [0u16; 64];
        let face_len = unsafe { GetTextFaceW(dc, face_buf.len() as i32, face_buf.as_mut_ptr()) };
        if face_len <= 0 {
            return None;
        }
        let actual_len = face_buf[..face_len as usize]
            .iter()
            .position(|&ch| ch == 0)
            .unwrap_or(face_len as usize);
        let actual_face = String::from_utf16_lossy(&face_buf[..actual_len]);
        if !actual_face.eq_ignore_ascii_case(family) {
            return None;
        }

        let mut result = Vec::with_capacity(if overlay.is_some() { 2 } else { 1 });
        result.push(extract_selected_glyph(dc, glyph)?);
        if let Some(ov) = overlay {
            result.push(extract_selected_glyph(dc, ov)?);
        }
        Some(result)
    })();

    unsafe {
        SelectObject(dc, previous);
        DeleteObject(font);
    }
    outlines
}

fn extract_selected_glyph(dc: HDC, glyph: char) -> Option<Outline> {
    let unit = u16::try_from(u32::from(glyph)).ok()?;
    let mut index = 0u16;
    let count = unsafe { GetGlyphIndicesW(dc, &unit, 1, &mut index, GGI_MARK_NONEXISTING_GLYPHS) };
    if count == GDI_ERROR as u32 || index == 0xffff {
        return None;
    }

    let mut gm = GLYPHMETRICS::default();
    let bytes = unsafe {
        GetGlyphOutlineW(
            dc,
            u32::from(glyph),
            GGO_GRAY8_BITMAP,
            &mut gm,
            0,
            null_mut(),
            &IDENTITY_MAT2,
        )
    };
    if bytes == GDI_ERROR as u32 || gm.gmBlackBoxX == 0 || gm.gmBlackBoxY == 0 {
        return None;
    }
    let mut gray = vec![0u8; bytes as usize];
    let written = unsafe {
        GetGlyphOutlineW(
            dc,
            u32::from(glyph),
            GGO_GRAY8_BITMAP,
            &mut gm,
            bytes,
            gray.as_mut_ptr().cast(),
            &IDENTITY_MAT2,
        )
    };
    if written == GDI_ERROR as u32 {
        return None;
    }
    let width = gm.gmBlackBoxX as i32;
    let height = gm.gmBlackBoxY as i32;
    let stride = (width + 3) & !3;
    if gray.len() < (stride * height) as usize {
        return None;
    }
    Some(Outline {
        width,
        height,
        stride,
        origin_x: gm.gmptGlyphOrigin.x,
        origin_y: gm.gmptGlyphOrigin.y,
        gray,
    })
}

fn create_tinted_bitmap(mask: &Mask, color: u32) -> Option<HBITMAP> {
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: mask.width,
            biHeight: -mask.height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut c_void = null_mut();
    let bitmap =
        unsafe { CreateDIBSection(null_mut(), &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0) };
    if bitmap.is_null() || bits.is_null() {
        if !bitmap.is_null() {
            unsafe {
                DeleteObject(bitmap);
            }
        }
        return None;
    }

    let r = color & 0xff;
    let g = (color >> 8) & 0xff;
    let b = (color >> 16) & 0xff;
    let count = (mask.width * mask.height) as usize;
    let dst = unsafe { std::slice::from_raw_parts_mut(bits.cast::<u32>(), count) };
    for (pixel, &alpha) in dst.iter_mut().zip(mask.alpha.iter()) {
        let a = u32::from(alpha);
        if a == 0 {
            *pixel = 0;
        } else {
            let pr = (r * a + 127) / 255;
            let pg = (g * a + 127) / 255;
            let pb = (b * a + 127) / 255;
            *pixel = pb | (pg << 8) | (pr << 16) | (a << 24);
        }
    }
    Some(bitmap)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::win::rgb;

    const TITLEBAR_GLYPHS: [char; 9] = [
        '\u{E710}', // Add
        '\u{E718}', // Pin
        '\u{E790}', // Color
        '\u{E840}', // Pinned
        '\u{E842}', // PinnedFill
        '\u{E896}', // Download (Desktop mode)
        '\u{E737}', // Favicon (Normal mode)
        '\u{E898}', // Upload (Top mode)
        '\u{E8BB}', // ChromeClose
    ];

    #[test]
    fn titlebar_glyphs_exist_in_segoe_mdl2_assets_and_font_stack() {
        assert_eq!(FONT_STACK, "Segoe Fluent Icons, Segoe MDL2 Assets");
        let dc = unsafe { CreateCompatibleDC(null_mut()) };
        assert!(!dc.is_null());

        for glyph in TITLEBAR_GLYPHS {
            let mdl2 = extract_glyph_outlines(dc, "Segoe MDL2 Assets", glyph, None, 112);
            assert!(
                mdl2.is_some(),
                "U+{:04X} must exist in Windows 10 Segoe MDL2 Assets",
                u32::from(glyph)
            );
            let mask = rasterize_mask(dc, FONT_STACK, glyph, None, 14, BASE_DILATION_PX);
            assert!(
                mask.is_some(),
                "U+{:04X} must rasterize from FONT_STACK",
                u32::from(glyph)
            );
        }

        unsafe {
            DeleteDC(dc);
        }
    }

    #[test]
    fn font_stack_falls_back_to_mdl2_when_first_font_missing() {
        let dc = unsafe { CreateCompatibleDC(null_mut()) };
        assert!(!dc.is_null());
        let mask = rasterize_mask(
            dc,
            "NonExistent Icon Font, Segoe MDL2 Assets",
            '\u{E710}',
            None,
            14,
            BASE_DILATION_PX,
        );
        assert!(mask.is_some());
        unsafe {
            DeleteDC(dc);
        }
    }

    #[test]
    fn dilation_widens_strokes_uniformly_in_both_axes() {
        let dc = unsafe { CreateCompatibleDC(null_mut()) };
        assert!(!dc.is_null());

        // Compare undilated vs dilated Add ('+') glyph, which has equal H & V strokes.
        let thin = rasterize_mask(dc, FONT_STACK, '\u{E710}', None, 14, 0.0).unwrap();
        let bold = rasterize_mask(dc, FONT_STACK, '\u{E710}', None, 14, 0.35).unwrap();

        let sum_alpha = |m: &Mask| -> u64 { m.alpha.iter().map(|&a| u64::from(a)).sum() };
        assert!(sum_alpha(&bold) > sum_alpha(&thin));

        // Verify no clipping occurred on any of the four border edges.
        let (w, h) = (bold.width as usize, bold.height as usize);
        for x in 0..w {
            assert_eq!(bold.alpha[x], 0, "top edge clipped");
            assert_eq!(bold.alpha[(h - 1) * w + x], 0, "bottom edge clipped");
        }
        for y in 0..h {
            assert_eq!(bold.alpha[y * w], 0, "left edge clipped");
            assert_eq!(bold.alpha[y * w + w - 1], 0, "right edge clipped");
        }

        unsafe {
            DeleteDC(dc);
        }
    }

    #[test]
    fn composite_filled_pin_preserves_needle_and_dilation() {
        let dc = unsafe { CreateCompatibleDC(null_mut()) };
        assert!(!dc.is_null());

        let sum_alpha = |m: &Mask| -> u64 { m.alpha.iter().map(|&a| u64::from(a)).sum() };
        for stack in [FONT_STACK, "Segoe MDL2 Assets"] {
            let outline_only =
                rasterize_mask(dc, stack, '\u{E840}', None, 14, BASE_DILATION_PX).unwrap();
            let fill_only =
                rasterize_mask(dc, stack, '\u{E842}', None, 14, BASE_DILATION_PX).unwrap();
            let thin_filled =
                rasterize_mask(dc, stack, '\u{E840}', Some('\u{E842}'), 14, 0.0).unwrap();
            let bold_filled = rasterize_mask(
                dc,
                stack,
                '\u{E840}',
                Some('\u{E842}'),
                14,
                BASE_DILATION_PX,
            )
            .unwrap();

            assert!(sum_alpha(&bold_filled) > sum_alpha(&outline_only));
            assert!(sum_alpha(&bold_filled) > sum_alpha(&fill_only));
            assert!(sum_alpha(&bold_filled) > sum_alpha(&thin_filled));
            assert!(bold_filled.width > fill_only.width);
            assert!(bold_filled.height > fill_only.height);
        }

        unsafe {
            DeleteDC(dc);
        }
    }

    #[test]
    fn bitmap_cache_reuses_entries_and_creates_premultiplied_dib() {
        let mut icons = Icons::default();
        let key = BitmapKey {
            mask: MaskKey {
                glyph: '\u{E790}',
                overlay: None,
                size_px: 13,
                dilate_q: 30,
            },
            color: rgb(41, 41, 40),
        };
        let (bmp1, w1, h1) = icons.get_or_create_bitmap(key).unwrap();
        let (bmp2, w2, h2) = icons.get_or_create_bitmap(key).unwrap();
        assert_eq!(bmp1, bmp2);
        assert_eq!((w1, h1), (w2, h2));
        assert_eq!(icons.bitmaps.len(), 1);
        assert_eq!(icons.masks.len(), 1);

        // Changing color reuses the cached mask without re-rasterizing the glyph.
        let key_dark = BitmapKey {
            color: rgb(239, 240, 243),
            ..key
        };
        let (bmp3, _, _) = icons.get_or_create_bitmap(key_dark).unwrap();
        assert_ne!(bmp1, bmp3);
        assert_eq!(icons.bitmaps.len(), 2);
        assert_eq!(icons.masks.len(), 1);
    }
}
