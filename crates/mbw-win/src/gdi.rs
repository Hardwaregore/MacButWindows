//! Small drawing kit on plain GDI: no graphics driver in our processes. Sizes in physical pixels.
use crate::{Win, wide};
use mbw_core::geom::{Point, Rect};
use std::ops::Range;
use windows::Win32::Foundation::{COLORREF, POINT, RECT, SIZE};
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, PCWSTR, w};

/// Premultiplied BGRA, top row first.
#[derive(Clone, Debug, Default)]
pub struct Image { pub w: u32, pub h: u32, pub bgra: Vec<u8> }
impl Image {
    /// None if there are none, or if the size does not match them.
    fn pixels(&self) -> Option<&[[u8; 4]]> {
        let bytes = (self.w as usize).checked_mul(self.h as usize)?.checked_mul(4)?;
        (bytes > 0 && bytes == self.bgra.len()).then(|| self.bgra.as_chunks::<4>().0)
    }
}

/// 0xAARRGGBB, **not** premultiplied: 0xFF000000 is opaque black, 0x80FFFFFF is half white, 0x00FFFFFF is nothing at all.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Color(pub u32);
impl Color {
    fn premultiplied(self) -> u32 { scale(self.0 | 0xFF00_0000, self.0 >> 24) }
}

/// All four bytes of a pixel times `n` / 255, rounded.
fn scale(px: u32, n: u32) -> u32 {
    const TWO: u32 = 0x00FF_00FF;
    let part = |two: u32| { let v = two * n + 0x0080_0080; (v + (v >> 8 & TWO)) >> 8 & TWO };
    part(px & TWO) | part(px >> 8 & TWO) << 8
}
/// Premultiplied `top` over `below`. Pictures come from files, so a colour above its alpha must not panic; it only looks wrong.
fn over(below: u32, top: u32) -> u32 { top.wrapping_add(scale(below, 255 - (top >> 24))) }

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Align { Left, Centre, Right }

/// May be used by several threads, so it can live in a `static`.
pub struct Font { font: HFONT }
// A font handle belongs to the process, and drawing only reads it.
unsafe impl Send for Font {}
unsafe impl Sync for Font {}
impl Font {
    /// `px` is the em size, `weight` 400 for normal and 600 for semibold. An unknown family gives Windows' closest match.
    pub fn new(family: &str, px: i32, weight: i32) -> Font {
        let name = wide(family);
        let font = unsafe {
            CreateFontW(-px.max(1), 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, FONT_QUALITY(CLEARTYPE_NATURAL_QUALITY as u8), DEFAULT_PITCH.0 as u32, PCWSTR(name.as_ptr()))
        };
        Font { font }
    }
}
impl Drop for Font {
    fn drop(&mut self) { unsafe { let _ = DeleteObject(self.font.into()); } }
}

/// A 32-bit picture in memory that GDI can draw on. New ones are transparent.
///
/// Everything that draws mixes a colour that is not opaque with what is already there. To clear, use `pixels_mut().fill(0)`.
pub struct Surface {
    bitmap: HBITMAP, bits: *mut u32, w: i32, h: i32,
    /// Of the last text. The next one often has the same size, and Windows needs long for new memory.
    stencil: Option<Box<Surface>>,
}
// The bitmap belongs to the process, not to a thread. Device contexts do belong to a thread, so none is kept.
unsafe impl Send for Surface {}
impl Drop for Surface {
    fn drop(&mut self) { unsafe { let _ = DeleteObject(self.bitmap.into()); } }
}

impl Surface {
    /// None if a side is not positive or Windows has no memory for it.
    pub fn new(w: i32, h: i32) -> Option<Surface> {
        if w <= 0 || h <= 0 || w.checked_mul(h)?.checked_mul(4).is_none() { return None }
        let header = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h, // top row first
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let bitmap = unsafe { CreateDIBSection(None, &BITMAPINFO { bmiHeader: header, ..Default::default() }, DIB_RGB_COLORS, &mut bits, None, 0) }.ok()?;
        let s = Surface { bitmap, bits: bits.cast(), w, h, stencil: None };
        (!bits.is_null()).then_some(s)
    }
    pub fn size(&self) -> (i32, i32) { (self.w, self.h) }
    fn bounds(&self) -> Rect { Rect { left: 0, top: 0, right: self.w, bottom: self.h } }
    fn len(&self) -> usize { self.w as usize * self.h as usize }
    /// Premultiplied BGRA, top row first, no gaps between rows.
    pub fn pixels(&self) -> &[u8] { unsafe { std::slice::from_raw_parts(self.bits.cast(), self.len() * 4) } }
    pub fn pixels_mut(&mut self) -> &mut [u8] { unsafe { std::slice::from_raw_parts_mut(self.bits.cast(), self.len() * 4) } }
    /// Part of one row, one number per pixel: 0xAARRGGBB, premultiplied. `x` and `y` must be inside.
    fn row(&mut self, y: i32, x: Range<i32>) -> &mut [u32] {
        let all = unsafe { std::slice::from_raw_parts_mut(self.bits, self.len()) };
        let start = y as usize * self.w as usize;
        &mut all[start + x.start as usize..start + x.end as usize]
    }
    /// Runs `f` with this picture selected into a device context.
    fn with_dc<R>(&self, f: impl FnOnce(HDC) -> R) -> Option<R> {
        unsafe {
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() { return None }
            let before = SelectObject(dc, self.bitmap.into());
            let r = f(dc);
            let _ = GdiFlush(); // GDI may still be drawing when its calls return, and we read the pixels directly
            SelectObject(dc, before);
            let _ = DeleteDC(dc);
            Some(r)
        }
    }

