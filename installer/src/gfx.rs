//! Pixel-matched GDI+ rendering helpers (same RGB palette,
//! two-ring hollow blue logo, vector icons, rounded rects, ClearType Segoe UI typography).

#![allow(non_snake_case)]

use crate::core::to_wide;
use std::ffi::c_void;
use windows_sys::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Rgb {
    pub a: u8,
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { a: 255, r, g, b }
    }
    pub const fn with_alpha(self, a: u8) -> Self {
        Self { a, ..self }
    }
    pub const fn to_gp(self) -> u32 {
        ((self.a as u32) << 24) | ((self.r as u32) << 16) | ((self.g as u32) << 8) | (self.b as u32)
    }
    pub const fn to_colorref(self) -> u32 {
        (self.r as u32) | ((self.g as u32) << 8) | ((self.b as u32) << 16)
    }
}

pub mod theme {
    use super::Rgb;
    pub const BLACK: Rgb = Rgb::rgb(10, 11, 15);
    pub const SEARCH_BG: Rgb = Rgb::rgb(20, 22, 28);
    pub const SURFACE: Rgb = Rgb::rgb(17, 19, 24);
    pub const ELEVATED: Rgb = Rgb::rgb(30, 33, 40);
    pub const HOVER: Rgb = Rgb::rgb(40, 44, 54);
    pub const BORDER: Rgb = Rgb::rgb(46, 50, 60);
    pub const DIVIDER: Rgb = Rgb::rgb(31, 34, 42);
    pub const ACCENT: Rgb = Rgb::rgb(22, 136, 255);
    pub const ACCENT_HOVER: Rgb = Rgb::rgb(54, 154, 255);
    pub const DANGER: Rgb = Rgb::rgb(220, 78, 84);
    pub const SUCCESS: Rgb = Rgb::rgb(58, 204, 118);
    pub const TEXT: Rgb = Rgb::rgb(238, 240, 244);
    pub const TEXT_DIM: Rgb = Rgb::rgb(166, 171, 182);
    pub const TEXT_MUTE: Rgb = Rgb::rgb(112, 118, 130);
    pub const REMOVE_TEXT: Rgb = Rgb::rgb(228, 152, 156);
    pub const REMOVE_HOVER: Rgb = Rgb::rgb(84, 34, 40);
    pub const PRIMARY_BTN_BG: Rgb = Rgb::rgb(42, 47, 58);
    pub const PRIMARY_BTN_BORDER: Rgb = Rgb::rgb(80, 87, 104);
    pub const PRIMARY_BTN_FG: Rgb = Rgb::rgb(250, 251, 254);
    pub const PRIMARY_BTN_HOVER_BG: Rgb = Rgb::rgb(54, 60, 74);
    pub const PRIMARY_BTN_HOVER_BORDER: Rgb = Rgb::rgb(106, 114, 136);
    pub const PRIMARY_BTN_HOVER_FG: Rgb = Rgb::rgb(255, 255, 255);
    pub const TOGGLE_OFF_TRACK: Rgb = Rgb::rgb(62, 66, 76);
    pub const TOGGLE_OFF_TRACK_HOVER: Rgb = Rgb::rgb(82, 87, 100);
    pub const TOGGLE_OFF_KNOB: Rgb = Rgb::rgb(208, 212, 222);
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum HAlign {
    Left,
    Center,
}

#[repr(C)]
struct GdiplusStartupInput {
    gdiplus_version: u32,
    debug_event_callback: *mut c_void,
    suppress_background_thread: i32,
    suppress_external_codecs: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct RectF {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl RectF {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }
}

type GpGraphics = c_void;
type GpBrush = c_void;
type GpPen = c_void;
type GpPath = c_void;
type GpFontFamily = c_void;
type GpFont = c_void;
type GpStringFormat = c_void;

const UNIT_PIXEL: i32 = 2;
const UNIT_POINT: i32 = 3;
const SMOOTHING_ANTI_ALIAS: i32 = 4;
const PIXEL_OFFSET_HIGH_QUALITY: i32 = 2;
const COMPOSITING_HIGH_QUALITY: i32 = 2;
const TEXT_RENDER_CLEARTYPE_GRIDFIT: i32 = 5;
const LINE_CAP_ROUND: i32 = 2;
const FILL_MODE_ALTERNATE: i32 = 0;
const STRING_TRIM_ELLIPSIS_CHAR: i32 = 3;
const STRING_FORMAT_NO_WRAP: i32 = 0x1000;

#[link(name = "gdiplus")]
extern "system" {
    fn GdiplusStartup(token: *mut usize, input: *const GdiplusStartupInput, output: *mut c_void) -> i32;
    fn GdiplusShutdown(token: usize);

    fn GdipCreateFromHDC(hdc: HDC, graphics: *mut *mut GpGraphics) -> i32;
    fn GdipDeleteGraphics(graphics: *mut GpGraphics) -> i32;
    fn GdipSetSmoothingMode(graphics: *mut GpGraphics, mode: i32) -> i32;
    fn GdipSetPixelOffsetMode(graphics: *mut GpGraphics, mode: i32) -> i32;
    fn GdipSetCompositingQuality(graphics: *mut GpGraphics, q: i32) -> i32;
    fn GdipSetTextRenderingHint(graphics: *mut GpGraphics, mode: i32) -> i32;
    fn GdipGraphicsClear(graphics: *mut GpGraphics, color: u32) -> i32;

    fn GdipCreateSolidFill(color: u32, brush: *mut *mut GpBrush) -> i32;
    fn GdipDeleteBrush(brush: *mut GpBrush) -> i32;

    fn GdipCreatePen1(color: u32, width: f32, unit: i32, pen: *mut *mut GpPen) -> i32;
    fn GdipDeletePen(pen: *mut GpPen) -> i32;
    fn GdipSetPenStartCap(pen: *mut GpPen, cap: i32) -> i32;
    fn GdipSetPenEndCap(pen: *mut GpPen, cap: i32) -> i32;

    fn GdipCreatePath(fill_mode: i32, path: *mut *mut GpPath) -> i32;
    fn GdipDeletePath(path: *mut GpPath) -> i32;
    fn GdipAddPathArc(path: *mut GpPath, x: f32, y: f32, w: f32, h: f32, start: f32, sweep: f32) -> i32;
    fn GdipAddPathRectangle(path: *mut GpPath, x: f32, y: f32, w: f32, h: f32) -> i32;
    fn GdipClosePathFigure(path: *mut GpPath) -> i32;
    fn GdipFillPath(graphics: *mut GpGraphics, brush: *mut GpBrush, path: *mut GpPath) -> i32;
    fn GdipDrawPath(graphics: *mut GpGraphics, pen: *mut GpPen, path: *mut GpPath) -> i32;

    fn GdipFillRectangle(graphics: *mut GpGraphics, brush: *mut GpBrush, x: f32, y: f32, w: f32, h: f32) -> i32;
    fn GdipDrawLine(graphics: *mut GpGraphics, pen: *mut GpPen, x1: f32, y1: f32, x2: f32, y2: f32) -> i32;
    fn GdipFillEllipse(graphics: *mut GpGraphics, brush: *mut GpBrush, x: f32, y: f32, w: f32, h: f32) -> i32;
    fn GdipCreateBitmapFromScan0(
        width: i32,
        height: i32,
        stride: i32,
        format: i32,
        scan0: *const u8,
        bitmap: *mut *mut c_void,
    ) -> i32;
    fn GdipDisposeImage(image: *mut c_void) -> i32;
    fn GdipDrawImageRect(graphics: *mut GpGraphics, image: *mut c_void, x: f32, y: f32, w: f32, h: f32) -> i32;
    fn GdipSetInterpolationMode(graphics: *mut GpGraphics, mode: i32) -> i32;

    fn GdipCreateFontFamilyFromName(name: *const u16, coll: *mut c_void, fam: *mut *mut GpFontFamily) -> i32;
    fn GdipDeleteFontFamily(fam: *mut GpFontFamily) -> i32;
    fn GdipCreateFont(fam: *mut GpFontFamily, em_size: f32, style: i32, unit: i32, font: *mut *mut GpFont) -> i32;
    fn GdipDeleteFont(font: *mut GpFont) -> i32;

    fn GdipCreateStringFormat(flags: i32, lang: u16, fmt: *mut *mut GpStringFormat) -> i32;
    fn GdipDeleteStringFormat(fmt: *mut GpStringFormat) -> i32;
    fn GdipSetStringFormatAlign(fmt: *mut GpStringFormat, align: i32) -> i32;
    fn GdipSetStringFormatLineAlign(fmt: *mut GpStringFormat, align: i32) -> i32;
    fn GdipSetStringFormatTrimming(fmt: *mut GpStringFormat, trim: i32) -> i32;
    fn GdipSetStringFormatFlags(fmt: *mut GpStringFormat, flags: i32) -> i32;

    fn GdipDrawString(
        graphics: *mut GpGraphics,
        string: *const u16,
        len: i32,
        font: *mut GpFont,
        rect: *const RectF,
        fmt: *mut GpStringFormat,
        brush: *mut GpBrush,
    ) -> i32;
    fn GdipMeasureString(
        graphics: *mut GpGraphics,
        string: *const u16,
        len: i32,
        font: *mut GpFont,
        layout_rect: *const RectF,
        fmt: *mut GpStringFormat,
        bound_box: *mut RectF,
        codepoints_fitted: *mut i32,
        lines_filled: *mut i32,
    ) -> i32;
}

pub struct GdiplusGuard {
    token: usize,
}

impl GdiplusGuard {
    pub fn init() -> Self {
        let input = GdiplusStartupInput {
            gdiplus_version: 1,
            debug_event_callback: std::ptr::null_mut(),
            suppress_background_thread: 0,
            suppress_external_codecs: 0,
        };
        let mut token = 0usize;
        unsafe {
            GdiplusStartup(&mut token, &input, std::ptr::null_mut());
        }
        Self { token }
    }
}

impl Drop for GdiplusGuard {
    fn drop(&mut self) {
        if self.token != 0 {
            unsafe { GdiplusShutdown(self.token) };
        }
    }
}

/// Offscreen 32-bit DIB double-buffer for 100% flicker-free crisp rendering.
pub struct Canvas {
    pub mem_dc: HDC,
    hbmp: HBITMAP,
    old_obj: *mut c_void,
    pub g: *mut GpGraphics,
    font_family: *mut GpFontFamily,
}

impl Canvas {
    pub fn new(target_dc: HDC, width: i32, height: i32) -> Option<Self> {
        if width <= 0 || height <= 0 {
            return None;
        }
        unsafe {
            let mem_dc = CreateCompatibleDC(target_dc);
            if mem_dc.is_null() {
                return None;
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    biHeight: -height,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    biSizeImage: 0,
                    biXPelsPerMeter: 0,
                    biYPelsPerMeter: 0,
                    biClrUsed: 0,
                    biClrImportant: 0,
                },
                bmiColors: [std::mem::zeroed(); 1],
            };
            let mut bits: *mut c_void = std::ptr::null_mut();
            let hbmp = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
            if hbmp.is_null() {
                DeleteDC(mem_dc);
                return None;
            }
            let old_obj = SelectObject(mem_dc, hbmp);
            let mut g: *mut GpGraphics = std::ptr::null_mut();
            if GdipCreateFromHDC(mem_dc, &mut g) != 0 || g.is_null() {
                SelectObject(mem_dc, old_obj);
                DeleteObject(hbmp);
                DeleteDC(mem_dc);
                return None;
            }
            GdipSetSmoothingMode(g, SMOOTHING_ANTI_ALIAS);
            GdipSetPixelOffsetMode(g, PIXEL_OFFSET_HIGH_QUALITY);
            GdipSetCompositingQuality(g, COMPOSITING_HIGH_QUALITY);
            GdipSetTextRenderingHint(g, TEXT_RENDER_CLEARTYPE_GRIDFIT);

            let wname = to_wide("Segoe UI");
            let mut font_family: *mut GpFontFamily = std::ptr::null_mut();
            let _ = GdipCreateFontFamilyFromName(wname.as_ptr(), std::ptr::null_mut(), &mut font_family);

            Some(Self {
                mem_dc,
                hbmp,
                old_obj,
                g,
                font_family,
            })
        }
    }

