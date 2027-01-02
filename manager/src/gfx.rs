//! Exact pixel-matched GDI+ rendering helpers (same RGB palette, rounded rects, toggle, slider, vector icons).
//! two-ring hollow blue logo, vector icons, rounded rects, ClearType Segoe UI typography).

#![allow(non_snake_case)]

use crate::core::to_wide;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use windows_sys::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
    pub const SEARCH_BG: Rgb = Rgb::rgb(20, 22, 28);
    pub const SURFACE: Rgb = Rgb::rgb(17, 19, 24);
    pub const ELEVATED: Rgb = Rgb::rgb(30, 33, 40);
    pub const HOVER: Rgb = Rgb::rgb(40, 44, 54);
    pub const BORDER: Rgb = Rgb::rgb(46, 50, 60);
    pub const DIVIDER: Rgb = Rgb::rgb(31, 34, 42);
    pub const TRACK_BG: Rgb = Rgb::rgb(52, 56, 68);
    pub const ACCENT: Rgb = Rgb::rgb(22, 136, 255);
    pub const ACCENT_HOVER: Rgb = Rgb::rgb(54, 154, 255);
    pub const SUCCESS: Rgb = Rgb::rgb(58, 204, 118);
    pub const WARNING: Rgb = Rgb::rgb(242, 186, 84);
    pub const TEXT: Rgb = Rgb::rgb(238, 240, 244);
    pub const TEXT_DIM: Rgb = Rgb::rgb(166, 171, 182);
    pub const TEXT_MUTE: Rgb = Rgb::rgb(112, 118, 130);
    pub const REMOVE_TEXT: Rgb = Rgb::rgb(228, 152, 156);
    pub const REMOVE_HOVER: Rgb = Rgb::rgb(84, 34, 40);
    pub const REMOVE_BTN_HOVER_BG: Rgb = Rgb::rgb(106, 26, 44);
    pub const REMOVE_BTN_HOVER_BORDER: Rgb = Rgb::rgb(208, 66, 92);
    pub const REMOVE_BTN_HOVER_FG: Rgb = Rgb::rgb(255, 240, 243);
    pub const PRIMARY_BTN_BG: Rgb = Rgb::rgb(42, 47, 58);
    pub const PRIMARY_BTN_BORDER: Rgb = Rgb::rgb(80, 87, 104);
    pub const PRIMARY_BTN_FG: Rgb = Rgb::rgb(250, 251, 254);
    pub const PRIMARY_BTN_HOVER_BG: Rgb = Rgb::rgb(54, 60, 74);
    pub const PRIMARY_BTN_HOVER_BORDER: Rgb = Rgb::rgb(106, 114, 136);
    pub const PRIMARY_BTN_HOVER_FG: Rgb = Rgb::rgb(255, 255, 255);

    pub const ROW_FOCUS_BG: Rgb = Rgb::rgb(18, 42, 70);
    pub const ROW_FOCUS_BORDER: Rgb = Rgb::rgb(22, 136, 255);
    pub const ROW_FOCUS_BAR: Rgb = Rgb::rgb(22, 136, 255);
    pub const BTN_FOCUS_BG: Rgb = Rgb::rgb(22, 48, 80);
    pub const BTN_FOCUS_BORDER: Rgb = Rgb::rgb(54, 154, 255);
    pub const TOGGLE_OFF_TRACK: Rgb = Rgb::rgb(62, 66, 76);
    pub const TOGGLE_OFF_TRACK_HOVER: Rgb = Rgb::rgb(82, 87, 100);
    pub const TOGGLE_OFF_KNOB: Rgb = Rgb::rgb(208, 212, 222);
    pub const SLIDER_THUMB: Rgb = Rgb::rgb(236, 238, 242);
    pub const SCROLL_THUMB: Rgb = Rgb::rgb(56, 61, 74);
    pub const SCROLL_THUMB_DRAG: Rgb = Rgb::rgb(95, 102, 118);
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum IconKind {
    None,
    Download,
    Trash,
    Gamepad,
    MoveCross,
    Resize,
    Search,
    Warning,
    Plus,
    Sun(u8),
    Undo,
    Gear,
    Back,
    Close,
    EyeOff,
    Sort,
    Keyboard,
    ShapeCircle,
    ShapeCross,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PromptGlyph {
    DpadVert,
    DpadHoriz,
    DpadDown,
    DpadAll,
    FaceA(crate::bindings::PadStyle),
    FaceB(crate::bindings::PadStyle),
    FaceX(crate::bindings::PadStyle),
    FaceY(crate::bindings::PadStyle),
    BumperLeft(crate::bindings::PadStyle),
    BumperRight(crate::bindings::PadStyle),
    TriggerLeft(crate::bindings::PadStyle),
    TriggerRight(crate::bindings::PadStyle),
    Pill(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum HAlign {
    Left,
    Center,
    Right,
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
struct PointF {
    x: f32,
    y: f32,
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
const LINE_JOIN_ROUND: i32 = 2;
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
    fn GdipSaveGraphics(graphics: *mut GpGraphics, state: *mut u32) -> i32;
    fn GdipRestoreGraphics(graphics: *mut GpGraphics, state: u32) -> i32;
    fn GdipTranslateWorldTransform(graphics: *mut GpGraphics, dx: f32, dy: f32, order: i32) -> i32;
    fn GdipScaleWorldTransform(graphics: *mut GpGraphics, sx: f32, sy: f32, order: i32) -> i32;
    fn GdipSetClipRect(graphics: *mut GpGraphics, x: f32, y: f32, w: f32, h: f32, mode: i32) -> i32;
    fn GdipResetClip(graphics: *mut GpGraphics) -> i32;
    fn GdipGetDpiY(graphics: *mut GpGraphics, dpi: *mut f32) -> i32;

    fn GdipCreateSolidFill(color: u32, brush: *mut *mut GpBrush) -> i32;
    fn GdipDeleteBrush(brush: *mut GpBrush) -> i32;

    fn GdipCreatePen1(color: u32, width: f32, unit: i32, pen: *mut *mut GpPen) -> i32;
    fn GdipDeletePen(pen: *mut GpPen) -> i32;
    fn GdipSetPenStartCap(pen: *mut GpPen, cap: i32) -> i32;
    fn GdipSetPenEndCap(pen: *mut GpPen, cap: i32) -> i32;
    fn GdipSetPenLineJoin(pen: *mut GpPen, join: i32) -> i32;

    fn GdipCreatePath(fill_mode: i32, path: *mut *mut GpPath) -> i32;
    fn GdipDeletePath(path: *mut GpPath) -> i32;
    fn GdipAddPathArc(path: *mut GpPath, x: f32, y: f32, w: f32, h: f32, start: f32, sweep: f32) -> i32;
    fn GdipAddPathBezier(
        path: *mut GpPath,
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        x3: f32,
        y3: f32,
        x4: f32,
        y4: f32,
    ) -> i32;
    fn GdipAddPathRectangle(path: *mut GpPath, x: f32, y: f32, w: f32, h: f32) -> i32;
    fn GdipAddPathPolygon(path: *mut GpPath, points: *const PointF, count: i32) -> i32;
    fn GdipAddPathString(
        path: *mut GpPath,
        string: *const u16,
        len: i32,
        fam: *const GpFontFamily,
        style: i32,
        em_size: f32,
        layout_rect: *const RectF,
        fmt: *const GpStringFormat,
    ) -> i32;
    fn GdipGetPathWorldBounds(
        path: *mut GpPath,
        bounds: *mut RectF,
        matrix: *const c_void,
        pen: *const GpPen,
    ) -> i32;
    fn GdipClosePathFigure(path: *mut GpPath) -> i32;
    fn GdipFillPath(graphics: *mut GpGraphics, brush: *mut GpBrush, path: *mut GpPath) -> i32;
    fn GdipDrawPath(graphics: *mut GpGraphics, pen: *mut GpPen, path: *mut GpPath) -> i32;

    fn GdipFillRectangle(graphics: *mut GpGraphics, brush: *mut GpBrush, x: f32, y: f32, w: f32, h: f32) -> i32;
    fn GdipDrawRectangle(graphics: *mut GpGraphics, pen: *mut GpPen, x: f32, y: f32, w: f32, h: f32) -> i32;
    fn GdipDrawLine(graphics: *mut GpGraphics, pen: *mut GpPen, x1: f32, y1: f32, x2: f32, y2: f32) -> i32;
    fn GdipFillEllipse(graphics: *mut GpGraphics, brush: *mut GpBrush, x: f32, y: f32, w: f32, h: f32) -> i32;
    fn GdipDrawEllipse(graphics: *mut GpGraphics, pen: *mut GpPen, x: f32, y: f32, w: f32, h: f32) -> i32;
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

struct GdipResourceCache {
    font_family: *mut GpFontFamily,
    fonts: Option<HashMap<(u32, bool), *mut GpFont>>,
    badge_paths: Option<HashMap<(String, u32), (*mut GpPath, RectF)>>,
    formats: [*mut GpStringFormat; 6],
    measure_fmt: *mut GpStringFormat,
    logo_bmp: *mut c_void,
}

impl GdipResourceCache {
    const fn new() -> Self {
        Self {
            font_family: std::ptr::null_mut(),
            fonts: None,
            badge_paths: None,
            formats: [std::ptr::null_mut(); 6],
            measure_fmt: std::ptr::null_mut(),
            logo_bmp: std::ptr::null_mut(),
        }
    }

    unsafe fn ensure_family(&mut self) -> *mut GpFontFamily {
        if self.font_family.is_null() {
            let wname = to_wide("Segoe UI");
            let _ = GdipCreateFontFamilyFromName(
                wname.as_ptr(),
                std::ptr::null_mut(),
                &mut self.font_family,
            );
        }
        self.font_family
    }

    unsafe fn get_font(&mut self, pt_size: f32, bold: bool) -> *mut GpFont {
        let fam = self.ensure_family();
        if fam.is_null() {
            return std::ptr::null_mut();
        }
        let key = (pt_size.to_bits(), bold);
        let map = self.fonts.get_or_insert_with(HashMap::new);
        if let Some(&f) = map.get(&key) {
            return f;
        }
        let style = if bold { 1 } else { 0 };
        let mut font: *mut GpFont = std::ptr::null_mut();
        if GdipCreateFont(fam, pt_size, style, UNIT_POINT, &mut font) == 0 && !font.is_null() {
            if map.len() >= 64 {
                for (_, old_f) in map.drain() {
                    if !old_f.is_null() {
                        GdipDeleteFont(old_f);
                    }
                }
            }
            map.insert(key, font);
            font
        } else {
            std::ptr::null_mut()
        }
    }

    unsafe fn get_format(&mut self, align: HAlign, ellipsis: bool) -> *mut GpStringFormat {
        let idx = (align as usize) * 2 + (ellipsis as usize);
        if !self.formats[idx].is_null() {
            return self.formats[idx];
        }
        let mut fmt: *mut GpStringFormat = std::ptr::null_mut();
        if GdipCreateStringFormat(0, 0, &mut fmt) == 0 && !fmt.is_null() {
            GdipSetStringFormatAlign(
                fmt,
                match align {
                    HAlign::Left => 0,
                    HAlign::Center => 1,
                    HAlign::Right => 2,
                },
            );
            GdipSetStringFormatLineAlign(fmt, 1); // Middle
            GdipSetStringFormatFlags(fmt, STRING_FORMAT_NO_WRAP);
            if ellipsis {
                GdipSetStringFormatTrimming(fmt, STRING_TRIM_ELLIPSIS_CHAR);
            }
            self.formats[idx] = fmt;
            fmt
        } else {
            std::ptr::null_mut()
        }
    }

    unsafe fn get_measure_format(&mut self) -> *mut GpStringFormat {
        if !self.measure_fmt.is_null() {
            return self.measure_fmt;
        }
        let mut fmt: *mut GpStringFormat = std::ptr::null_mut();
        if GdipCreateStringFormat(0, 0, &mut fmt) == 0 && !fmt.is_null() {
            GdipSetStringFormatFlags(fmt, STRING_FORMAT_NO_WRAP);
            self.measure_fmt = fmt;
            fmt
        } else {
            std::ptr::null_mut()
        }
    }

    unsafe fn get_badge_path(&mut self, text: &str, em_px: f32) -> Option<(*mut GpPath, RectF)> {
        let em_key = (em_px * 100.0).round() as u32;
        if let Some(map) = self.badge_paths.as_ref() {
            if let Some((_, &entry)) = map.iter().find(|((s, k), _)| s == text && *k == em_key) {
                return Some(entry);
            }
        }
        let fam = self.ensure_family();
        let fmt = self.get_measure_format();
        if fam.is_null() || fmt.is_null() {
            return None;
        }
        let mut path: *mut GpPath = std::ptr::null_mut();
        if GdipCreatePath(FILL_MODE_ALTERNATE, &mut path) != 0 || path.is_null() {
            return None;
        }
        let wtext = to_wide(text);
        let len = (wtext.len() - 1) as i32;
        let origin = RectF::new(0.0, 0.0, 0.0, 0.0);
        let added = GdipAddPathString(
            path,
            wtext.as_ptr(),
            len,
            fam,
            1, // Bold
            em_px,
            &origin,
            fmt,
        );
        let mut bounds = RectF::new(0.0, 0.0, 0.0, 0.0);
        if added == 0
            && GdipGetPathWorldBounds(path, &mut bounds, std::ptr::null(), std::ptr::null()) == 0
            && bounds.w > 0.0
            && bounds.h > 0.0
        {
            let map = self.badge_paths.get_or_insert_with(HashMap::new);
            if map.len() >= 64 {
                for (_, (old_p, _)) in map.drain() {
                    if !old_p.is_null() {
                        GdipDeletePath(old_p);
                    }
                }
            }
            map.insert((text.to_string(), em_key), (path, bounds));
            Some((path, bounds))
        } else {
            GdipDeletePath(path);
            None
        }
    }

    unsafe fn get_logo_bmp(&mut self, px: &'static [u8], sz: i32) -> *mut c_void {
        if !self.logo_bmp.is_null() {
            return self.logo_bmp;
        }
        let mut img: *mut c_void = std::ptr::null_mut();
        // PixelFormat32bppARGB = 0x0026200A
        if GdipCreateBitmapFromScan0(sz, sz, sz * 4, 0x0026200A, px.as_ptr(), &mut img) == 0
            && !img.is_null()
        {
            self.logo_bmp = img;
            img
        } else {
            std::ptr::null_mut()
        }
    }

    unsafe fn clear(&mut self) {
        if !self.logo_bmp.is_null() {
            GdipDisposeImage(self.logo_bmp);
            self.logo_bmp = std::ptr::null_mut();
        }
        if !self.measure_fmt.is_null() {
            GdipDeleteStringFormat(self.measure_fmt);
            self.measure_fmt = std::ptr::null_mut();
        }
        for slot in &mut self.formats {
            if !slot.is_null() {
                GdipDeleteStringFormat(*slot);
                *slot = std::ptr::null_mut();
            }
        }
        if let Some(map) = self.badge_paths.take() {
            for (_, (p, _)) in map {
                if !p.is_null() {
                    GdipDeletePath(p);
                }
            }
        }
        if let Some(map) = self.fonts.take() {
            for (_, f) in map {
                if !f.is_null() {
                    GdipDeleteFont(f);
                }
            }
        }
        if !self.font_family.is_null() {
            GdipDeleteFontFamily(self.font_family);
            self.font_family = std::ptr::null_mut();
        }
    }
}

thread_local! {
    static GDIP_CACHE: RefCell<GdipResourceCache> = const { RefCell::new(GdipResourceCache::new()) };
}

pub fn clear_gdip_cache() {
    GDIP_CACHE.with(|cell| {
        if let Ok(mut cache) = cell.try_borrow_mut() {
            unsafe { cache.clear() };
        }
    });
}

impl Drop for GdiplusGuard {
    fn drop(&mut self) {
        clear_gdip_cache();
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
    pub bits: *const u8,
    pub width: i32,
    pub height: i32,
}

impl Canvas {
    pub fn ensure_cached(
        slot: &mut Option<Canvas>,
        target_dc: HDC,
        width: i32,
        height: i32,
    ) -> Option<&Canvas> {
        if width <= 0 || height <= 0 {
            *slot = None;
            return None;
        }
        let needs_new = match slot.as_ref() {
            Some(c) => c.width != width || c.height != height,
            None => true,
        };
        if needs_new {
            *slot = Self::new(target_dc, width, height);
        } else if let Some(c) = slot.as_ref() {
            c.reset_clip();
        }
        slot.as_ref()
    }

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

            Some(Self {
                mem_dc,
                hbmp,
                old_obj,
                g,
                bits: bits as *const u8,
                width,
                height,
            })
        }
    }

    pub fn clear(&self, c: Rgb) {
        unsafe { GdipGraphicsClear(self.g, c.to_gp()) };
    }

    pub fn set_clip(&self, x: f32, y: f32, w: f32, h: f32) {
        unsafe { GdipSetClipRect(self.g, x, y, w, h, 0) };
    }

    pub fn reset_clip(&self) {
        unsafe { GdipResetClip(self.g) };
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

    pub fn draw_rect(&self, r: RectF, c: Rgb, width: f32) {
        unsafe {
            let mut pen: *mut GpPen = std::ptr::null_mut();
            GdipCreatePen1(c.to_gp(), width, UNIT_PIXEL, &mut pen);
            GdipDrawRectangle(self.g, pen, r.x, r.y, r.w, r.h);
            GdipDeletePen(pen);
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

    pub fn draw_ellipse(&self, cx: f32, cy: f32, rx: f32, ry: f32, c: Rgb, width: f32) {
        unsafe {
            let mut pen: *mut GpPen = std::ptr::null_mut();
            GdipCreatePen1(c.to_gp(), width, UNIT_PIXEL, &mut pen);
            GdipDrawEllipse(self.g, pen, cx - rx, cy - ry, rx * 2.0, ry * 2.0);
            GdipDeletePen(pen);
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
        GDIP_CACHE.with(|cell| {
            let mut cache = cell.borrow_mut();
            unsafe {
                let img = cache.get_logo_bmp(px.as_slice(), SZ);
                if !img.is_null() {
                    let d = radius * 2.15;
                    GdipSetInterpolationMode(self.g, 7 /* HighQualityBicubic */);
                    GdipDrawImageRect(self.g, img, cx - d / 2.0, cy - d / 2.0, d, d);
                }
            }
        });
    }

    /// Crisp vector icons for buttons and status rows.
    pub fn draw_icon(&self, kind: IconKind, cx: f32, cy: f32, scale: f32, color: Rgb) {
        if kind == IconKind::None {
            return;
        }
        unsafe {
            let mut state: u32 = 0;
            GdipSaveGraphics(self.g, &mut state);
            GdipTranslateWorldTransform(self.g, cx, cy, 0);
            GdipScaleWorldTransform(self.g, scale, scale, 0);

            let mut pen: *mut GpPen = std::ptr::null_mut();
            GdipCreatePen1(color.to_gp(), 1.45, UNIT_PIXEL, &mut pen);
            GdipSetPenStartCap(pen, LINE_CAP_ROUND);
            GdipSetPenEndCap(pen, LINE_CAP_ROUND);
            GdipSetPenLineJoin(pen, LINE_JOIN_ROUND);

            match kind {
                IconKind::Download => {
                    GdipDrawLine(self.g, pen, 0.0, -5.0, 0.0, 1.5);
                    GdipDrawLine(self.g, pen, -3.2, -1.2, 0.0, 2.0);
                    GdipDrawLine(self.g, pen, 3.2, -1.2, 0.0, 2.0);
                    GdipDrawLine(self.g, pen, -5.0, 4.8, 5.0, 4.8);
                }
                IconKind::Trash => {
                    GdipDrawLine(self.g, pen, -4.5, -2.8, 4.5, -2.8);
                    GdipDrawLine(self.g, pen, -2.0, -4.8, 2.0, -4.8);
                    GdipDrawRectangle(self.g, pen, -3.2, -2.8, 6.4, 7.6);
                }
                IconKind::Gamepad => {
                    // Crisp Xbox-style controller silhouette with D-pad + 4-button ABXY diamond
                    let mut gp: *mut GpPath = std::ptr::null_mut();
                    GdipCreatePath(FILL_MODE_ALTERNATE, &mut gp);
                    GdipAddPathBezier(gp, -2.6, -4.9, -1.0, -4.7, 1.0, -4.7, 2.6, -4.9);
                    GdipAddPathBezier(gp, 2.6, -4.9, 5.0, -5.3, 6.7, -4.6, 7.6, -1.8);
                    GdipAddPathBezier(gp, 7.6, -1.8, 8.4, 0.9, 8.7, 3.6, 7.5, 4.9);
                    GdipAddPathBezier(gp, 7.5, 4.9, 6.5, 5.8, 5.1, 5.3, 4.3, 3.8);
                    GdipAddPathBezier(gp, 4.3, 3.8, 3.5, 2.2, 2.7, 1.5, 1.4, 1.5);
                    GdipAddPathBezier(gp, 1.4, 1.5, 0.5, 1.5, -0.5, 1.5, -1.4, 1.5);
                    GdipAddPathBezier(gp, -1.4, 1.5, -2.7, 1.5, -3.5, 2.2, -4.3, 3.8);
                    GdipAddPathBezier(gp, -4.3, 3.8, -5.1, 5.3, -6.5, 5.8, -7.5, 4.9);
                    GdipAddPathBezier(gp, -7.5, 4.9, -8.7, 3.6, -8.4, 0.9, -7.6, -1.8);
                    GdipAddPathBezier(gp, -7.6, -1.8, -6.7, -4.6, -5.0, -5.3, -2.6, -4.9);
                    GdipClosePathFigure(gp);
                    GdipDrawPath(self.g, pen, gp);
                    GdipDeletePath(gp);

                    let mut dpen: *mut GpPen = std::ptr::null_mut();
                    GdipCreatePen1(color.to_gp(), 1.25, UNIT_PIXEL, &mut dpen);
                    GdipSetPenStartCap(dpen, LINE_CAP_ROUND);
                    GdipSetPenEndCap(dpen, LINE_CAP_ROUND);
                    GdipDrawLine(self.g, dpen, -4.9, -1.5, -2.3, -1.5);
                    GdipDrawLine(self.g, dpen, -3.6, -2.8, -3.6, -0.2);
                    GdipDeletePen(dpen);

                    let mut br: *mut GpBrush = std::ptr::null_mut();
                    GdipCreateSolidFill(color.to_gp(), &mut br);
                    let (ax, ay, ao, ad) = (3.6f32, -1.5f32, 1.45f32, 1.2f32);
                    let ar = ad * 0.5;
                    GdipFillEllipse(self.g, br, ax - ar, ay - ao - ar, ad, ad);
                    GdipFillEllipse(self.g, br, ax - ar, ay + ao - ar, ad, ad);
                    GdipFillEllipse(self.g, br, ax - ao - ar, ay - ar, ad, ad);
                    GdipFillEllipse(self.g, br, ax + ao - ar, ay - ar, ad, ad);
                    GdipDeleteBrush(br);
                }
                IconKind::MoveCross => {
                    let arm = 5.6;
                    let tip = 2.2;
                    GdipDrawLine(self.g, pen, -arm, 0.0, arm, 0.0);
                    GdipDrawLine(self.g, pen, 0.0, -arm, 0.0, arm);
                    GdipDrawLine(self.g, pen, 0.0, -arm, -tip, -arm + tip);
                    GdipDrawLine(self.g, pen, 0.0, -arm, tip, -arm + tip);
                    GdipDrawLine(self.g, pen, 0.0, arm, -tip, arm - tip);
                    GdipDrawLine(self.g, pen, 0.0, arm, tip, arm - tip);
                    GdipDrawLine(self.g, pen, -arm, 0.0, -arm + tip, -tip);
                    GdipDrawLine(self.g, pen, -arm, 0.0, -arm + tip, tip);
                    GdipDrawLine(self.g, pen, arm, 0.0, arm - tip, -tip);
                    GdipDrawLine(self.g, pen, arm, 0.0, arm - tip, tip);
                }
                IconKind::Resize => {
                    // Crisp opposing diagonal resize arrows (↗ / ↙)
                    GdipDrawLine(self.g, pen, -4.3, 4.3, 4.3, -4.3);
                    GdipDrawLine(self.g, pen, 4.3, -4.3, 0.8, -4.3);
                    GdipDrawLine(self.g, pen, 4.3, -4.3, 4.3, -0.8);
                    GdipDrawLine(self.g, pen, -4.3, 4.3, -0.8, 4.3);
                    GdipDrawLine(self.g, pen, -4.3, 4.3, -4.3, 0.8);
                }
                IconKind::Search => {
                    GdipDrawEllipse(self.g, pen, -4.8, -4.8, 7.6, 7.6);
                    GdipDrawLine(self.g, pen, 1.6, 1.6, 4.8, 4.8);
                }
                IconKind::Warning => {
                    GdipDrawLine(self.g, pen, 0.0, -5.0, -5.2, 4.4);
                    GdipDrawLine(self.g, pen, -5.2, 4.4, 5.2, 4.4);
                    GdipDrawLine(self.g, pen, 5.2, 4.4, 0.0, -5.0);
                    GdipDrawLine(self.g, pen, 0.0, -1.7, 0.0, 1.3);
                    let mut br: *mut GpBrush = std::ptr::null_mut();
                    GdipCreateSolidFill(color.to_gp(), &mut br);
                    GdipFillEllipse(self.g, br, -0.8, 2.3, 1.6, 1.6);
                    GdipDeleteBrush(br);
                }
                IconKind::Plus => {
                    GdipDrawLine(self.g, pen, -5.0, 0.0, 5.0, 0.0);
                    GdipDrawLine(self.g, pen, 0.0, -5.0, 0.0, 5.0);
                }
                IconKind::Close => {
                    GdipDrawLine(self.g, pen, -3.8, -3.8, 3.8, 3.8);
                    GdipDrawLine(self.g, pen, 3.8, -3.8, -3.8, 3.8);
                }
                IconKind::EyeOff => {
                    let mut gp: *mut GpPath = std::ptr::null_mut();
                    GdipCreatePath(FILL_MODE_ALTERNATE, &mut gp);
                    GdipAddPathBezier(gp, -6.0, 0.0, -2.6, -4.2, 2.6, -4.2, 6.0, 0.0);
                    GdipAddPathBezier(gp, 6.0, 0.0, 2.6, 4.2, -2.6, 4.2, -6.0, 0.0);
                    GdipClosePathFigure(gp);
                    GdipDrawPath(self.g, pen, gp);
                    GdipDeletePath(gp);
                    GdipDrawEllipse(self.g, pen, -1.8, -1.8, 3.6, 3.6);
                    GdipDrawLine(self.g, pen, -5.2, 4.6, 5.2, -4.6);
                }
                IconKind::Sun(fill_pct) => {
                    let fill = (fill_pct.min(100) as f32) / 100.0;
                    let r = 3.1f32;
                    if fill > 0.01 {
                        let mut clip_state: u32 = 0;
                        GdipSaveGraphics(self.g, &mut clip_state);
                        let h = (r * 2.0) * fill;
                        GdipSetClipRect(self.g, -r, r - h, r * 2.0, h, 1 /* CombineModeIntersect */);
                        let mut br: *mut GpBrush = std::ptr::null_mut();
                        GdipCreateSolidFill(color.to_gp(), &mut br);
                        GdipFillEllipse(self.g, br, -r, -r, r * 2.0, r * 2.0);
                        GdipDeleteBrush(br);
                        GdipRestoreGraphics(self.g, clip_state);
                    }
                    GdipDrawEllipse(self.g, pen, -r, -r, r * 2.0, r * 2.0);
                    for k in 0..8 {
                        let a = (k as f32) * std::f32::consts::FRAC_PI_4;
                        let (s, c) = a.sin_cos();
                        GdipDrawLine(self.g, pen, c * 4.5, s * 4.5, c * 6.0, s * 6.0);
                    }
                }
                IconKind::Undo => {
                    // Top horizontal shaft + curved right U-bend + bottom return tail
                    GdipDrawLine(self.g, pen, -4.5, -1.8, 1.4, -1.8);
                    let mut path: *mut GpPath = std::ptr::null_mut();
                    GdipCreatePath(FILL_MODE_ALTERNATE, &mut path);
                    GdipAddPathArc(path, -1.7, -1.8, 6.2, 6.2, -90.0, 180.0);
                    GdipDrawPath(self.g, pen, path);
                    GdipDeletePath(path);
                    GdipDrawLine(self.g, pen, 1.4, 4.4, -2.6, 4.4);
                    // Left-pointing arrowhead at (-4.5, -1.8)
                    GdipDrawLine(self.g, pen, -4.5, -1.8, -2.0, -4.2);
                    GdipDrawLine(self.g, pen, -4.5, -1.8, -2.0, 0.6);
                }
                IconKind::Gear => {
                    // Crisp 8-tooth gear matching the Gamepad/Sun/Undo vector stroke style
                    GdipDrawEllipse(self.g, pen, -2.0, -2.0, 4.0, 4.0);
                    GdipDrawEllipse(self.g, pen, -4.2, -4.2, 8.4, 8.4);
                    for k in 0..8 {
                        let a = (k as f32) * std::f32::consts::FRAC_PI_4;
                        let (s, c) = a.sin_cos();
                        GdipDrawLine(self.g, pen, c * 4.2, s * 4.2, c * 5.7, s * 5.7);
                    }
                }
                IconKind::Back => {
                    GdipDrawLine(self.g, pen, -4.5, 0.0, 4.5, 0.0);
                    GdipDrawLine(self.g, pen, -4.5, 0.0, -0.8, -3.7);
                    GdipDrawLine(self.g, pen, -4.5, 0.0, -0.8, 3.7);
                }
                IconKind::Sort => {
                    // Up arrow (left)
                    GdipDrawLine(self.g, pen, -2.5, 4.2, -2.5, -4.2);
                    GdipDrawLine(self.g, pen, -2.5, -4.2, -4.8, -1.8);
                    GdipDrawLine(self.g, pen, -2.5, -4.2, -0.2, -1.8);
                    // Down arrow (right)
                    GdipDrawLine(self.g, pen, 2.5, -4.2, 2.5, 4.2);
                    GdipDrawLine(self.g, pen, 2.5, 4.2, 0.2, 1.8);
                    GdipDrawLine(self.g, pen, 2.5, 4.2, 4.8, 1.8);
                }
                IconKind::Keyboard => {
                    // Rounded keyboard outline matching Gamepad stroke style
                    let (l, t, w, h, rad) = (-5.5f32, -3.5f32, 11.0f32, 7.0f32, 1.3f32);
                    let d = rad * 2.0;
                    let mut gp: *mut GpPath = std::ptr::null_mut();
                    GdipCreatePath(FILL_MODE_ALTERNATE, &mut gp);
                    GdipAddPathArc(gp, l, t, d, d, 180.0, 90.0);
                    GdipAddPathArc(gp, l + w - d, t, d, d, 270.0, 90.0);
                    GdipAddPathArc(gp, l + w - d, t + h - d, d, d, 0.0, 90.0);
                    GdipAddPathArc(gp, l, t + h - d, d, d, 90.0, 90.0);
                    GdipClosePathFigure(gp);
                    GdipDrawPath(self.g, pen, gp);
                    GdipDeletePath(gp);
                    // Top keycap ticks + bottom spacebar
                    GdipDrawLine(self.g, pen, -3.5, -1.2, -2.5, -1.2);
                    GdipDrawLine(self.g, pen, -0.5, -1.2, 0.5, -1.2);
                    GdipDrawLine(self.g, pen, 2.5, -1.2, 3.5, -1.2);
                    GdipDrawLine(self.g, pen, -2.6, 1.3, 2.6, 1.3);
                }
                IconKind::ShapeCircle => {
                    // Hollow radial circle + crisp center dot
                    GdipDrawEllipse(self.g, pen, -4.6, -4.6, 9.2, 9.2);
                    let mut br: *mut GpBrush = std::ptr::null_mut();
                    GdipCreateSolidFill(color.to_gp(), &mut br);
                    GdipFillEllipse(self.g, br, -0.9, -0.9, 1.8, 1.8);
                    GdipDeleteBrush(br);
                }
                IconKind::ShapeCross => {
                    // Rounded square frame + centered axial '+' cross
                    let (l, t, w, h, rad) = (-4.6f32, -4.6f32, 9.2f32, 9.2f32, 1.4f32);
                    let d = rad * 2.0;
                    let mut gp: *mut GpPath = std::ptr::null_mut();
                    GdipCreatePath(FILL_MODE_ALTERNATE, &mut gp);
                    GdipAddPathArc(gp, l, t, d, d, 180.0, 90.0);
                    GdipAddPathArc(gp, l + w - d, t, d, d, 270.0, 90.0);
                    GdipAddPathArc(gp, l + w - d, t + h - d, d, d, 0.0, 90.0);
                    GdipAddPathArc(gp, l, t + h - d, d, d, 90.0, 90.0);
                    GdipClosePathFigure(gp);
                    GdipDrawPath(self.g, pen, gp);
                    GdipDeletePath(gp);
                    GdipDrawLine(self.g, pen, -2.5, 0.0, 2.5, 0.0);
                    GdipDrawLine(self.g, pen, 0.0, -2.5, 0.0, 2.5);
                }
                IconKind::None => {}
            }

            GdipDeletePen(pen);
            GdipRestoreGraphics(self.g, state);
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
        if text.is_empty() {
            return;
        }
        GDIP_CACHE.with(|cell| {
            let mut cache = cell.borrow_mut();
            unsafe {
                let font = cache.get_font(pt_size, bold);
                let fmt = cache.get_format(align, ellipsis);
                if font.is_null() || fmt.is_null() {
                    return;
                }
                let mut br: *mut GpBrush = std::ptr::null_mut();
                GdipCreateSolidFill(color.to_gp(), &mut br);

                let wtext = to_wide(text);
                let len = (wtext.len() - 1) as i32;
                GdipDrawString(self.g, wtext.as_ptr(), len, font, &r, fmt, br);

                GdipDeleteBrush(br);
            }
        });
    }

    pub fn measure_text_width(&self, text: &str, pt_size: f32, bold: bool) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        GDIP_CACHE.with(|cell| {
            let mut cache = cell.borrow_mut();
            unsafe {
                let font = cache.get_font(pt_size, bold);
                let fmt = cache.get_measure_format();
                if font.is_null() || fmt.is_null() {
                    return 0.0;
                }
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
                bb.w
            }
        })
    }

    pub fn draw_button(
        &self,
        r: RectF,
        radius: f32,
        text: &str,
        icon: IconKind,
        bg: Rgb,
        border: Option<Rgb>,
        fg: Rgb,
        pt_size: f32,
        bold: bool,
        scale: f32,
    ) {
        let inset = RectF::new(r.x + 1.0, r.y + 1.0, r.w - 2.0, r.h - 2.0);
        for (spread, dy, alpha) in [
            (2.5f32 * scale, 3.2f32 * scale, 13u8),
            (1.6f32 * scale, 2.3f32 * scale, 28u8),
            (0.8f32 * scale, 1.5f32 * scale, 52u8),
            (0.0f32, 1.0f32 * scale, 78u8),
        ] {
            self.fill_round_rect(
                RectF::new(
                    inset.x - spread,
                    inset.y + dy - spread * 0.35,
                    inset.w + spread * 2.0,
                    inset.h + spread * 1.15,
                ),
                radius + spread * 0.6,
                Rgb::rgb(0, 0, 0).with_alpha(alpha),
            );
        }
        self.fill_round_rect(inset, radius, bg);
        if let Some(bc) = border {
            self.draw_round_rect(inset, radius, bc, 1.0);
        }
        if icon == IconKind::None {
            self.draw_text(text, inset, pt_size, bold, fg, HAlign::Center, false);
            return;
        }
        let icon_sz = 13.0 * scale;
        let gap = 5.5 * scale;
        let tw = if text.is_empty() {
            0.0
        } else {
            self.measure_text_width(text, pt_size, bold)
        };
        let total = if text.is_empty() {
            icon_sz
        } else {
            icon_sz + gap + tw
        };
        let start_x = (r.x + (r.w - total) / 2.0).max(r.x + 6.0 * scale);
        let cy = r.y + r.h / 2.0;
        self.draw_icon(icon, start_x + icon_sz / 2.0, cy, scale, fg);
        if !text.is_empty() {
            let max_tw = (r.x + r.w - (start_x + icon_sz + gap) - 5.0 * scale).max(8.0);
            self.draw_text(
                text,
                RectF::new(start_x + icon_sz + gap, r.y + 1.0, max_tw, r.h - 2.0),
                pt_size,
                bold,
                fg,
                HAlign::Left,
                true,
            );
        }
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

    pub fn draw_slider(
        &self,
        r: RectF,
        value: f64,
        max_val: f64,
        focused: bool,
        hovered: bool,
        dragging: bool,
        disabled: bool,
    ) {
        let cy = r.y + r.h / 2.0;
        let s = (r.h / 24.0).max(0.6);
        let track_h = (r.h * 0.14).max(2.5);
        let pad = 8.0 * s;
        let left = r.x + pad;
        let right = (r.x + r.w - pad).max(left + 10.0);
        let w = right - left;
        if disabled {
            self.fill_round_rect(
                RectF::new(left, cy - track_h / 2.0, w, track_h),
                track_h / 2.0,
                Rgb::rgb(34, 38, 48),
            );
            let dr = 4.5 * s;
            self.fill_ellipse(left, cy, dr, dr, Rgb::rgb(78, 84, 98));
            return;
        }
        let frac = (value / max_val.max(0.0001)).clamp(0.0, 1.0) as f32;
        let tx = left + frac * w;

        self.fill_round_rect(
            RectF::new(left, cy - track_h / 2.0, w, track_h),
            track_h / 2.0,
            theme::TRACK_BG,
        );
        if tx - left > 1.0 {
            self.fill_round_rect(
                RectF::new(left, cy - track_h / 2.0, tx - left, track_h),
                track_h / 2.0,
                theme::ACCENT,
            );
        }
        let rad = (if dragging {
            7.0
        } else if hovered || focused {
            6.5
        } else {
            5.5
        }) * s;
        let x = tx.clamp(left, right);
        if focused || dragging {
            let gr = rad + 3.5 * s;
            self.fill_ellipse(x, cy, gr, gr, theme::ACCENT.with_alpha(65));
        }
        self.fill_ellipse(x, cy, rad, rad, theme::SLIDER_THUMB);
        if dragging || hovered || focused {
            self.draw_ellipse(x, cy, rad, rad, theme::ACCENT, (1.5 * s).max(1.0));
        }
    }

    pub fn draw_progress_bar(&self, r: RectF, frac: f32) {
        let radius = (r.h * 0.5).max(2.0);
        self.fill_round_rect(r, radius, theme::TRACK_BG);
        let fill_w = (r.w * frac.clamp(0.0, 1.0)).max(0.0);
        if fill_w >= 2.0 {
            self.fill_round_rect(
                RectF::new(r.x, r.y, fill_w.max(r.h).min(r.w), r.h),
                radius,
                theme::ACCENT,
            );
        }
    }

    /// Draws bold badge text centered mathematically inside `r` by converting the glyphs
    /// to a cached vector path, measuring exact ink bounds, and filling at the exact geometric center.
    /// Avoids GDI+ ClearType grid-fitting shifts, font side-bearings, and descender padding.
    pub fn draw_badge_text(&self, text: &str, r: RectF, pt_size: f32, color: Rgb) {
        if text.is_empty() {
            return;
        }
        GDIP_CACHE.with(|cell| {
            let mut cache = cell.borrow_mut();
            unsafe {
                let mut dpi_y = 96.0f32;
                if GdipGetDpiY(self.g, &mut dpi_y) != 0 || dpi_y <= 0.0 {
                    dpi_y = 96.0;
                }
                let em_px = pt_size * dpi_y / 72.0;
                let Some((path, bounds)) = cache.get_badge_path(text, em_px) else {
                    return;
                };
                let dx = (r.x + r.w * 0.5) - (bounds.x + bounds.w * 0.5);
                let dy = (r.y + r.h * 0.5) - (bounds.y + bounds.h * 0.5);
                let mut br: *mut GpBrush = std::ptr::null_mut();
                if GdipCreateSolidFill(color.to_gp(), &mut br) == 0 && !br.is_null() {
                    let mut state: u32 = 0;
                    GdipSaveGraphics(self.g, &mut state);
                    GdipTranslateWorldTransform(self.g, dx, dy, 0);
                    GdipFillPath(self.g, br, path);
                    GdipRestoreGraphics(self.g, state);
                    GdipDeleteBrush(br);
                }
            }
        });
    }

    pub fn measure_prompt_glyph(&self, g: &PromptGlyph, scale: f32, text_pt: f32) -> f32 {
        match g {
            PromptGlyph::DpadVert
            | PromptGlyph::DpadHoriz
            | PromptGlyph::DpadDown
            | PromptGlyph::DpadAll => (17.0 * scale).round(),
            PromptGlyph::FaceA(_)
            | PromptGlyph::FaceB(_)
            | PromptGlyph::FaceX(_)
            | PromptGlyph::FaceY(_) => (18.0 * scale).round(),
            PromptGlyph::BumperLeft(_) | PromptGlyph::BumperRight(_) => (25.0 * scale).round(),
            PromptGlyph::TriggerLeft(_) | PromptGlyph::TriggerRight(_) => (24.0 * scale).round(),
            PromptGlyph::Pill(txt) => {
                let tw = self.measure_text_width(txt, text_pt * 0.88, true);
                (tw + 11.0 * scale).max(20.0 * scale).round()
            }
        }
    }

    /// Draws a compact, monochrome dark-slate controller prompt badge centered vertically at `cy`
    /// starting at `x`, and returns the width drawn.
    pub fn draw_prompt_glyph(&self, g: &PromptGlyph, x: f32, cy: f32, scale: f32, text_pt: f32) -> f32 {
        let w = self.measure_prompt_glyph(g, scale, text_pt);
        let fill = theme::PRIMARY_BTN_BG;
        let rim = theme::PRIMARY_BTN_BORDER;
        let fg = theme::PRIMARY_BTN_FG;

        match g {
            PromptGlyph::DpadVert
            | PromptGlyph::DpadHoriz
            | PromptGlyph::DpadDown
            | PromptGlyph::DpadAll => {
                let sz = w;
                let arm_w = (5.5 * scale).round().max(4.0);
                let arm_len = (5.5 * scale).round().max(4.0);
                let rad = (1.4 * scale).max(1.0);
                let base_fill = Rgb::rgb(52, 58, 72);
                let base_bd = Rgb::rgb(76, 83, 100);
                let lit = theme::TEXT;

                let vert = RectF::new(x + (sz - arm_w) * 0.5, cy - sz * 0.5, arm_w, sz);
                let horiz = RectF::new(x, cy - arm_w * 0.5, sz, arm_w);
                self.fill_round_rect(vert, rad, base_fill);
                self.fill_round_rect(horiz, rad, base_fill);
                self.draw_round_rect(vert, rad, base_bd, 0.9);
                self.draw_round_rect(horiz, rad, base_bd, 0.9);
                self.fill_rect(
                    RectF::new(vert.x + 0.8, horiz.y + 0.8, vert.w - 1.6, horiz.h - 1.6),
                    base_fill,
                );

                let (up, dn, lt, rt) = match g {
                    PromptGlyph::DpadVert => (true, true, false, false),
                    PromptGlyph::DpadHoriz => (false, false, true, true),
                    PromptGlyph::DpadDown => (false, true, false, false),
                    PromptGlyph::DpadAll => (true, true, true, true),
                    _ => (false, false, false, false),
                };
                if up {
                    self.fill_round_rect(RectF::new(vert.x, vert.y, vert.w, arm_len), rad, lit);
                }
                if dn {
                    self.fill_round_rect(
                        RectF::new(vert.x, vert.y + vert.h - arm_len, vert.w, arm_len),
                        rad,
                        lit,
                    );
                }
                if lt {
                    self.fill_round_rect(RectF::new(horiz.x, horiz.y, arm_len, horiz.h), rad, lit);
                }
                if rt {
                    self.fill_round_rect(
                        RectF::new(horiz.x + horiz.w - arm_len, horiz.y, arm_len, horiz.h),
                        rad,
                        lit,
                    );
                }
            }
            PromptGlyph::FaceA(style)
            | PromptGlyph::FaceB(style)
            | PromptGlyph::FaceX(style)
            | PromptGlyph::FaceY(style) => {
                let is_ps = !matches!(style, crate::bindings::PadStyle::Xbox);
                let sz = w;
                let r = sz * 0.5;
                let cx = x + r;
                self.fill_ellipse(cx, cy, r - 0.5, r - 0.5, fill);
                self.draw_ellipse(cx, cy, r - 0.5, r - 0.5, rim, (1.1 * scale).max(1.0));
                if is_ps {
                    let lw = (1.3 * scale).max(1.05);
                    match g {
                        PromptGlyph::FaceA(_) => {
                            let a = 3.2 * scale;
                            self.draw_line(cx - a, cy - a, cx + a, cy + a, fg, lw);
                            self.draw_line(cx + a, cy - a, cx - a, cy + a, fg, lw);
                        }
                        PromptGlyph::FaceB(_) => {
                            let rr = 3.6 * scale;
                            self.draw_ellipse(cx, cy, rr, rr, fg, lw);
                        }
                        PromptGlyph::FaceX(_) => {
                            let a = 3.2 * scale;
                            self.draw_round_rect(
                                RectF::new(cx - a, cy - a, a * 2.0, a * 2.0),
                                0.7 * scale,
                                fg,
                                lw,
                            );
                        }
                        _ => {
                            let tri_r = 4.05 * scale;
                            let pts = [
                                PointF { x: cx, y: cy - tri_r },
                                PointF {
                                    x: cx - tri_r * 0.8660254,
                                    y: cy + tri_r * 0.5,
                                },
                                PointF {
                                    x: cx + tri_r * 0.8660254,
                                    y: cy + tri_r * 0.5,
                                },
                            ];
                            unsafe {
                                let mut gp: *mut GpPath = std::ptr::null_mut();
                                if GdipCreatePath(FILL_MODE_ALTERNATE, &mut gp) == 0
                                    && !gp.is_null()
                                {
                                    GdipAddPathPolygon(gp, pts.as_ptr(), 3);
                                    GdipClosePathFigure(gp);
                                    let mut pen: *mut GpPen = std::ptr::null_mut();
                                    if GdipCreatePen1(fg.to_gp(), lw, UNIT_PIXEL, &mut pen) == 0
                                        && !pen.is_null()
                                    {
                                        GdipSetPenLineJoin(pen, LINE_JOIN_ROUND);
                                        GdipDrawPath(self.g, pen, gp);
                                        GdipDeletePen(pen);
                                    }
                                    GdipDeletePath(gp);
                                }
                            }
                        }
                    }
                } else {
                    let lbl = match g {
                        PromptGlyph::FaceA(_) => "A",
                        PromptGlyph::FaceB(_) => "B",
                        PromptGlyph::FaceX(_) => "X",
                        _ => "Y",
                    };
                    self.draw_badge_text(
                        lbl,
                        RectF::new(x, cy - r, sz, sz),
                        text_pt * 0.92,
                        fg,
                    );
                }
            }
            PromptGlyph::BumperLeft(style) | PromptGlyph::BumperRight(style) => {
                let is_left = matches!(g, PromptGlyph::BumperLeft(_));
                let is_ps = !matches!(style, crate::bindings::PadStyle::Xbox);
                let h = (16.0 * scale).round();
                let top = cy - h * 0.5;
                let r_outer = (8.0 * scale).min(h * 0.5);
                let r_inner = (3.0 * scale).max(2.0);
                let r_bot = (2.8 * scale).max(2.0);
                let (tl, tr) = if is_left {
                    (r_outer, r_inner)
                } else {
                    (r_inner, r_outer)
                };
                self.draw_custom_round_rect(
                    RectF::new(x, top, w, h),
                    tl,
                    tr,
                    r_bot,
                    r_bot,
                    fill,
                    rim,
                );
                let lbl = match (is_left, is_ps) {
                    (true, true) => "L1",
                    (false, true) => "R1",
                    (true, false) => "LB",
                    (false, false) => "RB",
                };
                let nudge = if is_left { 0.4 * scale } else { -0.4 * scale };
                self.draw_badge_text(
                    lbl,
                    RectF::new(x + nudge, top, w, h),
                    text_pt * 0.84,
                    fg,
                );
            }
            PromptGlyph::TriggerLeft(style) | PromptGlyph::TriggerRight(style) => {
                let is_left = matches!(g, PromptGlyph::TriggerLeft(_));
                let is_ps = !matches!(style, crate::bindings::PadStyle::Xbox);
                let h = (17.0 * scale).round();
                let top = cy - h * 0.5;
                let slant = 2.6 * scale;
                let r_sm = 2.8 * scale;
                let r_lg = 5.0 * scale;
                unsafe {
                    let mut gp: *mut GpPath = std::ptr::null_mut();
                    GdipCreatePath(FILL_MODE_ALTERNATE, &mut gp);
                    if is_left {
                        GdipAddPathArc(gp, x + slant, top, r_lg * 2.0, r_lg * 2.0, 180.0, 90.0);
                        GdipAddPathArc(gp, x + w - r_sm * 2.0, top, r_sm * 2.0, r_sm * 2.0, 270.0, 90.0);
                        GdipAddPathArc(gp, x + w - r_sm * 2.0, top + h - r_sm * 2.0, r_sm * 2.0, r_sm * 2.0, 0.0, 90.0);
                        GdipAddPathArc(gp, x, top + h - r_sm * 2.0, r_sm * 2.0, r_sm * 2.0, 90.0, 90.0);
                    } else {
                        GdipAddPathArc(gp, x, top, r_sm * 2.0, r_sm * 2.0, 180.0, 90.0);
                        GdipAddPathArc(gp, x + w - slant - r_lg * 2.0, top, r_lg * 2.0, r_lg * 2.0, 270.0, 90.0);
                        GdipAddPathArc(gp, x + w - r_sm * 2.0, top + h - r_sm * 2.0, r_sm * 2.0, r_sm * 2.0, 0.0, 90.0);
                        GdipAddPathArc(gp, x, top + h - r_sm * 2.0, r_sm * 2.0, r_sm * 2.0, 90.0, 90.0);
                    }
                    GdipClosePathFigure(gp);
                    let mut br: *mut GpBrush = std::ptr::null_mut();
                    GdipCreateSolidFill(Rgb::rgb(34, 38, 48).to_gp(), &mut br);
                    GdipFillPath(self.g, br, gp);
                    GdipDeleteBrush(br);
                    let mut pen: *mut GpPen = std::ptr::null_mut();
                    GdipCreatePen1(rim.to_gp(), 1.0, UNIT_PIXEL, &mut pen);
                    GdipDrawPath(self.g, pen, gp);
                    GdipDeletePen(pen);
                    GdipDeletePath(gp);
                }
                let lbl = match (is_left, is_ps) {
                    (true, true) => "L2",
                    (false, true) => "R2",
                    (true, false) => "LT",
                    (false, false) => "RT",
                };
                let nudge = if is_left { slant * 0.25 } else { -slant * 0.25 };
                self.draw_badge_text(
                    lbl,
                    RectF::new(x + nudge, top, w, h),
                    text_pt * 0.84,
                    fg,
                );
            }
            PromptGlyph::Pill(txt) => {
                let h = (17.0 * scale).round();
                let top = cy - h * 0.5;
                let r = RectF::new(x, top, w, h);
                self.fill_round_rect(r, 4.2 * scale, theme::ELEVATED);
                self.draw_round_rect(r, 4.2 * scale, rim, 1.0);
                self.draw_badge_text(
                    txt,
                    r,
                    text_pt * 0.84,
                    fg,
                );
            }
        }
        w
    }

    fn draw_custom_round_rect(
        &self,
        r: RectF,
        tl: f32,
        tr: f32,
        br_rad: f32,
        bl: f32,
        fill: Rgb,
        border: Rgb,
    ) {
        unsafe {
            let mut gp: *mut GpPath = std::ptr::null_mut();
            GdipCreatePath(FILL_MODE_ALTERNATE, &mut gp);
            let dtl = (tl * 2.0).min(r.w).min(r.h).max(1.0);
            let dtr = (tr * 2.0).min(r.w).min(r.h).max(1.0);
            let dbr = (br_rad * 2.0).min(r.w).min(r.h).max(1.0);
            let dbl = (bl * 2.0).min(r.w).min(r.h).max(1.0);
            GdipAddPathArc(gp, r.x, r.y, dtl, dtl, 180.0, 90.0);
            GdipAddPathArc(gp, r.x + r.w - dtr, r.y, dtr, dtr, 270.0, 90.0);
            GdipAddPathArc(gp, r.x + r.w - dbr, r.y + r.h - dbr, dbr, dbr, 0.0, 90.0);
            GdipAddPathArc(gp, r.x, r.y + r.h - dbl, dbl, dbl, 90.0, 90.0);
            GdipClosePathFigure(gp);
            let mut br: *mut GpBrush = std::ptr::null_mut();
            GdipCreateSolidFill(fill.to_gp(), &mut br);
            GdipFillPath(self.g, br, gp);
            GdipDeleteBrush(br);
            let mut pen: *mut GpPen = std::ptr::null_mut();
            GdipCreatePen1(border.to_gp(), 1.0, UNIT_PIXEL, &mut pen);
            GdipDrawPath(self.g, pen, gp);
            GdipDeletePen(pen);
            GdipDeletePath(gp);
        }
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cached_canvas_reuses_resizes_and_clears_cleanly() {
        let _gp = GdiplusGuard::init();
        unsafe {
            let screen = windows_sys::Win32::Graphics::Gdi::GetDC(std::ptr::null_mut());
            assert!(!screen.is_null());
            let mut slot: Option<Canvas> = None;
            let (p1, w1, h1) = {
                let c = Canvas::ensure_cached(&mut slot, screen, 120, 80).unwrap();
                c.draw_text(
                    "Test 123",
                    RectF::new(0.0, 0.0, 100.0, 24.0),
                    9.0,
                    false,
                    theme::TEXT,
                    HAlign::Left,
                    true,
                );
                let _ = c.measure_text_width("Test 123", 9.0, false);
                (c.bits as usize, c.width, c.height)
            };
            assert_eq!((w1, h1), (120, 80));

            let p2 = {
                let c = Canvas::ensure_cached(&mut slot, screen, 120, 80).unwrap();
                c.bits as usize
            };
            assert_eq!(p1, p2); // Reused exact same DIB buffer!

            let (w3, h3) = {
                let c = Canvas::ensure_cached(&mut slot, screen, 160, 96).unwrap();
                (c.width, c.height)
            };
            assert_eq!((w3, h3), (160, 96));

            drop(slot);
            windows_sys::Win32::Graphics::Gdi::ReleaseDC(std::ptr::null_mut(), screen);
        }
        // Verify font & badge path caches stay strictly capped at <= 64 entries and clear cleanly.
        GDIP_CACHE.with(|cell| {
            let mut cache = cell.borrow_mut();
            for i in 0..80 {
                let pt = 6.0 + (i as f32) * 0.25;
                let _ = unsafe { cache.get_font(pt, false) };
                let _ = unsafe { cache.get_badge_path("A", 8.0 + (i as f32) * 0.25) };
            }
            let count = cache.fonts.as_ref().map_or(0, |m| m.len());
            assert!(count <= 64, "font cache exceeded cap: {count}");
            let bcount = cache.badge_paths.as_ref().map_or(0, |m| m.len());
            assert!(bcount <= 64, "badge_paths cache exceeded cap: {bcount}");
        });
        clear_gdip_cache();
        GDIP_CACHE.with(|cell| {
            let cache = cell.borrow();
            assert!(cache.badge_paths.is_none(), "badge_paths not cleared");
        });
    }

    #[test]
    fn prompt_glyphs_are_centered_across_styles_and_scales() {
        let _gp = GdiplusGuard::init();
        let glyphs: [(&str, PromptGlyph, f32, f32, bool, f32); 17] = [
            ("Xbox A", PromptGlyph::FaceA(crate::bindings::PadStyle::Xbox), 0.5, 0.5, false, 0.0),
            ("Xbox B", PromptGlyph::FaceB(crate::bindings::PadStyle::Xbox), 0.5, 0.5, false, 0.0),
            ("Xbox X", PromptGlyph::FaceX(crate::bindings::PadStyle::Xbox), 0.5, 0.5, false, 0.0),
            ("Xbox Y", PromptGlyph::FaceY(crate::bindings::PadStyle::Xbox), 0.5, 0.5, false, 0.0),
            ("PS5 Cross", PromptGlyph::FaceA(crate::bindings::PadStyle::PlayStation5), 0.5, 0.5, false, 0.0),
            ("PS5 Circle", PromptGlyph::FaceB(crate::bindings::PadStyle::PlayStation5), 0.5, 0.5, false, 0.0),
            ("PS5 Square", PromptGlyph::FaceX(crate::bindings::PadStyle::PlayStation5), 0.5, 0.5, false, 0.0),
            ("PS5 Triangle", PromptGlyph::FaceY(crate::bindings::PadStyle::PlayStation5), 0.5, 0.6, true, 0.0),
            ("Xbox LB", PromptGlyph::BumperLeft(crate::bindings::PadStyle::Xbox), 0.75, 0.5, false, 0.4),
            ("Xbox RB", PromptGlyph::BumperRight(crate::bindings::PadStyle::Xbox), 0.75, 0.5, false, -0.4),
            ("PS5 L1", PromptGlyph::BumperLeft(crate::bindings::PadStyle::PlayStation5), 0.75, 0.5, false, 0.4),
            ("PS5 R1", PromptGlyph::BumperRight(crate::bindings::PadStyle::PlayStation5), 0.75, 0.5, false, -0.4),
            ("Xbox LT", PromptGlyph::TriggerLeft(crate::bindings::PadStyle::Xbox), 0.75, 0.5, false, 2.6 * 0.25),
            ("Xbox RT", PromptGlyph::TriggerRight(crate::bindings::PadStyle::Xbox), 0.75, 0.5, false, -2.6 * 0.25),
            ("PS5 L2", PromptGlyph::TriggerLeft(crate::bindings::PadStyle::PlayStation5), 0.75, 0.5, false, 2.6 * 0.25),
            ("PS5 R2", PromptGlyph::TriggerRight(crate::bindings::PadStyle::PlayStation5), 0.75, 0.5, false, -2.6 * 0.25),
            ("Pill Tab", PromptGlyph::Pill("Tab".to_string()), 0.5, 0.5, false, 0.0),
        ];

        unsafe {
            let screen = windows_sys::Win32::Graphics::Gdi::GetDC(std::ptr::null_mut());
            assert!(!screen.is_null());
            let mut slot: Option<Canvas> = None;

            for (scale, text_pt) in [(1.10f32, 8.8f32), (1.375f32, 11.0f32), (1.65f32, 13.2f32)] {
                let cw = 120i32;
                let ch = 80i32;
                let c = Canvas::ensure_cached(&mut slot, screen, cw, ch).unwrap();
                for (name, g, tol_x, tol_y, use_centroid, shift_mul) in &glyphs {
                    c.clear(theme::SURFACE);
                    let gw = c.measure_prompt_glyph(g, scale, text_pt);
                    let x0 = ((cw as f32 - gw) * 0.5).floor();
                    let cy = (ch as f32 * 0.5).round();
                    let drawn_w = c.draw_prompt_glyph(g, x0, cy, scale, text_pt);
                    assert!((drawn_w - gw).abs() < 0.01);

                    let pixels = std::slice::from_raw_parts(c.bits, (cw * ch * 4) as usize);
                    let lum_at = |px: i32, py: i32| -> f32 {
                        let i = ((py * cw + px) * 4) as usize;
                        0.114 * pixels[i] as f32
                            + 0.587 * pixels[i + 1] as f32
                            + 0.299 * pixels[i + 2] as f32
                    };

                    // Measure outer badge rim bounding box.
                    let (mut rmin_x, mut rmax_x, mut rmin_y, mut rmax_y) = (cw, -1, ch, -1);
                    for py in 0..ch {
                        for px in 0..cw {
                            if lum_at(px, py) > 52.0 {
                                rmin_x = rmin_x.min(px);
                                rmax_x = rmax_x.max(px);
                                rmin_y = rmin_y.min(py);
                                rmax_y = rmax_y.max(py);
                            }
                        }
                    }
                    assert!(rmax_x > rmin_x && rmax_y > rmin_y, "{name} @ {scale} rim not found");
                    let rcx = (rmin_x + rmax_x) as f32 * 0.5 + *shift_mul * scale;
                    let rcy = (rmin_y + rmax_y) as f32 * 0.5;

                    // Measure inner bright glyph pixels (strictly inside the badge rim).
                    let inset = (2.5 * scale).ceil() as i32;
                    let (mut gmin_x, mut gmax_x, mut gmin_y, mut gmax_y) = (cw, -1, ch, -1);
                    let (mut sum_w, mut sum_x, mut sum_y) = (0.0f32, 0.0f32, 0.0f32);
                    for py in (rmin_y + inset)..=(rmax_y - inset) {
                        for px in (rmin_x + inset)..=(rmax_x - inset) {
                            let l = lum_at(px, py);
                            if l > 110.0 {
                                gmin_x = gmin_x.min(px);
                                gmax_x = gmax_x.max(px);
                                gmin_y = gmin_y.min(py);
                                gmax_y = gmax_y.max(py);
                                let wt = l - 50.0;
                                sum_w += wt;
                                sum_x += wt * px as f32;
                                sum_y += wt * py as f32;
                            }
                        }
                    }
                    assert!(gmax_x >= gmin_x && gmax_y >= gmin_y, "{name} @ {scale} glyph not found");
                    let (gcx, gcy) = if *use_centroid {
                        (sum_x / sum_w, sum_y / sum_w)
                    } else {
                        ((gmin_x + gmax_x) as f32 * 0.5, (gmin_y + gmax_y) as f32 * 0.5)
                    };
                    let dx = gcx - rcx;
                    let dy = gcy - rcy;
                    assert!(
                        dx.abs() <= *tol_x && dy.abs() <= *tol_y,
                        "{name} @ scale={scale}: off-center dx={dx:.2} dy={dy:.2} (tol {tol_x},{tol_y}) rim=({rmin_x}..{rmax_x},{rmin_y}..{rmax_y}) glyph=({gmin_x}..{gmax_x},{gmin_y}..{gmax_y})"
                    );
                }
            }

            drop(slot);
            windows_sys::Win32::Graphics::Gdi::ReleaseDC(std::ptr::null_mut(), screen);
        }
        clear_gdip_cache();
    }
}