    pub fn fill(&mut self, r: Rect, c: Color) {
        let Some(r) = r.intersect(&self.bounds()) else { return };
        let c = c.premultiplied();
        for y in r.top..r.bottom { paint(self.row(y, r.left..r.right), c) }
    }

    /// Smooth corners.
    pub fn round_rect(&mut self, r: Rect, radius: i32, c: Color) { self.rounded(r, radius, c, false) }
    /// Paints only the four corners that `round_rect` leaves out: gives round corners to what is there already.
    pub fn round_off(&mut self, r: Rect, radius: i32, c: Color) { self.rounded(r, radius, c, true) }
    fn rounded(&mut self, r: Rect, radius: i32, c: Color, corners: bool) {
        let Some(seen) = r.intersect(&self.bounds()) else { return };
        let radius = radius.min(r.width() / 2).min(r.height() / 2).max(0) as f32;
        let c = c.premultiplied();
        // How far a pixel's middle lies outside the straight part of a side, 0 if it does not.
        let outside = |at: i32, from: i32, to: i32| (radius - (at - from) as f32 - 0.5).max(radius - (to - at) as f32 + 0.5).max(0.0);
        for y in seen.top..seen.bottom {
            let dy = outside(y, r.top, r.bottom);
            let row = self.row(y, seen.left..seen.right);
            if dy == 0.0 { if !corners { paint(row, c) } continue }
            for (x, px) in (seen.left..).zip(row) {
                let dx = outside(x, r.left, r.right);
                let covered = if dx == 0.0 { 1.0 } else { (radius + 0.5 - dx.hypot(dy)).clamp(0.0, 1.0) };
                let covered = (covered * 255.0).round() as u32;
                *px = over(*px, scale(c, if corners { 255 - covered } else { covered }));
            }
        }
    }

    /// Scales the picture to exactly `to`, smoothly in both directions. Keeping its proportions is up to the caller.
    pub fn image(&mut self, img: &Image, to: Rect) {
        let (Some(seen), Some(pixels)) = (to.intersect(&self.bounds()), img.pixels()) else { return };
        let (w, h) = (img.w as usize, img.h as usize);
        let source = |y: usize| &pixels[y * w..(y + 1) * w];

        if (to.width(), to.height()) == (img.w as i32, img.h as i32) {
            for y in seen.top..seen.bottom {
                let from = &source((y - to.top) as usize)[(seen.left - to.left) as usize..];
                for (px, p) in self.row(y, seen.left..seen.right).iter_mut().zip(from) { *px = over(*px, u32::from_le_bytes(*p)) }
            }
            return;
        }
        // First the width, only for the rows that matter, then the height.
        let columns = taps(w, to.width(), seen.left - to.left..seen.right - to.left);
        let rows = taps(h, to.height(), seen.top - to.top..seen.bottom - to.top);
        let (Some(first), Some(last)) = (rows.iter().map(|t| t.first).min(), rows.iter().map(|t| t.first + t.weights.len()).max()) else { return };
        let narrow: Vec<[u8; 4]> = (first..last).flat_map(|y| { let row = source(y); columns.iter().map(move |t| t.mix(row[t.first..].iter())) }).collect();
        for (y, t) in (seen.top..).zip(&rows) {
            for (x, px) in self.row(y, seen.left..seen.right).iter_mut().enumerate() { *px = over(*px, u32::from_le_bytes(t.mix(narrow[(t.first - first) * columns.len() + x..].iter().step_by(columns.len())))) }
        }
    }

    /// Like `image`, but with the nearest pixel instead of a mixture. For while the user drags an edge: `image` is too slow for that on a big monitor.
    pub fn image_rough(&mut self, img: &Image, to: Rect) {
        let (Some(seen), Some(pixels)) = (to.intersect(&self.bounds()), img.pixels()) else { return };
        // Below 2^64, whatever the sizes are.
        let nearest = |at: i32, source: u32, target: i32| ((2 * at as u64 + 1) * source as u64 / (2 * target as u64)) as usize;
        let columns: Vec<usize> = (seen.left..seen.right).map(|x| nearest(x - to.left, img.w, to.width())).collect();
        for y in seen.top..seen.bottom {
            let from = &pixels[nearest(y - to.top, img.h, to.height()) * img.w as usize..][..img.w as usize];
            for (px, &x) in self.row(y, seen.left..seen.right).iter_mut().zip(&columns) { *px = over(*px, u32::from_le_bytes(from[x])) }
        }
    }