    pub fn clear(&self, c: Rgb) {
        unsafe { GdipGraphicsClear(self.g, c.to_gp()) };
    }

    fn make_rounded_path(r: RectF, radius: f32) -> *mut GpPath {
        unsafe {
            let mut path: *mut GpPath = std::ptr::null_mut();
            GdipCreatePath(FILL_MODE_ALTERNATE, &mut path);
            let d = (radius * 2.0).min(r.w).min(r.h);
            if d <= 0.5 {
                GdipAddPathRectangle(path, r.x, r.y, r.w, r.h);
                return path;
            }
            GdipAddPathArc(path, r.x, r.y, d, d, 180.0, 90.0);
            GdipAddPathArc(path, r.x + r.w - d, r.y, d, d, 270.0, 90.0);
            GdipAddPathArc(path, r.x + r.w - d, r.y + r.h - d, d, d, 0.0, 90.0);
            GdipAddPathArc(path, r.x, r.y + r.h - d, d, d, 90.0, 90.0);
            GdipClosePathFigure(path);
            path
        }
    }

    pub fn fill_round_rect(&self, r: RectF, radius: f32, c: Rgb) {
        unsafe {
            let path = Self::make_rounded_path(r, radius);
            let mut br: *mut GpBrush = std::ptr::null_mut();
            GdipCreateSolidFill(c.to_gp(), &mut br);
            GdipFillPath(self.g, br, path);
            GdipDeleteBrush(br);
            GdipDeletePath(path);
        }
    }

    pub fn draw_round_rect(&self, r: RectF, radius: f32, c: Rgb, width: f32) {
        unsafe {
            let path = Self::make_rounded_path(r, radius);
            let mut pen: *mut GpPen = std::ptr::null_mut();
            GdipCreatePen1(c.to_gp(), width, UNIT_PIXEL, &mut pen);
            GdipDrawPath(self.g, pen, path);
            GdipDeletePen(pen);
            GdipDeletePath(path);
        }
    }

    pub fn fill_rect(&self, r: RectF, c: Rgb) {
        unsafe {
            let mut br: *mut GpBrush = std::ptr::null_mut();
            GdipCreateSolidFill(c.to_gp(), &mut br);
            GdipFillRectangle(self.g, br, r.x, r.y, r.w, r.h);
            GdipDeleteBrush(br);
        }
    }

    pub fn draw_line(&self, x1: f32, y1: f32, x2: f32, y2: f32, c: Rgb, width: f32) {
        unsafe {
            let mut pen: *mut GpPen = std::ptr::null_mut();
            GdipCreatePen1(c.to_gp(), width, UNIT_PIXEL, &mut pen);
            GdipSetPenStartCap(pen, LINE_CAP_ROUND);
            GdipSetPenEndCap(pen, LINE_CAP_ROUND);
            GdipDrawLine(self.g, pen, x1, y1, x2, y2);
            GdipDeletePen(pen);
        }
    }