    /// One line, cut with an ellipsis. Returns the width used. Centred from top to bottom; nothing is drawn outside `r`.
    pub fn text(&mut self, r: Rect, s: &str, f: &Font, c: Color, a: Align) -> i32 {
        let Some(seen) = r.intersect(&self.bounds()) else { return 0 };
        // A letter is at least one pixel wide, so the rest of a very long line cannot be seen.
        let mut s: Vec<u16> = s.encode_utf16().take(r.width() as usize + 64).collect();
        // GDI does not keep the alpha of what it draws over. So the text goes onto a black surface first, white, and is then used as a stencil.
        if s.is_empty() { return 0 }
        let size = (seen.width(), seen.height());
        let old = self.stencil.take().filter(|s| s.size() == size).map(|mut s| { s.pixels_mut().fill(0); s });
        let Some(mut stencil) = old.or_else(|| Surface::new(size.0, size.1).map(Box::new)) else { return 0 };
        let format = DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_EXPANDTABS;
        let side = match a { Align::Left => DT_LEFT, Align::Centre => DT_CENTER, Align::Right => DT_RIGHT };
        let mut all = RECT::default();
        let mut at = RECT { left: r.left - seen.left, top: r.top - seen.top, right: r.right - seen.left, bottom: r.bottom - seen.top };
        let drawn = stencil.with_dc(|dc| unsafe {
            let before = SelectObject(dc, f.font.into());
            SetTextColor(dc, COLORREF(0x00FF_FFFF));
            SetBkMode(dc, TRANSPARENT);
            DrawTextW(dc, &mut s, &mut all, format | DT_CALCRECT);
            DrawTextW(dc, &mut s, &mut at, format | side | DT_END_ELLIPSIS);
            SelectObject(dc, before);
        });
        if drawn.is_none() { return 0 }
        let c = c.premultiplied();
        for y in 0..seen.height() {
            let from = stencil.row(y, 0..seen.width());
            for (px, &m) in self.row(seen.top + y, seen.left..seen.right).iter_mut().zip(from.iter()) {
                // Windows smooths text separately for the red, green and blue stripes of a pixel. Their mean looks right on every background and monitor.
                let covered = ((m & 0xFF) + (m >> 8 & 0xFF) + (m >> 16 & 0xFF)) / 3;
                if covered != 0 { *px = over(*px, scale(c, covered)) }
            }
        }
        self.stencil = Some(stencil);
        (all.right - all.left).min(r.width())
    }

    /// Copies `from` to the window's client position `to`. Call from WM_PAINT or right after a change.
    ///
    /// In WM_PAINT return None afterwards, so that Windows notes the whole window as painted. Otherwise it asks for ever.
    pub fn present(&self, w: Win, from: Rect, to: Point) {
        unsafe {
            let target = GetDC(Some(w.h()));
            if target.is_invalid() { return }
            self.with_dc(|dc| BitBlt(target, to.x, to.y, from.width(), from.height(), Some(dc), from.left, from.top, SRCCOPY));
            ReleaseDC(Some(w.h()), target);
        }
    }

    /// For a `WS_EX_LAYERED` window: makes this surface, with its transparency, the window's whole content, size and position.
    /// Such a window gets no WM_PAINT, and it never shows an old picture.
    pub fn present_layered(&self, w: Win, at: Point) -> bool {
        let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
        let (at, size, zero) = (POINT { x: at.x, y: at.y }, SIZE { cx: self.w, cy: self.h }, POINT::default());
        let done = self.with_dc(|dc| unsafe { UpdateLayeredWindow(w.h(), None, Some(&at), Some(&size), Some(dc), Some(&zero), COLORREF(0), Some(&blend), ULW_ALPHA) });
        matches!(done, Some(Ok(())))
    }

    /// Copies a piece of the screen into this surface at 0,0. The result is opaque. False: Windows refused, as on the lock screen.
    pub fn grab_screen(&mut self, r: Rect) -> bool {
        let (w, h) = (r.width().min(self.w), r.height().min(self.h));
        if w <= 0 || h <= 0 { return false }
        let done = unsafe {
            let screen = GetDC(None);
            if screen.is_invalid() { return false }
            let done = self.with_dc(|dc| BitBlt(dc, 0, 0, w, h, Some(screen), r.left, r.top, SRCCOPY));
            ReleaseDC(None, screen);
            matches!(done, Some(Ok(())))
        };
        if done { for y in 0..h { for px in self.row(y, 0..w) { *px |= 0xFF00_0000 } } } // Windows does not promise anything about the alpha of the screen
        done
    }
}

/// Premultiplied `c` over every pixel.
fn paint(row: &mut [u32], c: u32) {
    match c >> 24 { 0 => {} 255 => row.fill(c), _ => for px in row { *px = over(*px, c) } }
}