    pub fn fill_ellipse(&self, cx: f32, cy: f32, rx: f32, ry: f32, c: Rgb) {
        unsafe {
            let mut br: *mut GpBrush = std::ptr::null_mut();
            GdipCreateSolidFill(c.to_gp(), &mut br);
            GdipFillEllipse(self.g, br, cx - rx, cy - ry, rx * 2.0, ry * 2.0);
            GdipDeleteBrush(br);
        }
    }

    /// Exact radial-glow two-ring deep-navy/azure logo matching user's reference and app.ico 1:1.
    /// Pixel buffer is computed once and cached statically (0 CPU math on every paint/open).
    pub fn draw_logo(&self, cx: f32, cy: f32, radius: f32) {
        use std::sync::OnceLock;
        static LOGO_PX: OnceLock<Vec<u8>> = OnceLock::new();
        const SZ: i32 = 64;
        let px = LOGO_PX.get_or_init(|| {
            fn smooth(e0: f32, e1: f32, x: f32) -> f32 {
                let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
                t * t * (3.0 - 2.0 * t)
            }
            fn lerp(a: f32, b: f32, t: f32) -> f32 {
                a + (b - a) * t
            }
            let mut buf = vec![0u8; (SZ * SZ * 4) as usize];
            let half = (SZ - 1) as f32 / 2.0;
            let max_r = SZ as f32 * 0.48;
            for y in 0..SZ {
                for x in 0..SZ {
                    let dx = x as f32 - half;
                    let dy = y as f32 - half;
                    let t = (dx * dx + dy * dy).sqrt() / max_r;
                    if t > 1.04 {
                        continue;
                    }
                    let disc_a = 1.0 - smooth(0.90, 1.04, t);
                    let mut r = 0.0f32;
                    let mut g = 18.0f32;
                    let mut b = 42.0f32;

                    let d_out = (t - 0.76) / 0.155;
                    let w_out = (-(d_out * d_out) * 1.15).exp().clamp(0.0, 1.0);
                    let d_out_h = (t - 0.76) / 0.22;
                    let w_out_h = (-(d_out_h * d_out_h) * 1.5).exp() * 0.38;

                    let d_in = (t - 0.32) / 0.145;
                    let w_in = (-(d_in * d_in) * 1.15).exp().clamp(0.0, 1.0);
                    let d_in_h = (t - 0.32) / 0.21;
                    let w_in_h = (-(d_in_h * d_in_h) * 1.5).exp() * 0.38;

                    let h = w_out_h.max(w_in_h);
                    r = lerp(r, 16.0, h);
                    g = lerp(g, 88.0, h);
                    b = lerp(b, 165.0, h);

                    r = lerp(r, 50.0, w_out);
                    g = lerp(g, 150.0, w_out);
                    b = lerp(b, 244.0, w_out);

                    r = lerp(r, 50.0, w_in);
                    g = lerp(g, 144.0, w_in);
                    b = lerp(b, 238.0, w_in);

                    let hole = 1.0 - smooth(0.05, 0.17, t);
                    r = lerp(r, 0.0, hole * 0.65);
                    g = lerp(g, 18.0, hole * 0.3);
                    b = lerp(b, 36.0, hole * 0.3);

                    let idx = ((y * SZ + x) * 4) as usize;
                    buf[idx] = b.clamp(0.0, 255.0).round() as u8;
                    buf[idx + 1] = g.clamp(0.0, 255.0).round() as u8;
                    buf[idx + 2] = r.clamp(0.0, 255.0).round() as u8;
                    buf[idx + 3] = (disc_a.clamp(0.0, 1.0) * 255.0).round() as u8;
                }
            }
            buf
        });
        unsafe {
            let mut img: *mut c_void = std::ptr::null_mut();
            // PixelFormat32bppARGB = 0x0026200A
            if GdipCreateBitmapFromScan0(SZ, SZ, SZ * 4, 0x0026200A, px.as_ptr(), &mut img) == 0
                && !img.is_null()
            {
                let d = radius * 2.15;
                GdipSetInterpolationMode(self.g, 7 /* HighQualityBicubic */);
                GdipDrawImageRect(self.g, img, cx - d / 2.0, cy - d / 2.0, d, d);
                GdipDisposeImage(img);
            }
        }
    }

    pub fn draw_text(
        &self,
        text: &str,
        r: RectF,
        pt_size: f32,
        bold: bool,
        color: Rgb,
        align: HAlign,
        ellipsis: bool,
    ) {
        if text.is_empty() || self.font_family.is_null() {
            return;
        }
        unsafe {
            let style = if bold { 1 } else { 0 };
            let mut font: *mut GpFont = std::ptr::null_mut();
            GdipCreateFont(self.font_family, pt_size, style, UNIT_POINT, &mut font);

            let mut fmt: *mut GpStringFormat = std::ptr::null_mut();
            GdipCreateStringFormat(0, 0, &mut fmt);
            GdipSetStringFormatAlign(
                fmt,
                match align {
                    HAlign::Left => 0,
                    HAlign::Center => 1,
                },
            );
            GdipSetStringFormatLineAlign(fmt, 1); // Middle
            GdipSetStringFormatFlags(fmt, STRING_FORMAT_NO_WRAP);
            if ellipsis {
                GdipSetStringFormatTrimming(fmt, STRING_TRIM_ELLIPSIS_CHAR);
            }

            let mut br: *mut GpBrush = std::ptr::null_mut();
            GdipCreateSolidFill(color.to_gp(), &mut br);

            let wtext = to_wide(text);
            let len = (wtext.len() - 1) as i32;
            GdipDrawString(self.g, wtext.as_ptr(), len, font, &r, fmt, br);

            GdipDeleteBrush(br);
            GdipDeleteStringFormat(fmt);
            GdipDeleteFont(font);
        }
    }