/// How one target pixel is mixed from source pixels.
struct Tap { first: usize, weights: Vec<u32> }
const ONE: u32 = 1 << 12;
impl Tap {
    /// `from` starts at `first`.
    fn mix<'a>(&self, from: impl Iterator<Item = &'a [u8; 4]>) -> [u8; 4] {
        let mut sum = [ONE / 2; 4];
        for (&w, px) in self.weights.iter().zip(from) {
            for (s, &b) in sum.iter_mut().zip(px) { *s += b as u32 * w }
        }
        sum.map(|s| (s / ONE) as u8)
    }
}
/// Linear between pixels when enlarging, the average of the covered pixels when shrinking.
fn taps(source: usize, target: i32, seen: Range<i32>) -> Vec<Tap> {
    let step = source as f32 / target as f32;
    let reach = step.max(1.0);
    seen.map(|x| {
        let middle = (x as f32 + 0.5) * step;
        let first = ((middle - reach).floor().max(0.0) as usize).min(source - 1);
        let last = ((middle + reach).ceil() as usize).clamp(first + 1, source);
        let raw: Vec<f32> = (first..last).map(|i| (1.0 - (i as f32 + 0.5 - middle).abs() / reach).max(0.0)).collect();
        let sum = raw.iter().sum::<f32>().max(f32::MIN_POSITIVE);
        let mut weights: Vec<u32> = raw.iter().map(|w| (w / sum * ONE as f32) as u32).collect();
        // Rounding down lost a little. The biggest weight gets it, so that a plain colour stays exactly as it is.
        let lost = ONE.saturating_sub(weights.iter().sum());
        if let Some(w) = weights.iter_mut().max() { *w += lost }
        Tap { first, weights }
    }).collect()
}

/// Windows 11 rounded corners, dark or light border, never activated by a click.
pub fn style_panel(w: Win, dark: bool) {
    unsafe {
        let ex = GetWindowLongPtrW(w.h(), GWL_EXSTYLE);
        SetWindowLongPtrW(w.h(), GWL_EXSTYLE, ex | WS_EX_NOACTIVATE.0 as isize);
        // Only looks: on a Windows without these the panel is square.
        let (round, dark) = (DWMWCP_ROUND, BOOL::from(dark));
        let _ = DwmSetWindowAttribute(w.h(), DWMWA_WINDOW_CORNER_PREFERENCE, (&raw const round).cast(), size_of_val(&round) as u32);
        let _ = DwmSetWindowAttribute(w.h(), DWMWA_USE_IMMERSIVE_DARK_MODE, (&raw const dark).cast(), size_of_val(&dark) as u32);
    }
}
/// The window is missing from every screenshot and recording, also from our own.
pub fn keep_out_of_screenshots(w: Win) { unsafe { let _ = SetWindowDisplayAffinity(w.h(), WDA_EXCLUDEFROMCAPTURE); } }