    pub fn measure_text_width(&self, text: &str, pt_size: f32, bold: bool) -> f32 {
        if text.is_empty() || self.font_family.is_null() {
            return 0.0;
        }
        unsafe {
            let style = if bold { 1 } else { 0 };
            let mut font: *mut GpFont = std::ptr::null_mut();
            GdipCreateFont(self.font_family, pt_size, style, UNIT_POINT, &mut font);

            let mut fmt: *mut GpStringFormat = std::ptr::null_mut();
            GdipCreateStringFormat(0, 0, &mut fmt);
            GdipSetStringFormatFlags(fmt, STRING_FORMAT_NO_WRAP);

            let wtext = to_wide(text);
            let len = (wtext.len() - 1) as i32;
            let layout = RectF::new(0.0, 0.0, 4000.0, 200.0);
            let mut bb = RectF::new(0.0, 0.0, 0.0, 0.0);
            let mut fitted = 0;
            let mut lines = 0;
            GdipMeasureString(
                self.g,
                wtext.as_ptr(),
                len,
                font,
                &layout,
                fmt,
                &mut bb,
                &mut fitted,
                &mut lines,
            );
            GdipDeleteStringFormat(fmt);
            GdipDeleteFont(font);
            bb.w
        }
    }

    pub fn draw_button(
        &self,
        r: RectF,
        radius: f32,
        text: &str,
        bg: Rgb,
        border: Option<Rgb>,
        fg: Rgb,
        pt_size: f32,
        bold: bool,
    ) {
        let inset = RectF::new(r.x + 1.0, r.y + 1.0, r.w - 2.0, r.h - 2.0);
        self.fill_round_rect(inset, radius, bg);
        if let Some(bc) = border {
            self.draw_round_rect(inset, radius, bc, 1.0);
        }
        self.draw_text(text, inset, pt_size, bold, fg, HAlign::Center, false);
    }

    pub fn draw_toggle(&self, r: RectF, checked: bool, hovered: bool) {
        let inner = RectF::new(r.x + 1.0, r.y + 1.0, r.w - 2.0, r.h - 2.0);
        let track = if checked {
            if hovered { theme::ACCENT_HOVER } else { theme::ACCENT }
        } else if hovered {
            theme::TOGGLE_OFF_TRACK_HOVER
        } else {
            theme::TOGGLE_OFF_TRACK
        };
        self.fill_round_rect(inner, inner.h / 2.0, track);
        let d = r.h - 8.0;
        let rad = d / 2.0 + if hovered { 0.7 } else { 0.0 };
        let cx = if checked {
            r.x + r.w - (d / 2.0) - 4.0
        } else {
            r.x + (d / 2.0) + 4.0
        };
        let cy = r.y + r.h / 2.0;
        self.fill_ellipse(
            cx,
            cy,
            rad,
            rad,
            if checked || hovered {
                Rgb::rgb(255, 255, 255)
            } else {
                theme::TOGGLE_OFF_KNOB
            },
        );
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            if !self.font_family.is_null() {
                GdipDeleteFontFamily(self.font_family);
            }
            if !self.g.is_null() {
                GdipDeleteGraphics(self.g);
            }
            if !self.hbmp.is_null() {
                SelectObject(self.mem_dc, self.old_obj);
                DeleteObject(self.hbmp);
            }
            if !self.mem_dc.is_null() {
                DeleteDC(self.mem_dc);
            }
        }
    }
}