pub fn apps_use_dark() -> bool { is_dark(w!("AppsUseLightTheme")) }
pub fn taskbar_is_dark() -> bool { is_dark(w!("SystemUsesLightTheme")) }
fn is_dark(value: PCWSTR) -> bool {
    let (mut light, mut size) = (1u32, 4u32);
    let r = unsafe { RegGetValueW(HKEY_CURRENT_USER, w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"), value, RRF_RT_REG_DWORD, None, Some((&raw mut light).cast()), Some(&mut size)) };
    r.is_ok() && light == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    const RED: Color = Color(0xFFFF_0000);
    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> Rect { Rect { left, top, right, bottom } }
    fn at(s: &Surface, x: i32, y: i32) -> u32 { let i = ((y * s.w + x) * 4) as usize; u32::from_le_bytes(s.pixels()[i..i + 4].try_into().unwrap()) }
    fn count(s: &Surface, f: impl Fn(u32) -> bool) -> usize { s.pixels().as_chunks::<4>().0.iter().filter(|p| f(u32::from_le_bytes(**p))).count() }
    fn plain(w: u32, h: u32, px: u32) -> Image { Image { w, h, bgra: px.to_le_bytes().repeat((w * h) as usize) } }

    #[test] fn mixing_is_exact_at_both_ends_and_rounds_between() {
        for px in [0, 0xFFFF_FFFF, 0x8040_2010, 0xFF12_3456] { assert_eq!(scale(px, 255), px); assert_eq!(scale(px, 0), 0); }
        for b in 0..=255u32 { for n in 0..=255u32 { assert_eq!(scale(b << 24 | b, n) & 0xFF, (b * n + 127) / 255); assert_eq!(scale(b << 24, n) >> 24, (b * n + 127) / 255); } }
        assert_eq!(Color(0x80FF_0000).premultiplied(), 0x8080_0000);
        assert_eq!(over(0xFFFF_FFFF, Color(0x8000_0000).premultiplied()), 0xFF7F_7F7F);
        over(0xFFFF_FFFF, 0x00FF_FFFF); // not a valid pixel, but files can contain it
    }
    #[test] fn impossible_sizes_are_refused() {
        for (w, h) in [(0, 5), (5, 0), (-1, 5), (i32::MAX, 2), (60_000, 60_000)] { assert!(Surface::new(w, h).is_none()); }
        let s = Surface::new(7, 3).unwrap(); assert_eq!((s.size(), s.pixels().len()), ((7, 3), 84)); assert!(s.pixels().iter().all(|&b| b == 0));
    }
    #[test] fn fill_stays_inside_and_mixes() {
        let mut s = Surface::new(10, 10).unwrap();
        s.fill(rect(-5, -5, 3, 2), RED); assert_eq!(count(&s, |p| p == 0xFFFF_0000), 6); assert_eq!(count(&s, |p| p == 0), 94);
        s.fill(rect(20, 20, 30, 30), RED); s.fill(rect(5, 5, 5, 9), RED); s.fill(rect(8, 8, 2, 2), RED); assert_eq!(count(&s, |p| p != 0), 6);
        s.fill(rect(0, 0, 10, 10), Color(0x8000_0000)); assert_eq!(at(&s, 0, 0), 0xFF7F_0000); assert_eq!(at(&s, 9, 9), 0x8000_0000);
        s.fill(rect(0, 0, 10, 10), Color(0x00FF_FFFF)); assert_eq!(at(&s, 9, 9), 0x8000_0000, "a colour without alpha changes nothing");
    }
    #[test] fn round_corners_are_smooth_and_symmetrical() {
        let mut s = Surface::new(40, 30).unwrap(); s.round_rect(rect(0, 0, 40, 30), 10, RED);
        assert_eq!(at(&s, 0, 0), 0); assert_eq!(at(&s, 20, 0), 0xFFFF_0000); assert_eq!(at(&s, 0, 15), 0xFFFF_0000); assert_eq!(at(&s, 20, 15), 0xFFFF_0000);
        assert!(count(&s, |p| p != 0 && p >> 24 != 255) >= 16, "no half covered pixels");
        for y in 0..30 { for x in 0..40 { let p = at(&s, x, y); assert_eq!(p, at(&s, 39 - x, y)); assert_eq!(p, at(&s, x, 29 - y)); } }
        let area = s.pixels().as_chunks::<4>().0.iter().map(|p| p[3] as f32 / 255.0).sum::<f32>();
        assert!((area - (1200.0 - 100.0 * (4.0 - std::f32::consts::PI))).abs() < 2.0, "area {area}");
        let mut a = Surface::new(9, 9).unwrap(); a.round_rect(rect(0, 0, 9, 9), 99, RED); assert_eq!(at(&a, 4, 4), 0xFFFF_0000); assert_eq!(at(&a, 0, 0), 0);
        let mut b = Surface::new(9, 9).unwrap(); b.round_rect(rect(1, 1, 8, 8), -3, RED); assert_eq!(count(&b, |p| p == 0xFFFF_0000), 49);
        let mut c = Surface::new(9, 9).unwrap(); c.round_rect(rect(-20, -20, 40, 40), 10, RED); assert_eq!(count(&c, |p| p == 0xFFFF_0000), 81);
    }
    #[test] fn rounding_off_is_the_opposite_of_a_round_rectangle() {
        for (r, radius) in [(rect(0, 0, 40, 30), 10), (rect(3, 4, 37, 29), 4), (rect(-6, -5, 30, 60), 12), (rect(1, 1, 8, 8), 99)] {
            let (mut inside, mut corners) = (Surface::new(40, 30).unwrap(), Surface::new(40, 30).unwrap()); inside.round_rect(r, radius, RED); corners.round_off(r, radius, RED);
            for y in 0..30 { for x in 0..40 { let sum = (at(&inside, x, y) >> 24) + (at(&corners, x, y) >> 24); assert_eq!(sum, if r.contains(Point { x, y }) { 255 } else { 0 }, "{r:?} {radius}: {x},{y}") } }
            assert!(count(&corners, |p| p >> 24 == 255) > 0 && count(&corners, |p| p != 0 && p >> 24 != 255) > 0);
        }
        // White contents on a red frame get round corners, and the rest of them stays as it is.
        let mut s = Surface::new(40, 30).unwrap(); s.fill(rect(0, 0, 40, 30), RED); let mut want = Surface::new(40, 30).unwrap(); want.fill(rect(0, 0, 40, 30), RED);
        let white = Color(0xFFFF_FFFF); s.fill(rect(4, 4, 36, 26), white); s.round_off(rect(4, 4, 36, 26), 6, RED); want.round_rect(rect(4, 4, 36, 26), 6, white);
        for (a, b) in s.pixels().iter().zip(want.pixels()) { assert!(a.abs_diff(*b) <= 1) } assert_eq!((at(&s, 4, 4), at(&s, 20, 4)), (0xFFFF_0000, 0xFFFF_FFFF));
        for (r, radius) in [(rect(4, 4, 36, 26), 0), (rect(4, 4, 36, 26), -3), (rect(-20, -20, 60, 50), 10), (rect(50, 50, 90, 90), 9), (rect(9, 9, 9, 20), 4)] { let mut s = Surface::new(40, 30).unwrap(); s.round_off(r, radius, RED); assert_eq!(count(&s, |p| p != 0), 0, "{r:?} {radius}") }
    }
    #[test] fn pictures_are_copied_scaled_and_clipped() {
        let mut s = Surface::new(8, 8).unwrap();
        let four = Image { w: 2, h: 2, bgra: [0xFF00_0000u32, 0xFFFF_FFFF, 0xFFFF_0000, 0xFF00_00FF].iter().flat_map(|p| p.to_le_bytes()).collect() };
        s.image(&four, rect(-1, 7, 1, 9)); assert_eq!(at(&s, 0, 7), 0xFFFF_FFFF); assert_eq!(count(&s, |p| p != 0), 1);
        // Any size of a plain picture keeps its colour exactly.
        for (w, h, to) in [(300, 200, rect(0, 0, 8, 8)), (1, 1, rect(0, 0, 8, 8)), (3, 5, rect(-7, -9, 30, 20)), (640, 1, rect(0, 0, 8, 8))] {
            s.pixels_mut().fill(0); s.image(&plain(w, h, 0x8040_2010), to); assert_eq!(count(&s, |p| p == 0x8040_2010), 64, "{w}x{h}");
        }
        // Black and white stripes, shrunk, are grey, not one of the two.
        let stripes = Image { w: 64, h: 64, bgra: (0..4096u32).flat_map(|i| (if i % 2 == 0 { 0xFF00_0000u32 } else { 0xFFFF_FFFF }).to_le_bytes()).collect() };
        s.pixels_mut().fill(0); s.image(&stripes, rect(0, 0, 8, 8)); assert!(count(&s, |p| (100..156).contains(&(p & 0xFF)) && p >> 24 == 255) == 64);
        // Enlarged: a smooth way from one side to the other.
        let two = Image { w: 2, h: 1, bgra: [0xFF00_0000u32, 0xFFFF_FFFF].iter().flat_map(|p| p.to_le_bytes()).collect() };
        s.image(&two, rect(0, 0, 8, 8)); let row: Vec<u32> = (0..8).map(|x| at(&s, x, 3) & 0xFF).collect(); assert!(row.is_sorted() && row[0] == 0 && row[7] == 255 && row[3] > 60 && row[3] < row[4], "{row:?}");
    }
    #[test] fn a_rough_picture_has_only_its_own_colours_and_is_clipped() {
        let numbers = |w: u32, h: u32| Image { w, h, bgra: (0..w * h).flat_map(|i| (0xFF00_0000 | i).to_le_bytes()).collect() }; let number = |s: &Surface, x, y| at(s, x, y) & 0xFF_FFFF;
        let mut s = Surface::new(8, 8).unwrap(); s.image_rough(&numbers(2, 2), rect(0, 0, 8, 8)); for y in 0..8 { for x in 0..8 { assert_eq!(number(&s, x, y), (x / 4 + y / 4 * 2) as u32) } }
        s.image_rough(&numbers(80, 40), rect(0, 0, 8, 8)); assert_eq!([(0, 0), (7, 0), (0, 7), (7, 7)].map(|(x, y)| number(&s, x, y)), [5 + 2 * 80, 75 + 2 * 80, 5 + 37 * 80, 75 + 37 * 80], "the middle of what a pixel covers");
        // In its own size it is the same as `image`, mixing included.
        let img = Image { bgra: 0x8040_2010u32.to_le_bytes().repeat(15), ..numbers(5, 3) }; let (mut a, mut b) = (Surface::new(9, 9).unwrap(), Surface::new(9, 9).unwrap()); for s in [&mut a, &mut b] { s.fill(rect(0, 0, 4, 9), RED) } a.image(&img, rect(2, -1, 7, 2)); b.image_rough(&img, rect(2, -1, 7, 2)); assert_eq!(a.pixels(), b.pixels());
        // Partly outside: the visible part is what a bigger surface shows there.
        for (w, h, to) in [(7, 5, rect(-30, -14, 110, 30)), (300, 200, rect(-5, 3, 70, 12)), (1, 1, rect(-1, -1, 9, 9)), (640, 1, rect(5, 5, 6, 500))] {
            let (mut small, mut big) = (Surface::new(60, 20).unwrap(), Surface::new(200, 600).unwrap()); small.image_rough(&numbers(w, h), to); big.image_rough(&numbers(w, h), rect(to.left + 50, to.top + 40, to.right + 50, to.bottom + 40));
            assert!(count(&small, |p| p != 0) > 0); for y in 0..20 { for x in 0..60 { assert_eq!(at(&small, x, y), at(&big, x + 50, y + 40), "{w}x{h} {x},{y}") } }
        }
        s.pixels_mut().fill(0); for to in [rect(8, 0, 20, 8), rect(3, 3, 3, 8), rect(6, 6, 2, 2)] { s.image_rough(&numbers(2, 2), to) } assert_eq!(count(&s, |p| p != 0), 0);
        s.image_rough(&numbers(2, 2), rect(-1_000_000_000, -1_000_000_000, 1_000_000_000, 1_000_000_000)); assert_eq!(count(&s, |p| p == 0xFF00_0003), 64);
    }
    #[test] fn a_picture_that_lies_about_its_size_is_ignored() {
        let mut s = Surface::new(4, 4).unwrap();
        for img in [Image::default(), Image { w: 9, h: 9, bgra: vec![255; 8] }, Image { w: u32::MAX, h: u32::MAX, bgra: vec![255; 4] }, Image { w: 0, h: 4, bgra: vec![] }] { s.image(&img, rect(0, 0, 4, 4)); s.image_rough(&img, rect(0, 0, 4, 4)); s.image_rough(&img, rect(0, 0, 2, 9)) }
        assert_eq!(count(&s, |p| p != 0), 0);
    }
    #[test] fn text_is_cut_coloured_and_stays_inside() {
        let f = Font::new("Segoe UI", 20, 400);
        let mut s = Surface::new(300, 60).unwrap();
        let short = s.text(rect(10, 10, 290, 50), "Finder", &f, RED, Align::Left);
        assert!((40..90).contains(&short), "{short}");
        assert!(count(&s, |p| p == 0xFFFF_0000) > 20, "no fully covered pixel"); assert_eq!(count(&s, |p| p & 0xFFFF != 0), 0, "another colour got in");
        let left = (0..300).find(|&x| (0..60).any(|y| at(&s, x, y) != 0)).unwrap(); let right = (0..300).rfind(|&x| (0..60).any(|y| at(&s, x, y) != 0)).unwrap();
        assert!(left >= 10 && right <= 10 + short + 2, "{left} {right}");

        s.pixels_mut().fill(0); s.text(rect(0, 0, 300, 60), "Finder", &f, RED, Align::Centre);
        let centre = ((0..300).find(|&x| (0..60).any(|y| at(&s, x, y) != 0)).unwrap() + (0..300).rfind(|&x| (0..60).any(|y| at(&s, x, y) != 0)).unwrap()) / 2; assert!((147..154).contains(&centre), "{centre}");
        s.pixels_mut().fill(0); assert_eq!(s.text(rect(0, 0, 290, 60), "Finder", &f, RED, Align::Right), short);
        let right = (0..300).rfind(|&x| (0..60).any(|y| at(&s, x, y) != 0)).unwrap(); assert!((286..290).contains(&right), "{right}");
        let rows: Vec<i32> = (0..60).filter(|&y| (0..300).any(|x| at(&s, x, y) != 0)).collect(); assert!(rows[0] > 15 && rows[rows.len() - 1] < 45, "{rows:?}");

        // Too long: cut, inside its box, and the same however long it is.
        s.pixels_mut().fill(0); let long = "Bericht über die Lage & mehr ".repeat(9); let r = rect(20, 20, 120, 44);
        assert_eq!(s.text(r, &long, &f, RED, Align::Left), 100);
        for y in 0..60 { for x in 0..300 { if at(&s, x, y) != 0 { assert!(r.contains(Point { x, y }), "{x},{y}") } } }
        let cut = s.pixels().to_vec(); s.pixels_mut().fill(0); s.text(r, &long.repeat(5000), &f, RED, Align::Left); assert_eq!(s.pixels(), cut);
        let mut plain = Surface::new(300, 60).unwrap(); plain.text(rect(20, 20, 300, 44), &long, &f, RED, Align::Left); let half = |s: &Surface| (20..60).map(|x| (0..60).map(|y| at(s, x, y)).collect::<Vec<_>>()).collect::<Vec<_>>();
        assert_eq!(half(&s), half(&plain), "the start of a cut text looks the same");
        let end = |s: &Surface| (100..120).map(|x| (0..60).map(|y| at(s, x, y)).collect::<Vec<_>>()).collect::<Vec<_>>(); assert_ne!(end(&s), end(&plain), "no ellipsis");
        // Partly outside the surface: the visible part is what a bigger surface shows there.
        for a in [Align::Left, Align::Centre, Align::Right] {
            let (mut small, mut big) = (Surface::new(60, 20).unwrap(), Surface::new(200, 80).unwrap());
            small.text(rect(-30, -14, 110, 30), "Force Quit Applications", &f, RED, a); big.text(rect(20, 26, 160, 70), "Force Quit Applications", &f, RED, a);
            assert!(count(&small, |p| p != 0) > 50); for y in 0..20 { for x in 0..60 { assert_eq!(at(&small, x, y), at(&big, x + 50, y + 40), "{a:?} {x},{y}") } }
        }

        s.pixels_mut().fill(0); assert_eq!(s.text(rect(0, 0, 300, 60), "", &f, RED, Align::Left), 0); assert_eq!(s.text(rect(0, 70, 300, 90), "x", &f, RED, Align::Left), 0); assert_eq!(count(&s, |p| p != 0), 0);
        assert!(s.text(rect(-20, -5, 300, 30), "partly\noutside\tand 日本語 עברית 🙂", &f, RED, Align::Left) > 100);
    }
    #[test] fn half_transparent_text_mixes_with_what_is_there() {
        let mut s = Surface::new(80, 40).unwrap(); s.fill(rect(0, 0, 80, 40), Color(0xFFFF_FFFF));
        s.text(rect(0, 0, 80, 40), "\u{2588}\u{2588}\u{2588}", &Font::new("Segoe UI", 24, 400), Color(0x8000_0000), Align::Centre);
        assert!(count(&s, |p| p == 0xFF7F_7F7F) > 50); assert_eq!(count(&s, |p| p >> 24 != 255), 0);
    }
    #[test] fn a_surface_and_a_font_can_move_to_another_thread() {
        let (mut s, f) = (Surface::new(50, 30).unwrap(), Font::new("Segoe UI", 18, 400));
        let s = std::thread::spawn(move || { s.text(rect(0, 0, 50, 30), "Hm", &f, RED, Align::Left); s }).join().unwrap();
        assert!(count(&s, |p| p != 0) > 20);
    }
    /// Reads the screen into memory and forgets it.
    #[test] fn a_piece_of_the_screen_is_opaque() {
        let mut s = Surface::new(20, 20).unwrap();
        assert!(!s.grab_screen(rect(5, 5, 5, 9)));
        if s.grab_screen(rect(0, 0, 10, 50)) { assert_eq!(count(&s, |p| p >> 24 == 255), 200) } // refused while the PC is locked
    }
    /// Runs `f` on a desktop of its own that is never shown, so its windows can be visible without anybody seeing them.
    fn on_private_desktop(f: impl FnOnce() + Send + 'static) {
        // Declared here, so that the crate needs no extra Windows feature for one test.
        #[link(name = "user32")]
        unsafe extern "system" {
            fn CreateDesktopW(name: PCWSTR, device: PCWSTR, mode: *const u8, flags: u32, access: u32, security: *const u8) -> *mut u8;
            fn SetThreadDesktop(desktop: *mut u8) -> BOOL;
            fn CloseDesktop(desktop: *mut u8) -> BOOL;
        }
        std::thread::spawn(move || unsafe {
            let all = 0x1000_0000; // GENERIC_ALL
            let desktop = CreateDesktopW(w!("MacButWindows.gdi.test"), PCWSTR::null(), std::ptr::null(), 0, all, std::ptr::null());
            assert!(SetThreadDesktop(desktop).as_bool());
            f();
            let _ = CloseDesktop(desktop); // it goes away with this thread
        }).join().unwrap();
    }
    #[test] fn a_window_shows_what_was_presented() {
        on_private_desktop(|| unsafe {
            let mut s = Surface::new(30, 20).unwrap(); s.fill(rect(0, 0, 30, 20), Color(0xFF10_2030)); s.fill(rect(10, 10, 20, 20), RED);
            let w = crate::pump::window(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, WS_POPUP, "test").unwrap();
            style_panel(w, true); keep_out_of_screenshots(w);
            SetWindowPos(w.h(), None, 100, 100, 30, 20, SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_NOZORDER).unwrap();
            s.present(w, rect(0, 0, 30, 20), Point::default()); s.present(w, rect(10, 10, 15, 15), Point { x: 1, y: 2 });
            let dc = GetDC(Some(w.h()));
            assert_eq!([(0, 0), (15, 15), (1, 2), (6, 7)].map(|(x, y)| GetPixel(dc, x, y).0), [0x30_2010, 0xFF, 0xFF, 0x30_2010]);
            ReleaseDC(Some(w.h()), dc); DestroyWindow(w.h()).unwrap();
            // A window that is gone is ignored.
            s.present(w, rect(0, 0, 30, 20), Point::default()); assert!(!s.present_layered(w, Point::default()));

            let w = crate::pump::window(WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, WS_POPUP, "test").unwrap();
            assert!(s.present_layered(w, Point { x: -50, y: 70 }));
            let mut r = RECT::default(); GetWindowRect(w.h(), &mut r).unwrap(); assert_eq!((r.left, r.top, r.right, r.bottom), (-50, 70, -20, 90)); DestroyWindow(w.h()).unwrap();
        });
    }
    /// Not a check: shows how long a whole monitor takes. `cargo test --release -p mbw-win gdi -- --ignored --nocapture`
    #[test] #[ignore] fn timings() {
        let time = |n: &str, f: &mut dyn FnMut()| { let t = std::time::Instant::now(); for _ in 0..5 { f() } println!("{n}: {:.1} ms", t.elapsed().as_secs_f64() * 200.0) };
        let (mut s, img, all) = (Surface::new(3840, 2160).unwrap(), plain(4000, 3000, 0xFF10_2030), rect(0, 0, 3840, 2160));
        time("opaque fill, 4K", &mut || s.fill(all, RED)); time("half transparent fill, 4K", &mut || s.fill(all, Color(0x6000_0000)));
        time("picture 4000x3000 to 1333x1000", &mut || s.image(&img, rect(0, 0, 1333, 1000))); time("picture 1:1, 4K", &mut || s.image(&img, rect(0, 0, 4000, 3000)));
        time("picture 4000x3000 to 2500x1875", &mut || s.image(&img, rect(0, 0, 2500, 1875))); time("the same, rough", &mut || s.image_rough(&img, rect(0, 0, 2500, 1875)));
        let f = Font::new("Cascadia Mono", 16, 400); time("60 lines of text", &mut || for y in 0..60 { s.text(rect(0, y * 20, 1200, y * 20 + 20), "fn main() { println!(\"the quick brown fox jumps over the lazy dog\"); } // and on it goes", &f, RED, Align::Left); });
    }
}
