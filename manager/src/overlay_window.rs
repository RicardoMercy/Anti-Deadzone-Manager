use crate::bindings::{ControllerBindings, PadAction, PadStyle, pad_mask};
use crate::core::{data_dir, AntiDeadzoneSettings, GameEntry};
use crate::gfx::{theme, Canvas, HAlign, IconKind, PromptGlyph, RectF, Rgb};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use windows_sys::Win32::Graphics::Dwm::{DwmFlush, DwmSetWindowAttribute};
use windows_sys::Win32::Graphics::Gdi::{
    BitBlt, CreateFontW, CreateSolidBrush, DeleteObject, GdiFlush, GetDC, GetMonitorInfoW,
    MonitorFromPoint, MonitorFromWindow, ReleaseDC, ValidateRect, MONITORINFO,
    MONITOR_DEFAULTTONEAREST, SRCCOPY,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetSystemMetrics, GetWindowLongPtrW, GetWindowRect, SendMessageW,
    SetLayeredWindowAttributes, SetWindowLongPtrW, SetWindowPos, ShowWindow, GWL_EXSTYLE,
    HWND_TOPMOST, LWA_ALPHA, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
    SM_YVIRTUALSCREEN, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
    SW_HIDE, SW_SHOW, WM_SETFONT,
};
use windows_sys::Win32::Foundation::{HWND, POINT, RECT};

const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
const DWMWA_BORDER_COLOR: u32 = 34;
const DWMWCP_ROUND: i32 = 2;

const SLIDE_OFFSET: i32 = 18;
const TARGET_ALPHA: f64 = 1.0;
const OVERLAY_BASE_SCALE: f32 = 1.10;
const OVERLAY_BASE_W: i32 = 736;
const OVERLAY_BASE_H: i32 = 186;

#[derive(Clone, Debug, PartialEq)]
struct FooterItem {
    glyphs: Vec<PromptGlyph>,
    sep: &'static str,
    label: &'static str,
    label_color: Rgb,
}

impl FooterItem {
    fn new(glyphs: Vec<PromptGlyph>, label: &'static str, label_color: Rgb) -> Self {
        Self {
            glyphs,
            sep: "",
            label,
            label_color,
        }
    }

    fn with_slash(glyphs: Vec<PromptGlyph>, label: &'static str, label_color: Rgb) -> Self {
        Self {
            glyphs,
            sep: "/",
            label,
            label_color,
        }
    }
}

fn action_glyph(bindings: &ControllerBindings, action: PadAction, style: PadStyle) -> Option<PromptGlyph> {
    if action == PadAction::ToggleOverlay {
        if bindings.double_tap_down_toggle {
            return Some(PromptGlyph::Pill("D-Down ×2".to_string()));
        }
        let mask = bindings.toggle_overlay;
        if mask != 0 {
            return Some(mask_to_glyph(mask, style));
        }
        let k = bindings.format_toggle_key();
        if k != "Unbound" {
            return Some(PromptGlyph::Pill(k));
        }
        return None;
    }
    let mask = bindings.get(action);
    if mask != 0 {
        return Some(mask_to_glyph(mask, style));
    }
    let ch = bindings.get_key_chord_small(action);
    if !ch.is_empty() {
        return Some(PromptGlyph::Pill(ControllerBindings::format_key_chord(ch.as_slice())));
    }
    None
}

fn mask_to_glyph(mask: u32, style: PadStyle) -> PromptGlyph {
    match mask {
        pad_mask::BTN_A => PromptGlyph::FaceA(style),
        pad_mask::BTN_B => PromptGlyph::FaceB(style),
        pad_mask::BTN_X => PromptGlyph::FaceX(style),
        pad_mask::BTN_Y => PromptGlyph::FaceY(style),
        pad_mask::LEFT_SHOULDER => PromptGlyph::BumperLeft(style),
        pad_mask::RIGHT_SHOULDER => PromptGlyph::BumperRight(style),
        pad_mask::LT => PromptGlyph::TriggerLeft(style),
        pad_mask::RT => PromptGlyph::TriggerRight(style),
        pad_mask::DPAD_DOWN => PromptGlyph::DpadDown,
        _ => PromptGlyph::Pill(pad_mask::format_styled(mask, style)),
    }
}

fn pair_glyphs(
    bindings: &ControllerBindings,
    minus: PadAction,
    plus: PadAction,
    style: PadStyle,
) -> Vec<PromptGlyph> {
    let mut out = Vec::with_capacity(2);
    if let Some(g) = action_glyph(bindings, minus, style) {
        out.push(g);
    }
    if let Some(g) = action_glyph(bindings, plus, style) {
        out.push(g);
    }
    out
}

#[derive(Serialize, Deserialize)]
struct SavedPos {
    #[serde(rename = "X")]
    x: i32,
    #[serde(rename = "Y")]
    y: i32,
}

pub enum OverlayAction {
    None,
    SettingsChanged(AntiDeadzoneSettings),
    MoveModeChanged(bool),
    HdrNitsChanged(f32),
    ScaleChanged(f32),
}

pub struct OverlayState {
    pub hwnd: HWND,
    pub edit_hwnd: HWND,
    pub edit_brush: *mut std::ffi::c_void,
    pub edit_font: *mut std::ffi::c_void,
    edit_dpi: u32,
    edit_font_scale: f32,
    dpi_scale: f32,
    pub user_scale: f32,
    pub scale: f32,
    pub width: i32,
    pub height: i32,
    pub visible: bool,
    pub anim_active: bool,
    pub anim_gen: u64,
    anim_opening: bool,
    last_anim_y: i32,
    pending_resize: bool,
    pub(crate) has_saved_pos: bool,
    pub target_x: i32,
    pub target_y: i32,

    pub game: Option<GameEntry>,
    pub settings: AntiDeadzoneSettings,
    pub focus_index: i32, // -1 none, 0..3 sliders, 4 move, 5 resize, 6 hdr nits, 7 shape
    pub editing_slider: bool,
    pub move_mode: bool,
    pub mouse_enabled: bool, // false for in-game overlay (controller-only + click-through)
    pub hdr_nits: f32,
    pub pad_style: PadStyle,

    last_slider_col: u8, // 0 = Left stick, 1 = Right stick
    hover_slider: i32,
    drag_slider: i32,
    hover_btn: i32, // 4 move, 5 resize, 6 hdr nits, 7 shape
    pub tracking_mouse: bool,
    focused_by_mouse: bool,
    last_mouse_pos: (i32, i32),
    last_screen_pos: (i32, i32),
    ctrl_cursor_anchor: Option<(i32, i32)>,
    dragging_win: bool,
    drag_start: POINT,
    editing_val_idx: i32, // -1 none, 0..3 inline edit box
    hdr: Option<crate::hdr_overlay::HdrPresenter>,
    cached_canvas: Option<Canvas>,
    reset_backup: Option<AntiDeadzoneSettings>,
    slider_reset_backup: Option<(usize, AntiDeadzoneSettings)>,
}

pub(crate) fn step_hdr_nits(cur: f32, delta: f32, wrap_at_ends: bool) -> f32 {
    if wrap_at_ends && delta > 0.0 && cur >= crate::core::MAX_HDR_NITS - 0.5 {
        crate::core::MIN_HDR_NITS
    } else if wrap_at_ends && delta < 0.0 && cur <= crate::core::MIN_HDR_NITS + 0.5 {
        crate::core::MAX_HDR_NITS
    } else {
        (cur + delta)
            .clamp(crate::core::MIN_HDR_NITS, crate::core::MAX_HDR_NITS)
            .round()
    }
}

pub(crate) fn step_overlay_scale(cur: f32, delta: f32, wrap_at_ends: bool) -> f32 {
    if wrap_at_ends && delta > 0.0 && cur >= crate::core::MAX_OVERLAY_SCALE - 0.001 {
        crate::core::MIN_OVERLAY_SCALE
    } else if wrap_at_ends && delta < 0.0 && cur <= crate::core::MIN_OVERLAY_SCALE + 0.001 {
        crate::core::MAX_OVERLAY_SCALE
    } else {
        crate::core::normalize_overlay_scale(cur + delta)
    }
}

impl OverlayState {
    pub fn new(dpi_scale: f32) -> Self {
        #[cfg(not(test))]
        let user_scale = crate::core::load_overlay_scale();
        #[cfg(test)]
        let user_scale = crate::core::DEFAULT_OVERLAY_SCALE;
        let scale = dpi_scale * OVERLAY_BASE_SCALE * user_scale;
        let p = |v: i32| ((v as f32) * scale).round() as i32;
        Self {
            hwnd: std::ptr::null_mut(),
            edit_hwnd: std::ptr::null_mut(),
            edit_brush: std::ptr::null_mut(),
            edit_font: std::ptr::null_mut(),
            edit_dpi: 0,
            edit_font_scale: 0.0,
            dpi_scale,
            user_scale,
            scale,
            width: p(OVERLAY_BASE_W),
            height: p(OVERLAY_BASE_H),
            visible: false,
            anim_active: false,
            anim_gen: 0,
            anim_opening: false,
            last_anim_y: i32::MIN,
            pending_resize: false,
            has_saved_pos: false,
            target_x: 0,
            target_y: 0,
            game: None,
            settings: AntiDeadzoneSettings::default(),
            focus_index: -1,
            editing_slider: false,
            move_mode: false,
            mouse_enabled: true,
            hdr_nits: crate::core::load_hdr_nits(),
            pad_style: PadStyle::Xbox,
            last_slider_col: 0,
            hover_slider: -1,
            drag_slider: -1,
            hover_btn: -1,
            tracking_mouse: false,
            focused_by_mouse: false,
            last_mouse_pos: (-99999, -99999),
            last_screen_pos: (-99999, -99999),
            ctrl_cursor_anchor: None,
            dragging_win: false,
            drag_start: POINT { x: 0, y: 0 },
            editing_val_idx: -1,
            hdr: None,
            cached_canvas: None,
            reset_backup: None,
            slider_reset_backup: None,
        }
    }

    pub fn p(&self, v: i32) -> f32 {
        ((v as f32) * self.scale).round()
    }
    pub fn pi(&self, v: i32) -> i32 {
        ((v as f32) * self.scale).round() as i32
    }
    fn pt(&self, base_pt: f32) -> f32 {
        base_pt * OVERLAY_BASE_SCALE * self.user_scale
    }

    pub fn is_inline_editing(&self) -> bool {
        self.editing_val_idx >= 0
    }

    pub fn is_slider_enabled(&self, idx: usize) -> bool {
        match idx {
            1 => self.settings.left_anti_dz >= 0.05,
            3 => self.settings.right_anti_dz >= 0.05,
            _ => true,
        }
    }

    pub fn has_nonzero_settings(&self) -> bool {
        self.settings.left_anti_dz >= 0.05 || self.settings.right_anti_dz >= 0.05
    }

    pub fn is_editing_slider(&self) -> bool {
        self.visible
            && !self.move_mode
            && self.editing_slider
            && (0..4).contains(&self.focus_index)
            && self.is_slider_enabled(self.focus_index as usize)
    }

    fn suppress_mouse_until_moved(&mut self) {
        self.focused_by_mouse = false;
        self.hover_slider = -1;
        self.hover_btn = -1;
        if !self.hwnd.is_null() {
            let mut pt = POINT { x: 0, y: 0 };
            unsafe {
                GetCursorPos(&mut pt);
            }
            self.ctrl_cursor_anchor = Some((pt.x, pt.y));
            self.last_screen_pos = (pt.x, pt.y);
        }
    }

    pub fn exit_slider_edit(&mut self) {
        if self.editing_slider || self.slider_reset_backup.is_some() {
            self.suppress_mouse_until_moved();
            self.editing_slider = false;
            self.slider_reset_backup = None;
            self.invalidate();
        }
    }

    pub fn can_undo_active_slider(&self) -> bool {
        self.editing_slider
            && matches!(self.slider_reset_backup, Some((idx, _)) if idx as i32 == self.focus_index)
    }

    pub fn can_undo(&self) -> bool {
        self.reset_backup.is_some()
    }

    pub fn is_axial_shape(&self) -> bool {
        self.settings.shape.eq_ignore_ascii_case("cross")
            || self.settings.shape.eq_ignore_ascii_case("square")
    }

    pub fn toggle_shape(&mut self) -> OverlayAction {
        self.clear_undo();
        self.settings.shape = if self.is_axial_shape() {
            "circle".to_string()
        } else {
            "cross".to_string()
        };
        self.invalidate();
        OverlayAction::SettingsChanged(self.settings.clone())
    }

    pub fn clear_undo(&mut self) {
        self.reset_backup = None;
        self.slider_reset_backup = None;
    }

    pub fn undo(&mut self) -> OverlayAction {
        let Some(prev) = self.reset_backup.take() else {
            return OverlayAction::None;
        };
        self.settings = prev;
        self.hide_inline_edit();
        self.sanitize_state();
        self.invalidate();
        OverlayAction::SettingsChanged(self.settings.clone())
    }

    fn sanitize_state(&mut self) {
        if self.settings.left_anti_dz < 0.05 {
            self.settings.left_buffer = 0.0;
        }
        if self.settings.right_anti_dz < 0.05 {
            self.settings.right_buffer = 0.0;
        }
        if (self.focus_index == 1 && !self.is_slider_enabled(1))
            || (self.focus_index == 3 && !self.is_slider_enabled(3))
        {
            self.focus_index -= 1;
        }
        if self.focus_index == 6 && self.hdr.is_none() {
            self.focus_index = 4;
        }
        if self.editing_slider
            && (!(0..4).contains(&self.focus_index)
                || !self.is_slider_enabled(self.focus_index as usize))
        {
            self.editing_slider = false;
            self.slider_reset_backup = None;
        }
    }

    fn is_header_focus(idx: i32) -> bool {
        matches!(idx, 4 | 5 | 6 | 7)
    }

    fn header_order(&self) -> Vec<i32> {
        let mut order = Vec::with_capacity(4);
        order.push(7);
        if self.hdr.is_some() {
            order.push(6);
        }
        order.push(5);
        order.push(4);
        order
    }

    /// True when the overlay is open and NOT actively animating closed.
    pub fn is_open(&self) -> bool {
        self.visible && !(self.anim_active && !self.anim_opening)
    }

    pub fn is_dragging(&self) -> bool {
        self.drag_slider >= 0 || self.dragging_win
    }

    pub fn cancel_drag(&mut self) {
        let mut changed = false;
        if self.dragging_win {
            self.dragging_win = false;
            self.save_position();
            changed = true;
        }
        if self.drag_slider >= 0 {
            self.drag_slider = -1;
            changed = true;
        }
        if changed {
            self.invalidate();
        }
    }

    /// Returns shared-memory block bitmask:
    ///   0x00 = none (overlay closed or animating out)
    ///   0x01 = block all including sticks (Move Mode)
    ///   0x02 = block ALL buttons + triggers; keep ONLY Left & Right analog sticks live!
    pub fn block_mode(&self) -> i32 {
        if !self.is_open() {
            0
        } else if self.move_mode {
            1
        } else {
            2
        }
    }

    #[cfg(test)]
    pub fn should_block_game_input(&self) -> bool {
        self.is_open() && self.move_mode
    }

    fn pos_path() -> PathBuf {
        data_dir().join("window.json")
    }

    pub fn init_dwm(&self) {
        if self.hwnd.is_null() {
            return;
        }
        unsafe {
            let pref = DWMWCP_ROUND;
            DwmSetWindowAttribute(
                self.hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &pref as *const _ as *const _,
                4,
            );
        }
        self.update_dwm_border();
    }

    pub fn update_dwm_border(&self) {
        if self.hwnd.is_null() {
            return;
        }
        unsafe {
            let col = if self.move_mode {
                theme::ACCENT.to_colorref()
            } else {
                theme::BORDER.to_colorref()
            };
            DwmSetWindowAttribute(
                self.hwnd,
                DWMWA_BORDER_COLOR,
                &col as *const _ as *const _,
                4,
            );
        }
    }

    pub fn load_pos_or_default(&mut self) {
        if let Ok(text) = fs::read_to_string(Self::pos_path()) {
            if let Ok(sp) = serde_json::from_str::<SavedPos>(text.trim_start_matches('\u{feff}')) {
                let (cx, cy) = self.clamp_to_virtual(sp.x, sp.y);
                self.target_x = cx;
                self.target_y = cy;
                self.has_saved_pos = true;
                self.apply_pos(cx, cy);
                return;
            }
        }
        self.reset_position(false);
    }

    pub fn reset_position(&mut self, save: bool) {
        self.reset_position_for_hwnd(std::ptr::null_mut(), save);
    }

    pub fn reset_position_for_hwnd(&mut self, game_hwnd: HWND, save: bool) {
        unsafe {
            let mon = if !self.mouse_enabled && !game_hwnd.is_null() {
                MonitorFromWindow(game_hwnd, MONITOR_DEFAULTTONEAREST)
            } else {
                let mut pt = POINT { x: 0, y: 0 };
                GetCursorPos(&mut pt);
                MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST)
            };
            let mut mi: MONITORINFO = std::mem::zeroed();
            mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            GetMonitorInfoW(mon, &mut mi);
            let wa = mi.rcWork;
            self.target_x = wa.left + ((wa.right - wa.left) - self.width) / 2;
            self.target_y = wa.bottom - self.height - self.pi(24);
            self.has_saved_pos = false;
            self.apply_pos(self.target_x, self.target_y);
            if save {
                let _ = fs::remove_file(Self::pos_path());
            }
        }
        if self.visible {
            self.refresh_hdr_after_move();
        }
    }

    fn refresh_hdr_after_move(&mut self) {
        let was_hdr = self.hdr.is_some();
        self.sync_hdr_mode();
        let now_hdr = self.hdr.is_some();
        if was_hdr != now_hdr {
            if !self.anim_active {
                if let Some(h) = &self.hdr {
                    h.set_opacity(TARGET_ALPHA as f32);
                } else {
                    unsafe {
                        SetLayeredWindowAttributes(
                            self.hwnd,
                            0,
                            (TARGET_ALPHA * 255.0) as u8,
                            LWA_ALPHA,
                        );
                    }
                }
            }
            self.invalidate();
        }
    }

    pub fn save_position(&mut self) {
        if self.hwnd.is_null() {
            return;
        }
        let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        unsafe {
            GetWindowRect(self.hwnd, &mut r);
        }
        let (cx, cy) = self.clamp_to_virtual(r.left, r.top);
        self.target_x = cx;
        self.target_y = cy;
        self.has_saved_pos = true;
        if let Ok(json) = serde_json::to_string(&SavedPos { x: cx, y: cy }) {
            let _ = crate::core::atomic_write(&Self::pos_path(), json.as_bytes());
        }
        if self.visible {
            self.refresh_hdr_after_move();
        }
    }

    fn clamp_to_virtual(&self, x: i32, y: i32) -> (i32, i32) {
        unsafe {
            let vl = GetSystemMetrics(SM_XVIRTUALSCREEN);
            let vt = GetSystemMetrics(SM_YVIRTUALSCREEN);
            let vr = vl + GetSystemMetrics(SM_CXVIRTUALSCREEN);
            let vb = vt + GetSystemMetrics(SM_CYVIRTUALSCREEN);
            let cx = x.clamp(vl, vl.max(vr - self.width));
            let cy = y.clamp(vt, vt.max(vb - self.height));
            (cx, cy)
        }
    }

    fn apply_pos(&self, x: i32, y: i32) {
        if !self.hwnd.is_null() {
            unsafe {
                SetWindowPos(
                    self.hwnd,
                    HWND_TOPMOST,
                    x,
                    y,
                    self.width,
                    self.height,
                    SWP_NOACTIVATE,
                );
            }
        }
    }

    fn max_hdr_dims(&self) -> (i32, i32) {
        let max_s = self.dpi_scale * OVERLAY_BASE_SCALE * crate::core::MAX_OVERLAY_SCALE;
        (
            ((OVERLAY_BASE_W as f32 * max_s).ceil() as i32).max(self.width),
            ((OVERLAY_BASE_H as f32 * max_s).ceil() as i32).max(self.height),
        )
    }

    pub fn commit_pending_resize(&mut self, bindings: &ControllerBindings) {
        if !self.pending_resize {
            return;
        }
        self.pending_resize = false;
        if self.hwnd.is_null() || !self.visible {
            return;
        }
        unsafe {
            // Use an unclipped screen DC so growing the window never clips against old HWND bounds.
            let screen_dc = GetDC(std::ptr::null_mut());
            if screen_dc.is_null() {
                return;
            }
            let mut canvas_slot = self.cached_canvas.take();
            if let Some(c) = Canvas::ensure_cached(&mut canvas_slot, screen_dc, self.width, self.height) {
                // Step A: render + stage into hidden GPU backbuffer while old frontbuffer stays intact.
                self.draw_contents(c, bindings);
                let had_hdr = self.hdr.is_some();
                let staged_hdr = if let Some(h) = self.hdr.as_mut() {
                    h.stage_bgra(c.bits, self.width, self.height)
                } else {
                    false
                };

                // Step B: wait for fresh VSync start so the DMA upload is already done.
                let _ = DwmFlush();

                // Step C: ~40us atomic swap & resize.
                let mut hdr_ok = false;
                if staged_hdr {
                    if let Some(h) = self.hdr.as_ref() {
                        hdr_ok = h.flip_staged();
                    }
                }
                if had_hdr && !hdr_ok {
                    // Device lost during either stage_bgra or flip_staged: recreate HDR or fall back to SDR.
                    self.hdr = None;
                    self.sync_hdr_mode();
                    if let Some(h2) = self.hdr.as_mut() {
                        if !self.anim_active {
                            h2.set_opacity(TARGET_ALPHA as f32);
                        }
                        hdr_ok = h2.present_bgra(c.bits, self.width, self.height);
                    }
                    if !hdr_ok {
                        self.restore_sdr_layered();
                    }
                }
                if hdr_ok {
                    SetWindowPos(
                        self.hwnd,
                        HWND_TOPMOST,
                        self.target_x,
                        self.target_y,
                        self.width,
                        self.height,
                        SWP_NOACTIVATE,
                    );
                } else {
                    SetWindowPos(
                        self.hwnd,
                        HWND_TOPMOST,
                        self.target_x,
                        self.target_y,
                        self.width,
                        self.height,
                        SWP_NOACTIVATE | 0x0008 /* SWP_NOREDRAW */,
                    );
                    // Acquire a fresh HWND DC after SetWindowPos so its clip region covers the new size.
                    let hwnd_dc = GetDC(self.hwnd);
                    if !hwnd_dc.is_null() {
                        BitBlt(hwnd_dc, 0, 0, self.width, self.height, c.mem_dc, 0, 0, SRCCOPY);
                        GdiFlush();
                        ReleaseDC(self.hwnd, hwnd_dc);
                    }
                }
            }
            self.cached_canvas = canvas_slot;
            ReleaseDC(std::ptr::null_mut(), screen_dc);
            ValidateRect(self.hwnd, std::ptr::null());
        }
    }

    pub fn paint_now(&mut self, bindings: &ControllerBindings) {
        if self.pending_resize {
            self.commit_pending_resize(bindings);
            return;
        }
        if self.hwnd.is_null() || !self.visible {
            return;
        }
        unsafe {
            let hdc = GetDC(self.hwnd);
            if !hdc.is_null() {
                self.on_paint(hdc, bindings);
                GdiFlush();
                ReleaseDC(self.hwnd, hdc);
                ValidateRect(self.hwnd, std::ptr::null());
            }
        }
    }

    pub fn move_by(&mut self, dx: i32, dy: i32) {
        if !self.visible {
            return;
        }
        if self.anim_active {
            self.anim_active = false;
            self.anim_gen = self.anim_gen.wrapping_add(1);
            if let Some(h) = &self.hdr {
                h.set_opacity(TARGET_ALPHA as f32);
            } else {
                unsafe {
                    SetLayeredWindowAttributes(self.hwnd, 0, (TARGET_ALPHA * 255.0) as u8, LWA_ALPHA);
                }
            }
        }
        let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        unsafe {
            GetWindowRect(self.hwnd, &mut r);
        }
        let (cx, cy) = self.clamp_to_virtual(r.left + dx, r.top + dy);
        self.target_x = cx;
        self.target_y = cy;
        self.has_saved_pos = true;
        unsafe {
            SetWindowPos(
                self.hwnd,
                std::ptr::null_mut(),
                cx,
                cy,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }

    pub fn is_hdr(&self) -> bool {
        self.hdr.is_some()
    }

    pub fn set_hdr_nits(&mut self, nits: f32) -> bool {
        let clamped = nits
            .clamp(crate::core::MIN_HDR_NITS, crate::core::MAX_HDR_NITS)
            .round();
        let changed = (clamped - self.hdr_nits).abs() >= 0.01;
        self.hdr_nits = clamped;
        if let Some(h) = self.hdr.as_mut() {
            h.set_nits(clamped);
        }
        if changed && self.visible {
            self.invalidate();
        }
        changed
    }

    pub fn adjust_hdr_nits(&mut self, delta: f32, wrap_at_max: bool) -> OverlayAction {
        if self.hdr.is_none() {
            return OverlayAction::None;
        }
        let next = step_hdr_nits(self.hdr_nits, delta, wrap_at_max);
        if !self.set_hdr_nits(next) {
            return OverlayAction::None;
        }
        OverlayAction::HdrNitsChanged(next)
    }

    fn restore_sdr_layered(&mut self) {
        crate::diagnostics::record("overlay", "hdr_fallback_sdr");
        self.hdr = None;
        if self.focus_index == 6 {
            self.focus_index = 4;
        }
        if self.hwnd.is_null() {
            return;
        }
        const WS_EX_LAYERED: isize = 0x0008_0000;
        unsafe {
            let ex = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE);
            if (ex & WS_EX_LAYERED) == 0 {
                SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, ex | WS_EX_LAYERED);
                SetWindowPos(
                    self.hwnd,
                    std::ptr::null_mut(),
                    0,
                    0,
                    0,
                    0,
                    SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            if !self.anim_active {
                SetLayeredWindowAttributes(
                    self.hwnd,
                    0,
                    (TARGET_ALPHA * 255.0) as u8,
                    LWA_ALPHA,
                );
            }
        }
    }

    pub fn on_dpi_changed(&mut self, dpi: u32) {
        let new_dpi_scale = (dpi as f32 / 96.0).max(1.0);
        if (new_dpi_scale - self.dpi_scale).abs() < 0.001 {
            return;
        }
        self.hide_inline_edit();
        self.dpi_scale = new_dpi_scale;
        self.scale = self.dpi_scale * OVERLAY_BASE_SCALE * self.user_scale;
        self.width = self.pi(OVERLAY_BASE_W);
        self.height = self.pi(OVERLAY_BASE_H);
        let (cx, cy) = self.clamp_to_virtual(self.target_x, self.target_y);
        self.target_x = cx;
        self.target_y = cy;
        self.ensure_edit_font(dpi);
        if self.visible && !self.hwnd.is_null() {
            self.pending_resize = true;
        } else {
            let (mw, mh) = self.max_hdr_dims();
            if let Some(h) = self.hdr.as_mut() {
                if !h.resize(mw, mh) {
                    self.hdr = None;
                    self.sync_hdr_mode();
                    if let Some(h2) = &self.hdr {
                        h2.set_opacity(TARGET_ALPHA as f32);
                    } else {
                        self.restore_sdr_layered();
                    }
                }
            }
            self.apply_pos(cx, cy);
        }
    }

    pub fn set_user_scale(&mut self, new_scale: f32, anchor_btn: Option<i32>) -> bool {
        let clamped = crate::core::normalize_overlay_scale(new_scale);
        if (clamped - self.user_scale).abs() < 0.001 {
            return false;
        }
        self.hide_inline_edit();
        if self.anim_active {
            self.anim_active = false;
            self.anim_gen = self.anim_gen.wrapping_add(1);
            if let Some(h) = &self.hdr {
                h.set_opacity(TARGET_ALPHA as f32);
            } else if !self.hwnd.is_null() {
                unsafe {
                    SetLayeredWindowAttributes(self.hwnd, 0, (TARGET_ALPHA * 255.0) as u8, LWA_ALPHA);
                }
            }
        }

        let old_anchor_btn = anchor_btn.map(|id| {
            let r = self.btn_rect(id);
            (
                id,
                self.target_x as f32 + r.x + r.w * 0.5,
                self.target_y as f32 + r.y + r.h * 0.5,
            )
        });
        let old_cx = self.target_x + self.width / 2;
        let old_bottom = self.target_y + self.height;

        self.user_scale = clamped;
        self.scale = self.dpi_scale * OVERLAY_BASE_SCALE * clamped;
        self.width = self.pi(OVERLAY_BASE_W);
        self.height = self.pi(OVERLAY_BASE_H);

        let (nx, ny) = if let Some((id, ax, ay)) = old_anchor_btn {
            let nr = self.btn_rect(id);
            (
                (ax - (nr.x + nr.w * 0.5)).round() as i32,
                (ay - (nr.y + nr.h * 0.5)).round() as i32,
            )
        } else {
            (old_cx - self.width / 2, old_bottom - self.height)
        };
        let (cx, cy) = self.clamp_to_virtual(nx, ny);
        self.target_x = cx;
        self.target_y = cy;
        if self.edit_dpi > 0 {
            let dpi = self.edit_dpi;
            self.ensure_edit_font(dpi);
        }
        if self.visible && !self.hwnd.is_null() {
            self.pending_resize = true;
        } else {
            self.apply_pos(cx, cy);
        }
        true
    }

    pub fn adjust_user_scale(
        &mut self,
        delta: f32,
        anchor_btn: Option<i32>,
        wrap_at_max: bool,
    ) -> OverlayAction {
        let next = step_overlay_scale(self.user_scale, delta, wrap_at_max);
        if !self.set_user_scale(next, anchor_btn) {
            return OverlayAction::None;
        }
        OverlayAction::ScaleChanged(self.user_scale)
    }

    fn sync_hdr_mode(&mut self) {
        if self.hwnd.is_null() {
            return;
        }
        const WS_EX_LAYERED: isize = 0x0008_0000;
        let want_hdr = crate::hdr_overlay::is_hdr_active_at(
            self.target_x + self.width / 2,
            self.target_y + self.height / 2,
        );
        if want_hdr {
            if self.hdr.is_none() {
                let (mw, mh) = self.max_hdr_dims();
                if let Some(p) = crate::hdr_overlay::HdrPresenter::new(
                    self.hwnd,
                    mw,
                    mh,
                    self.hdr_nits,
                ) {
                    unsafe {
                        let ex = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE);
                        if (ex & WS_EX_LAYERED) != 0 {
                            SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, ex & !WS_EX_LAYERED);
                            SetWindowPos(
                                self.hwnd,
                                std::ptr::null_mut(),
                                0,
                                0,
                                0,
                                0,
                                SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                            );
                        }
                    }
                    self.hdr = Some(p);
                } else {
                    crate::diagnostics::record("overlay", "hdr_init_failed");
                }
            }
        } else if self.hdr.take().is_some() {
            if self.focus_index == 6 {
                self.focus_index = 4;
            }
            unsafe {
                let ex = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE);
                if (ex & WS_EX_LAYERED) == 0 {
                    SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, ex | WS_EX_LAYERED);
                    SetWindowPos(
                        self.hwnd,
                        std::ptr::null_mut(),
                        0,
                        0,
                        0,
                        0,
                        SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
            }
        }
    }

    pub fn release_hdr(&mut self) {
        if self.hdr.take().is_some() && !self.hwnd.is_null() {
            if self.focus_index == 6 {
                self.focus_index = 4;
            }
            const WS_EX_LAYERED: isize = 0x0008_0000;
            unsafe {
                let ex = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE);
                if (ex & WS_EX_LAYERED) == 0 {
                    SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, ex | WS_EX_LAYERED);
                    SetWindowPos(
                        self.hwnd,
                        std::ptr::null_mut(),
                        0,
                        0,
                        0,
                        0,
                        SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
            }
        }
    }

    pub fn on_display_change(&mut self) {
        crate::diagnostics::record("display", "change");
        if self.hwnd.is_null() {
            return;
        }
        if self.has_saved_pos {
            let (cx, cy) = self.clamp_to_virtual(self.target_x, self.target_y);
            if cx != self.target_x || cy != self.target_y {
                self.target_x = cx;
                self.target_y = cy;
                if self.visible && !self.anim_active {
                    self.apply_pos(cx, cy);
                }
            }
        }
        if !self.visible {
            if self.hdr.is_some()
                && !crate::hdr_overlay::is_hdr_active_at(
                    self.target_x + self.width / 2,
                    self.target_y + self.height / 2,
                )
            {
                self.sync_hdr_mode();
            }
            return;
        }
        self.refresh_hdr_after_move();
    }

    fn sync_mouse_passthrough(&self) {
        if self.hwnd.is_null() {
            return;
        }
        const WS_EX_TRANSPARENT: isize = 0x20;
        unsafe {
            let ex = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE);
            let want = if self.mouse_enabled {
                ex & !WS_EX_TRANSPARENT
            } else {
                ex | WS_EX_TRANSPARENT
            };
            if want != ex {
                SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, want);
                SetWindowPos(
                    self.hwnd,
                    std::ptr::null_mut(),
                    0,
                    0,
                    0,
                    0,
                    SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
        }
    }

    pub fn show_animated(&mut self) -> Vec<OverlayAction> {
        let mut out = Vec::new();
        if !self.has_saved_pos {
            self.reset_position(false);
        } else {
            let (cx, cy) = self.clamp_to_virtual(self.target_x, self.target_y);
            self.target_x = cx;
            self.target_y = cy;
        }
        if self.move_mode {
            self.move_mode = false;
            out.push(OverlayAction::MoveModeChanged(false));
        }
        self.editing_slider = false;
        self.slider_reset_backup = None;
        self.hide_inline_edit();
        self.tracking_mouse = false;
        self.suppress_mouse_until_moved();
        self.sync_mouse_passthrough();
        self.sync_hdr_mode();
        self.sanitize_state();
        self.update_dwm_border();

        self.anim_opening = true;
        self.anim_active = true;
        self.pending_resize = false;
        self.anim_gen = self.anim_gen.wrapping_add(1);
        let start_y = self.target_y + self.pi(SLIDE_OFFSET);
        self.last_anim_y = start_y;

        if !self.visible {
            self.visible = true;
            if let Some(h) = &self.hdr {
                h.set_opacity(0.0);
            } else {
                unsafe {
                    SetLayeredWindowAttributes(self.hwnd, 0, 0, LWA_ALPHA);
                }
            }
            unsafe {
                SetWindowPos(
                    self.hwnd,
                    HWND_TOPMOST,
                    self.target_x,
                    start_y,
                    self.width,
                    self.height,
                    SWP_NOACTIVATE,
                );
                ShowWindow(self.hwnd, 4 /* SW_SHOWNOACTIVATE */);
            }
        }
        // Keep game focused (no pause / no alt-tab) and never release cursor clip in-game.
        // Paint once before compositor animation moves the cached surface (zero per-frame repaints!)
        self.invalidate();
        out
    }

    pub fn hide_animated(&mut self) -> Vec<OverlayAction> {
        let mut out = Vec::new();
        if !self.visible {
            return out;
        }
        self.editing_slider = false;
        self.slider_reset_backup = None;
        self.hide_inline_edit();
        if self.move_mode {
            self.move_mode = false;
            self.save_position();
            out.push(OverlayAction::MoveModeChanged(false));
        }
        self.update_dwm_border();
        self.anim_opening = false;
        self.anim_active = true;
        self.pending_resize = false;
        self.anim_gen = self.anim_gen.wrapping_add(1);
        self.last_anim_y = self.target_y;
        out
    }

    /// Returns `(opening, gen, target_x, target_y, slide_px)` for the VSync compositor thread.
    pub fn anim_params(&self) -> (bool, u64, i32, i32, i32) {
        (
            self.anim_opening,
            self.anim_gen,
            self.target_x,
            self.target_y,
            self.pi(SLIDE_OFFSET),
        )
    }

    /// Applies one precomputed VSync frame directly on the UI thread (zero repaint, pure DWM move+fade).
    pub fn apply_anim_frame(&mut self, gen: u64, alpha: u8, y: i32, done: bool) {
        if !self.anim_active || gen != self.anim_gen {
            return;
        }
        if y != self.last_anim_y {
            self.last_anim_y = y;
            unsafe {
                SetWindowPos(
                    self.hwnd,
                    std::ptr::null_mut(),
                    self.target_x,
                    y,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
        }
        if let Some(h) = &self.hdr {
            h.set_opacity(alpha as f32 / 255.0);
        } else {
            unsafe {
                SetLayeredWindowAttributes(self.hwnd, 0, alpha, LWA_ALPHA);
            }
        }
        if done {
            self.anim_active = false;
            if !self.anim_opening {
                self.visible = false;
                unsafe {
                    ShowWindow(self.hwnd, SW_HIDE);
                    SetWindowPos(
                        self.hwnd,
                        std::ptr::null_mut(),
                        self.target_x,
                        self.target_y,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
                self.release_hdr();
                self.release_canvas();
            }
        }
    }

    pub fn set_move_mode(&mut self, on: bool) -> Vec<OverlayAction> {
        let mut out = Vec::new();
        if self.move_mode == on {
            return out;
        }
        self.move_mode = on;
        if on {
            self.editing_slider = false;
            self.slider_reset_backup = None;
        } else {
            self.save_position();
        }
        self.update_dwm_border();
        self.invalidate();
        out.push(OverlayAction::MoveModeChanged(on));
        out
    }

    pub fn move_focus_vertical(&mut self, delta: i32) {
        if self.move_mode || self.editing_slider {
            return;
        }
        self.suppress_mouse_until_moved();
        // 2D grid navigation: header sits above the stick columns; Up from Anti-DZ jumps to
        // the nearest header button (7 above Left stick, 4 above Right stick), Down from header
        // returns to the remembered stick column. Disabled Buffer rows are skipped cleanly.
        self.focus_index = if delta > 0 {
            match self.focus_index {
                4 | 5 | 6 | 7 => {
                    if self.last_slider_col == 1 {
                        2
                    } else {
                        0
                    }
                }
                0 => {
                    if self.is_slider_enabled(1) {
                        1
                    } else {
                        0
                    }
                }
                1 => 0,
                2 => {
                    if self.is_slider_enabled(3) {
                        3
                    } else {
                        2
                    }
                }
                3 => 2,
                _ => 0,
            }
        } else {
            match self.focus_index {
                4 | 5 | 6 | 7 => self.focus_index,
                0 => {
                    self.last_slider_col = 0;
                    7
                }
                1 => 0,
                2 => {
                    self.last_slider_col = 1;
                    4
                }
                3 => 2,
                _ => 0,
            }
        };
        if matches!(self.focus_index, 0 | 1) {
            self.last_slider_col = 0;
        } else if matches!(self.focus_index, 2 | 3) {
            self.last_slider_col = 1;
        }
        self.invalidate();
    }

    pub fn move_focus_horizontal(&mut self, delta: i32) {
        if self.move_mode || self.editing_slider {
            return;
        }
        self.suppress_mouse_until_moved();
        if Self::is_header_focus(self.focus_index) {
            let order = self.header_order();
            let pos = order.iter().position(|&id| id == self.focus_index).unwrap_or(0);
            let step = if delta >= 0 { 1 } else { order.len() - 1 };
            self.focus_index = order[(pos + step) % order.len()];
            self.invalidate();
            return;
        }
        self.focus_index = match self.focus_index {
            0 => {
                self.last_slider_col = 1;
                2
            }
            2 => {
                self.last_slider_col = 0;
                0
            }
            1 => {
                self.last_slider_col = 1;
                if self.is_slider_enabled(3) { 3 } else { 2 }
            }
            3 => {
                self.last_slider_col = 0;
                if self.is_slider_enabled(1) { 1 } else { 0 }
            }
            _ => {
                if delta > 0 {
                    self.last_slider_col = 1;
                    2
                } else {
                    self.last_slider_col = 0;
                    0
                }
            }
        };
        self.invalidate();
    }

    pub fn adjust_focused(&mut self, delta: f64) -> OverlayAction {
        if self.move_mode || !self.editing_slider || !(0..4).contains(&self.focus_index) {
            return OverlayAction::None;
        }
        self.suppress_mouse_until_moved();
        let idx = self.focus_index as usize;
        if !self.is_slider_enabled(idx) {
            return OverlayAction::None;
        }
        let max_v = if idx == 1 || idx == 3 { 50.0 } else { 100.0 };
        let cur = self.get_slider_val(idx);
        let next = ((cur + delta).clamp(0.0, max_v) * 10.0).round() / 10.0;
        if (next - cur).abs() < 0.0001 {
            return OverlayAction::None;
        }
        self.set_slider_val(idx, next);
        self.invalidate();
        OverlayAction::SettingsChanged(self.settings.clone())
    }

    pub fn reset_single_slider(&mut self, idx: usize) -> OverlayAction {
        if matches!(self.slider_reset_backup, Some((saved_idx, _)) if saved_idx == idx) {
            let Some((_, prev)) = self.slider_reset_backup.take() else {
                return OverlayAction::None;
            };
            self.settings = prev;
            self.hide_inline_edit();
            self.sanitize_state();
            self.invalidate();
            return OverlayAction::SettingsChanged(self.settings.clone());
        }
        if self.get_slider_val(idx) < 0.05 {
            return OverlayAction::None;
        }
        let backup = self.settings.clone();
        self.set_slider_val(idx, 0.0);
        // Stay on the reset Anti-DZ row so a second Y / △ immediately restores it (and its buffer).
        self.slider_reset_backup = Some((idx, backup));
        self.invalidate();
        OverlayAction::SettingsChanged(self.settings.clone())
    }

    pub fn reset_all_sliders(&mut self) -> OverlayAction {
        if !self.has_nonzero_settings() {
            return OverlayAction::None;
        }
        self.slider_reset_backup = None;
        self.reset_backup = Some(self.settings.clone());
        self.settings.left_anti_dz = 0.0;
        self.settings.left_buffer = 0.0;
        self.settings.right_anti_dz = 0.0;
        self.settings.right_buffer = 0.0;
        self.hide_inline_edit();
        if self.focus_index == 1 || self.focus_index == 3 {
            self.focus_index -= 1;
        }
        self.invalidate();
        OverlayAction::SettingsChanged(self.settings.clone())
    }

    pub fn reset_focused(&mut self, game_hwnd: HWND) -> OverlayAction {
        if self.is_inline_editing() {
            return OverlayAction::None;
        }
        self.suppress_mouse_until_moved();
        if self.editing_slider && (0..4).contains(&self.focus_index) {
            return self.reset_single_slider(self.focus_index as usize);
        }
        if self.move_mode || self.focus_index == 4 {
            self.reset_position_for_hwnd(game_hwnd, true);
            return OverlayAction::None;
        }
        if self.focus_index == 5 {
            if self.set_user_scale(crate::core::DEFAULT_OVERLAY_SCALE, None) {
                return OverlayAction::ScaleChanged(crate::core::DEFAULT_OVERLAY_SCALE);
            }
            return OverlayAction::None;
        }
        if self.focus_index == 6 && self.hdr.is_some() {
            if self.set_hdr_nits(crate::core::DEFAULT_HDR_NITS) {
                return OverlayAction::HdrNitsChanged(crate::core::DEFAULT_HDR_NITS);
            }
            return OverlayAction::None;
        }
        if self.focus_index == 7 {
            return OverlayAction::None;
        }
        if self.can_undo() {
            self.undo()
        } else {
            self.reset_all_sliders()
        }
    }

    pub fn press_focused(&mut self) -> Vec<OverlayAction> {
        if self.move_mode {
            return self.set_move_mode(false);
        }
        self.suppress_mouse_until_moved();
        match self.focus_index {
            0..=3 if self.is_slider_enabled(self.focus_index as usize) => {
                if self.editing_slider {
                    self.exit_slider_edit();
                } else {
                    self.editing_slider = true;
                    self.slider_reset_backup = None;
                    self.invalidate();
                }
                vec![]
            }
            4 => self.set_move_mode(true),
            5 => vec![self.adjust_user_scale(0.20, None, true)],
            6 => vec![self.adjust_hdr_nits(50.0, true)],
            7 => vec![self.toggle_shape()],
            _ => vec![],
        }
    }

    pub fn secondary_press_focused(&mut self) -> Vec<OverlayAction> {
        if self.move_mode {
            return vec![];
        }
        self.suppress_mouse_until_moved();
        match self.focus_index {
            5 => vec![self.adjust_user_scale(-0.20, None, true)],
            6 => vec![self.adjust_hdr_nits(-50.0, true)],
            _ => vec![],
        }
    }

    fn get_slider_val(&self, idx: usize) -> f64 {
        match idx {
            0 => self.settings.left_anti_dz,
            1 => self.settings.left_buffer,
            2 => self.settings.right_anti_dz,
            3 => self.settings.right_buffer,
            _ => 0.0,
        }
    }

    fn set_slider_val(&mut self, idx: usize, v: f64) {
        self.clear_undo();
        match idx {
            0 => {
                self.settings.left_anti_dz = v;
                if v < 0.05 {
                    self.settings.left_buffer = 0.0;
                    if self.editing_val_idx == 1 {
                        self.hide_inline_edit();
                    }
                    if self.focus_index == 1 {
                        self.focus_index = 0;
                    }
                }
            }
            1 => self.settings.left_buffer = v,
            2 => {
                self.settings.right_anti_dz = v;
                if v < 0.05 {
                    self.settings.right_buffer = 0.0;
                    if self.editing_val_idx == 3 {
                        self.hide_inline_edit();
                    }
                    if self.focus_index == 3 {
                        self.focus_index = 2;
                    }
                }
            }
            3 => self.settings.right_buffer = v,
            _ => {}
        }
    }

    fn row_rect(&self, i: usize) -> RectF {
        let (x, y) = match i {
            0 => (14, 81),
            1 => (14, 111),
            2 => (382, 81),
            3 => (382, 111),
            _ => (14, 81),
        };
        RectF::new(self.p(x), self.p(y), self.p(338), self.p(28))
    }

    fn slider_rect(&self, i: usize) -> RectF {
        let (x, y) = match i {
            0 => (80, 83),
            1 => (80, 113),
            2 => (448, 83),
            3 => (448, 113),
            _ => (80, 83),
        };
        RectF::new(self.p(x), self.p(y), self.p(204), self.p(24))
    }

    fn val_rect(&self, i: usize) -> RectF {
        let (x, y) = match i {
            0 => (290, 84),
            1 => (290, 114),
            2 => (658, 84),
            3 => (658, 114),
            _ => (290, 84),
        };
        RectF::new(self.p(x), self.p(y), self.p(56), self.p(22))
    }

    fn sun_fill_pct(nits: f32) -> u8 {
        let norm = ((nits - crate::core::MIN_HDR_NITS)
            / (crate::core::MAX_HDR_NITS - crate::core::MIN_HDR_NITS))
            .clamp(0.0, 1.0);
        (norm.sqrt() * 100.0).round() as u8
    }

    fn btn_rect(&self, id: i32) -> RectF {
        match id {
            4 => RectF::new(self.p(686), self.p(8), self.p(34), self.p(28)), // move cross
            5 => RectF::new(self.p(644), self.p(8), self.p(34), self.p(28)), // resize arrows
            6 => RectF::new(self.p(602), self.p(8), self.p(34), self.p(28)), // HDR sun brightness
            7 => {
                let x = if self.hdr.is_some() { 560 } else { 602 };
                RectF::new(self.p(x), self.p(8), self.p(34), self.p(28)) // shape (Circle / Cross / Square)
            }
            _ => RectF::new(0.0, 0.0, 0.0, 0.0),
        }
    }

    fn hit(r: RectF, x: i32, y: i32) -> bool {
        let fx = x as f32;
        let fy = y as f32;
        fx >= r.x && fx <= r.x + r.w && fy >= r.y && fy <= r.y + r.h
    }

    fn draw_contents(&self, c: &Canvas, bindings: &ControllerBindings) {
        c.clear(theme::SURFACE);

        // Header logo + game title
        c.draw_logo(self.p(29), self.p(22), self.p(11));
        let title = self
            .game
            .as_ref()
            .map(|g| g.name.as_str())
            .unwrap_or("Anti-Deadzone Manager");

        // Header buttons anchored right-to-left: [Shape] [HDR Sun] [Resize] [Move]
        let rr5 = self.btn_rect(5);
        let f5 = !self.move_mode && self.focus_index == 5;
        let b5_bg = if self.hover_btn == 5 {
            theme::HOVER
        } else if f5 {
            theme::BTN_FOCUS_BG
        } else {
            theme::ELEVATED
        };
        let b5_bd = Some(if f5 {
            theme::BTN_FOCUS_BORDER
        } else {
            theme::BORDER
        });
        c.draw_button(
            rr5,
            self.p(6),
            "",
            IconKind::Resize,
            b5_bg,
            b5_bd,
            theme::TEXT,
            self.pt(8.5),
            false,
            self.scale,
        );
        if self.hdr.is_some() {
            let hr = self.btn_rect(6);
            let f6 = !self.move_mode && self.focus_index == 6;
            let bg = if self.hover_btn == 6 {
                theme::HOVER
            } else if f6 {
                theme::BTN_FOCUS_BG
            } else {
                theme::ELEVATED
            };
            let bd = Some(if f6 {
                theme::BTN_FOCUS_BORDER
            } else {
                theme::BORDER
            });
            c.draw_button(
                hr,
                self.p(6),
                "",
                IconKind::Sun(Self::sun_fill_pct(self.hdr_nits)),
                bg,
                bd,
                theme::TEXT,
                self.pt(8.5),
                false,
                self.scale,
            );
        }
        let r7 = self.btn_rect(7);
        let mut title_right = r7.x;
        {
            let f7 = !self.move_mode && self.focus_index == 7;
            let bg = if self.hover_btn == 7 {
                theme::HOVER
            } else if f7 {
                theme::BTN_FOCUS_BG
            } else {
                theme::ELEVATED
            };
            let bd = Some(if f7 {
                theme::BTN_FOCUS_BORDER
            } else {
                theme::BORDER
            });
            let icon = if self.is_axial_shape() {
                IconKind::ShapeCross
            } else {
                IconKind::ShapeCircle
            };
            c.draw_button(
                r7,
                self.p(6),
                "",
                icon,
                bg,
                bd,
                theme::TEXT,
                self.pt(8.5),
                false,
                self.scale,
            );
        }

        // ONLY show MOVE MODE badge (never EDITING)
        if self.move_mode {
            let badge_w = self.p(78);
            let badge_x = title_right - self.p(8) - badge_w;
            title_right = badge_x;
            let pr = RectF::new(badge_x, self.p(12), badge_w, self.p(20));
            c.fill_round_rect(pr, self.p(4), theme::ACCENT.with_alpha(24));
            c.draw_round_rect(pr, self.p(4), theme::ACCENT.with_alpha(110), 1.0);
            c.draw_text("MOVE MODE", pr, self.pt(7.0), true, theme::ACCENT, HAlign::Center, false);
        }

        let title_x = self.p(50);
        let title_w = (title_right - self.p(12) - title_x).max(self.p(80));
        c.draw_text(
            title,
            RectF::new(title_x, 0.0, title_w, self.p(44)),
            self.pt(11.25),
            true,
            theme::TEXT,
            HAlign::Left,
            true,
        );

        // Header button: ✛ Move (right-click or Y resets position)
        let f4 = !self.move_mode && self.focus_index == 4;

        let b4_bg = if self.move_mode {
            theme::ACCENT
        } else if self.hover_btn == 4 {
            theme::HOVER
        } else if f4 {
            theme::BTN_FOCUS_BG
        } else {
            theme::ELEVATED
        };
        let b4_bd = if self.move_mode {
            None
        } else if f4 {
            Some(theme::BTN_FOCUS_BORDER)
        } else {
            Some(theme::BORDER)
        };
        let b4_fg = if self.move_mode {
            Rgb::rgb(255, 255, 255)
        } else {
            theme::TEXT
        };
        c.draw_button(
            self.btn_rect(4),
            self.p(6),
            "",
            IconKind::MoveCross,
            b4_bg,
            b4_bd,
            b4_fg,
            self.pt(8.5),
            false,
            self.scale,
        );

        // Dividers
        c.draw_line(0.0, self.p(44), self.width as f32, self.p(44), theme::DIVIDER, 1.0);
        c.draw_line(0.0, self.p(148), self.width as f32, self.p(148), theme::DIVIDER, 1.0);
        c.draw_line(self.p(368), self.p(58), self.p(368), self.p(134), theme::DIVIDER, 1.0);

        // Column headings
        c.draw_text(
            "Left stick",
            RectF::new(self.p(22), self.p(55), self.p(140), self.p(20)),
            self.pt(9.5),
            true,
            theme::TEXT,
            HAlign::Left,
            false,
        );
        c.draw_text(
            "Right stick",
            RectF::new(self.p(390), self.p(55), self.p(140), self.p(20)),
            self.pt(9.5),
            true,
            theme::TEXT,
            HAlign::Left,
            false,
        );

        // Slider rows
        let labels = ["Anti-DZ", "Buffer", "Anti-DZ", "Buffer"];
        let maxes = [100.0, 50.0, 100.0, 50.0];
        let lbl_x = [22, 22, 390, 390];
        let lbl_y = [83, 113, 83, 113];

        for i in 0..4 {
            let enabled = self.is_slider_enabled(i);
            let focused = enabled && !self.move_mode && self.focus_index == i as i32;
            let editing = focused && self.editing_slider;
            if focused {
                let rr = self.row_rect(i);
                let fill = if editing {
                    Rgb::rgb(20, 52, 92)
                } else {
                    theme::ROW_FOCUS_BG
                };
                let border = if editing {
                    theme::ACCENT
                } else {
                    theme::ROW_FOCUS_BORDER.with_alpha(150)
                };
                let bw = if editing { 1.8 } else { 1.1 };
                let bar = if editing {
                    theme::ACCENT
                } else {
                    theme::ROW_FOCUS_BAR.with_alpha(175)
                };
                let bar_w = if editing {
                    (3.5 * self.scale).max(3.0)
                } else {
                    (2.5 * self.scale).max(2.0)
                };
                c.fill_round_rect(rr, self.p(5), fill);
                c.draw_round_rect(rr, self.p(5), border, bw);
                c.fill_rect(
                    RectF::new(rr.x + self.p(2), rr.y + self.p(5), bar_w, rr.h - self.p(10)),
                    bar,
                );
            }

            let label_col = if !enabled {
                Rgb::rgb(82, 88, 102)
            } else if focused {
                theme::TEXT
            } else {
                theme::TEXT_DIM
            };
            let val_col = if !enabled {
                Rgb::rgb(82, 88, 102)
            } else if editing {
                Rgb::rgb(255, 255, 255)
            } else {
                theme::TEXT
            };

            c.draw_text(
                labels[i],
                RectF::new(self.p(lbl_x[i]), self.p(lbl_y[i]), self.p(56), self.p(24)),
                self.pt(8.75),
                false,
                label_col,
                HAlign::Left,
                false,
            );

            let sr = self.slider_rect(i);
            let display_val = if enabled { self.get_slider_val(i) } else { 0.0 };
            c.draw_slider(
                sr,
                display_val,
                maxes[i],
                editing,
                enabled && (self.hover_slider == i as i32 || focused),
                enabled && (self.drag_slider == i as i32 || editing),
                !enabled,
            );

            let vr = self.val_rect(i);
            if enabled && self.editing_val_idx == i as i32 {
                c.fill_round_rect(vr, self.p(4), theme::ELEVATED);
                c.draw_round_rect(vr, self.p(4), theme::ACCENT, 1.0);
            } else {
                let txt = format!("{:.1}%", display_val);
                c.draw_text(&txt, vr, self.pt(9.0), editing, val_col, HAlign::Right, false);
            }
        }

        // Bottom visual controller-badge footer
        self.draw_footer(c, bindings);

        // Floating "<pct>%" popover pill while hovering or focusing the Resize button.
        if !self.move_mode && (self.hover_btn == 5 || self.focus_index == 5) {
            let rr = self.btn_rect(5);
            let pw = self.p(50);
            let ph = self.p(20);
            let tip = RectF::new(
                (rr.x + (rr.w - pw) * 0.5).clamp(self.p(8), self.width as f32 - pw - self.p(8)),
                rr.y + rr.h + self.p(4),
                pw,
                ph,
            );
            c.fill_round_rect(tip, self.p(5), theme::ELEVATED);
            c.draw_round_rect(tip, self.p(5), theme::BTN_FOCUS_BORDER, 1.0);
            let txt = format!("{}%", (self.user_scale * 100.0).round() as i32);
            c.draw_text(&txt, tip, self.pt(7.75), true, theme::TEXT, HAlign::Center, false);
        }

        // Floating "<nits> nits" popover pill only while hovering or focusing the Sun button.
        if self.hdr.is_some() && !self.move_mode && (self.hover_btn == 6 || self.focus_index == 6) {
            let hr = self.btn_rect(6);
            let pw = self.p(66);
            let ph = self.p(20);
            let tip = RectF::new(
                (hr.x + (hr.w - pw) * 0.5).clamp(self.p(8), self.width as f32 - pw - self.p(8)),
                hr.y + hr.h + self.p(4),
                pw,
                ph,
            );
            c.fill_round_rect(tip, self.p(5), theme::ELEVATED);
            c.draw_round_rect(tip, self.p(5), theme::BTN_FOCUS_BORDER, 1.0);
            let txt = format!("{} nits", self.hdr_nits.round() as i32);
            c.draw_text(&txt, tip, self.pt(7.75), true, theme::TEXT, HAlign::Center, false);
        }

        // Floating shape popover pill while hovering or focusing the Shape button.
        if !self.move_mode && (self.hover_btn == 7 || self.focus_index == 7) {
            let r7 = self.btn_rect(7);
            let axial = self.is_axial_shape();
            let pw = if axial { self.p(98) } else { self.p(56) };
            let ph = self.p(20);
            let tip = RectF::new(
                (r7.x + (r7.w - pw) * 0.5).clamp(self.p(8), self.width as f32 - pw - self.p(8)),
                r7.y + r7.h + self.p(4),
                pw,
                ph,
            );
            c.fill_round_rect(tip, self.p(5), theme::ELEVATED);
            c.draw_round_rect(tip, self.p(5), theme::BTN_FOCUS_BORDER, 1.0);
            let txt = if axial { "Cross / Square" } else { "Circle" };
            c.draw_text(txt, tip, self.pt(7.75), true, theme::TEXT, HAlign::Center, false);
        }
    }

    fn footer_layout(&self, bindings: &ControllerBindings) -> Vec<FooterItem> {
        let style = self.pad_style;
        let dim = theme::TEXT_DIM;
        let g_select = action_glyph(bindings, PadAction::SelectButton, style);
        let g_close = action_glyph(bindings, PadAction::CloseOverlay, style);
        let g_toggle = action_glyph(bindings, PadAction::ToggleOverlay, style);
        let g_rst = action_glyph(bindings, PadAction::Reset, style);
        let g_jump = pair_glyphs(bindings, PadAction::JumpMinus, PadAction::JumpPlus, style);
        let g_fine = pair_glyphs(bindings, PadAction::FineMinus, PadAction::FinePlus, style);

        if self.move_mode {
            let acc = theme::ACCENT;
            let mut row = vec![FooterItem::new(vec![PromptGlyph::DpadAll], "Move", acc)];
            if let Some(g) = g_rst {
                row.push(FooterItem::new(vec![g], "Reset", acc));
            }
            let mut lock_g = Vec::with_capacity(2);
            if let Some(g) = g_select {
                lock_g.push(g);
            }
            if let Some(g) = g_close {
                lock_g.push(g);
            }
            if !lock_g.is_empty() {
                row.push(FooterItem::with_slash(lock_g, "Lock & save", acc));
            }
            row
        } else if self.focus_index < 0 {
            let mut row = vec![FooterItem::new(vec![PromptGlyph::DpadAll], "Select", dim)];
            if self.can_undo() {
                if let Some(g) = g_rst {
                    row.push(FooterItem::new(vec![g], "Undo", dim));
                }
            }
            let mut close_g = Vec::with_capacity(2);
            if let Some(g) = g_close {
                close_g.push(g);
            }
            if let Some(g) = g_toggle {
                close_g.push(g);
            }
            if !close_g.is_empty() {
                row.push(FooterItem::with_slash(close_g, "Close", dim));
            }
            row
        } else if self.focus_index == 5 {
            let mut row = vec![FooterItem::new(vec![PromptGlyph::DpadHoriz], "Select", dim)];
            let x_ok = bindings.secondary_x_available();
            let mut qa = Vec::with_capacity(2);
            if x_ok {
                qa.push(PromptGlyph::FaceX(style));
            }
            if let Some(g) = g_select {
                qa.push(g);
            }
            if !qa.is_empty() {
                row.push(FooterItem::new(qa, if x_ok { "±20%" } else { "+20%" }, dim));
            }
            if !g_jump.is_empty() {
                row.push(FooterItem::new(g_jump, "±10%", dim));
            }
            if !g_fine.is_empty() {
                row.push(FooterItem::new(g_fine, "±5%", dim));
            }
            if let Some(g) = g_rst {
                row.push(FooterItem::new(vec![g], "Reset", dim));
            }
            if let Some(g) = g_close {
                row.push(FooterItem::new(vec![g], "Close", dim));
            }
            row
        } else if self.focus_index == 6 {
            let mut row = vec![FooterItem::new(vec![PromptGlyph::DpadHoriz], "Select", dim)];
            let x_ok = bindings.secondary_x_available();
            let mut qa = Vec::with_capacity(2);
            if x_ok {
                qa.push(PromptGlyph::FaceX(style));
            }
            if let Some(g) = g_select {
                qa.push(g);
            }
            if !qa.is_empty() {
                row.push(FooterItem::new(qa, if x_ok { "±50" } else { "+50" }, dim));
            }
            if !g_jump.is_empty() {
                row.push(FooterItem::new(g_jump, "±10", dim));
            }
            if !g_fine.is_empty() {
                row.push(FooterItem::new(g_fine, "±1 nit", dim));
            }
            if let Some(g) = g_rst {
                row.push(FooterItem::new(vec![g], "Reset", dim));
            }
            if let Some(g) = g_close {
                row.push(FooterItem::new(vec![g], "Close", dim));
            }
            row
        } else if self.focus_index == 7 {
            let axial = self.is_axial_shape();
            let mut row = vec![FooterItem::new(vec![PromptGlyph::DpadHoriz], "Select", dim)];
            if let Some(g) = g_select {
                row.push(FooterItem::new(
                    vec![g],
                    if axial { "Circle" } else { "Cross / Square" },
                    dim,
                ));
            }
            row.push(FooterItem::new(vec![PromptGlyph::DpadDown], "Sliders", dim));
            if let Some(g) = g_close {
                row.push(FooterItem::new(vec![g], "Close", dim));
            }
            row
        } else if self.focus_index == 4 {
            let mut row = vec![FooterItem::new(vec![PromptGlyph::DpadHoriz], "Select", dim)];
            if let Some(g) = g_select {
                row.push(FooterItem::new(vec![g], "Move", dim));
            }
            if let Some(g) = g_rst {
                row.push(FooterItem::new(vec![g], "Reset", dim));
            }
            row.push(FooterItem::new(vec![PromptGlyph::DpadDown], "Sliders", dim));
            if let Some(g) = g_close {
                row.push(FooterItem::new(vec![g], "Close", dim));
            }
            row
        } else if self.editing_slider {
            let mut row = vec![FooterItem::new(vec![PromptGlyph::DpadHoriz], "Adjust", dim)];
            if !g_jump.is_empty() {
                row.push(FooterItem::new(g_jump, "±5%", dim));
            }
            if !g_fine.is_empty() {
                row.push(FooterItem::new(g_fine, "±0.1%", dim));
            }
            if let Some(g) = g_rst {
                row.push(FooterItem::new(
                    vec![g],
                    if self.can_undo_active_slider() {
                        "Undo"
                    } else {
                        "Reset"
                    },
                    dim,
                ));
            }
            if let Some(g) = g_select {
                row.push(FooterItem::new(vec![g], "Done", dim));
            }
            if let Some(g) = g_close {
                row.push(FooterItem::new(vec![g], "Close", dim));
            }
            row
        } else {
            let mut row = vec![FooterItem::new(vec![PromptGlyph::DpadAll], "Navigate", dim)];
            if let Some(g) = g_select {
                row.push(FooterItem::new(vec![g], "Edit", dim));
            }
            if let Some(g) = g_rst {
                row.push(FooterItem::new(
                    vec![g],
                    if self.can_undo() { "Undo" } else { "Reset all" },
                    dim,
                ));
            }
            if let Some(g) = g_close {
                row.push(FooterItem::new(vec![g], "Close", dim));
            }
            row
        }
    }

    fn measure_footer_item(&self, c: &Canvas, item: &FooterItem, text_pt: f32) -> f32 {
        let g_gap = self.p(4);
        let sep_w = if item.sep.is_empty() {
            0.0
        } else {
            c.measure_text_width(item.sep, text_pt * 0.9, false) + self.p(2)
        };
        let mut w = 0.0f32;
        for (i, g) in item.glyphs.iter().enumerate() {
            if i > 0 {
                w += g_gap + sep_w + if sep_w > 0.0 { g_gap } else { 0.0 };
            }
            w += c.measure_prompt_glyph(g, self.scale, text_pt);
        }
        if !item.label.is_empty() {
            if !item.glyphs.is_empty() {
                w += self.p(6);
            }
            w += c.measure_text_width(item.label, text_pt, false) + 2.0;
        }
        w
    }

    fn draw_footer_group(&self, c: &Canvas, items: &[FooterItem], start_x: f32, cy: f32, item_gap: f32, text_pt: f32) {
        let mut x = start_x;
        let g_gap = self.p(4);
        let lbl_h = self.p(20);
        for (idx, item) in items.iter().enumerate() {
            if idx > 0 {
                x += item_gap;
            }
            for (gi, g) in item.glyphs.iter().enumerate() {
                if gi > 0 {
                    if !item.sep.is_empty() {
                        x += g_gap;
                        let sw = c.measure_text_width(item.sep, text_pt * 0.9, false) + self.p(2);
                        c.draw_text(
                            item.sep,
                            RectF::new(x, cy - lbl_h * 0.5, sw, lbl_h),
                            text_pt * 0.9,
                            false,
                            theme::TEXT_MUTE,
                            HAlign::Center,
                            false,
                        );
                        x += sw + g_gap;
                    } else {
                        x += g_gap;
                    }
                }
                x += c.draw_prompt_glyph(g, x, cy, self.scale, text_pt);
            }
            if !item.label.is_empty() {
                if !item.glyphs.is_empty() {
                    x += self.p(6);
                }
                let lw = c.measure_text_width(item.label, text_pt, false) + 2.0;
                c.draw_text(
                    item.label,
                    RectF::new(x, cy - lbl_h * 0.5 + 0.3 * self.scale, lw, lbl_h),
                    text_pt,
                    false,
                    item.label_color,
                    HAlign::Left,
                    false,
                );
                x += lw;
            }
        }
    }

    fn draw_footer(&self, c: &Canvas, bindings: &ControllerBindings) {
        let items = self.footer_layout(bindings);
        let text_pt = self.pt(8.0);
        let edge_pad = self.p(18);
        let max_w = (self.width as f32 - edge_pad * 2.0).max(self.p(120));

        let raw: f32 = items
            .iter()
            .map(|item| self.measure_footer_item(c, item, text_pt))
            .sum();
        let max_gap = self.p(18);
        let gap = if items.len() > 1 {
            ((max_w - raw) / (items.len() - 1) as f32).clamp(self.p(8), max_gap)
        } else {
            max_gap
        };
        let total = raw + gap * items.len().saturating_sub(1) as f32;
        let start_x = ((self.width as f32 - total) * 0.5).max(self.p(10));
        self.draw_footer_group(c, &items, start_x, self.p(167), gap, text_pt);
    }

    #[cfg(test)]
    pub(crate) fn footer_hint(&self, bindings: &ControllerBindings) -> (String, Rgb) {
        let style = self.pad_style;
        let toggle = bindings.format_action_styled(crate::bindings::PadAction::ToggleOverlay, style);
        let select = bindings.format_action_styled(crate::bindings::PadAction::SelectButton, style);
        let back = bindings.format_action_styled(crate::bindings::PadAction::CloseOverlay, style);
        let rst = bindings.format_action_styled(crate::bindings::PadAction::Reset, style);

        if self.move_mode {
            let txt = if rst != "Unbound" {
                format!(
                    "Move mode  |  Stick/D-pad Move  |  {} Reset  |  {} / {} Lock & save",
                    rst, select, back
                )
            } else {
                format!(
                    "Move mode   |   Stick or D-pad Move   |   {} / {} Lock & save",
                    select, back
                )
            };
            (txt, theme::ACCENT)
        } else if self.focus_index < 0 {
            let txt = if self.can_undo() && rst != "Unbound" {
                format!("▲/▼ Select   |   {} Undo   |   {} / {} Close", rst, back, toggle)
            } else {
                format!("▲/▼ Select   |   {} / {} Close", back, toggle)
            };
            (txt, theme::TEXT_DIM)
        } else if self.focus_index == 5 {
            let qa_hint = if bindings.secondary_x_available() {
                format!("{}/{} ±20%", pad_mask::format_styled(pad_mask::BTN_X, style), select)
            } else {
                format!("{} +20%", select)
            };
            let txt = if rst != "Unbound" {
                format!(
                    "◄/► Select  |  {}  |  {}/{} ±10% (hold)  |  {}/{} ±5%  |  {} Reset (100%)",
                    qa_hint,
                    bindings.format_action_styled(crate::bindings::PadAction::JumpMinus, style),
                    bindings.format_action_styled(crate::bindings::PadAction::JumpPlus, style),
                    bindings.format_action_styled(crate::bindings::PadAction::FineMinus, style),
                    bindings.format_action_styled(crate::bindings::PadAction::FinePlus, style),
                    rst
                )
            } else {
                format!(
                    "◄/► Select   |   {}   |   {}/{} ±10% (hold)   |   {}/{} ±5%",
                    qa_hint,
                    bindings.format_action_styled(crate::bindings::PadAction::JumpMinus, style),
                    bindings.format_action_styled(crate::bindings::PadAction::JumpPlus, style),
                    bindings.format_action_styled(crate::bindings::PadAction::FineMinus, style),
                    bindings.format_action_styled(crate::bindings::PadAction::FinePlus, style),
                )
            };
            (txt, theme::TEXT_DIM)
        } else if self.focus_index == 6 {
            let qa_hint = if bindings.secondary_x_available() {
                format!("{}/{} ±50", pad_mask::format_styled(pad_mask::BTN_X, style), select)
            } else {
                format!("{} +50", select)
            };
            let txt = if rst != "Unbound" {
                format!(
                    "◄/► Select  |  {}  |  {}/{} ±10 (hold)  |  {}/{} ±1 nit  |  {} Reset (203)",
                    qa_hint,
                    bindings.format_action_styled(crate::bindings::PadAction::JumpMinus, style),
                    bindings.format_action_styled(crate::bindings::PadAction::JumpPlus, style),
                    bindings.format_action_styled(crate::bindings::PadAction::FineMinus, style),
                    bindings.format_action_styled(crate::bindings::PadAction::FinePlus, style),
                    rst
                )
            } else {
                format!(
                    "◄/► Select   |   {}   |   {}/{} ±10 (hold)   |   {}/{} ±1 nit",
                    qa_hint,
                    bindings.format_action_styled(crate::bindings::PadAction::JumpMinus, style),
                    bindings.format_action_styled(crate::bindings::PadAction::JumpPlus, style),
                    bindings.format_action_styled(crate::bindings::PadAction::FineMinus, style),
                    bindings.format_action_styled(crate::bindings::PadAction::FinePlus, style),
                )
            };
            (txt, theme::TEXT_DIM)
        } else if self.focus_index == 7 {
            let axial = self.is_axial_shape();
            let txt = if axial {
                format!(
                    "◄/► Select  |  {} Circle  |  ▼ Sliders  |  {} / {} Close",
                    select, back, toggle
                )
            } else {
                format!(
                    "◄/► Select  |  {} Cross / Square  |  ▼ Sliders  |  {} / {} Close",
                    select, back, toggle
                )
            };
            (txt, theme::TEXT_DIM)
        } else if self.focus_index == 4 {
            let txt = if rst != "Unbound" {
                format!(
                    "◄/► Select  |  {} Move  |  {} Reset  |  ▼ Sliders  |  {} / {} Close",
                    select, rst, back, toggle
                )
            } else {
                format!(
                    "◄/► Select  |  {} Move  |  ▼ Sliders  |  {} / {} Close",
                    select, back, toggle
                )
            };
            (txt, theme::TEXT_DIM)
        } else if self.editing_slider {
            let rst_lbl = if self.can_undo_active_slider() { "Undo" } else { "Reset" };
            let hint = if rst != "Unbound" {
                format!(
                    "◄/► Adjust  |  {}/{} ±5%  |  {}/{} ±0.1%  |  {} {}  |  {} Done  |  {} Close",
                    bindings.format_action_styled(crate::bindings::PadAction::JumpMinus, style),
                    bindings.format_action_styled(crate::bindings::PadAction::JumpPlus, style),
                    bindings.format_action_styled(crate::bindings::PadAction::FineMinus, style),
                    bindings.format_action_styled(crate::bindings::PadAction::FinePlus, style),
                    rst,
                    rst_lbl,
                    select,
                    back
                )
            } else {
                format!(
                    "◄/► Adjust  |  {}/{} ±5%  |  {}/{} ±0.1%  |  {} Done  |  {} Close",
                    bindings.format_action_styled(crate::bindings::PadAction::JumpMinus, style),
                    bindings.format_action_styled(crate::bindings::PadAction::JumpPlus, style),
                    bindings.format_action_styled(crate::bindings::PadAction::FineMinus, style),
                    bindings.format_action_styled(crate::bindings::PadAction::FinePlus, style),
                    select,
                    back
                )
            };
            (hint, theme::TEXT_DIM)
        } else {
            let rst_lbl = if self.can_undo() { "Undo" } else { "Reset all" };
            let hint = if rst != "Unbound" {
                format!(
                    "▲/▼/◄/► Navigate  |  {} Edit  |  {} {}  |  {} Close",
                    select, rst, rst_lbl, back
                )
            } else {
                format!("▲/▼/◄/► Navigate  |  {} Edit  |  {} Close", select, back)
            };
            (hint, theme::TEXT_DIM)
        }
    }

    pub fn on_paint(&mut self, target_dc: *mut std::ffi::c_void, bindings: &ControllerBindings) {
        if self.pending_resize {
            self.pending_resize = false;
            self.apply_pos(self.target_x, self.target_y);
        }
        let mut canvas_slot = self.cached_canvas.take();
        let Some(c) = Canvas::ensure_cached(&mut canvas_slot, target_dc, self.width, self.height) else {
            self.cached_canvas = canvas_slot;
            return;
        };
        self.draw_contents(c, bindings);

        let mut hdr_ok = false;
        if let Some(h) = self.hdr.as_mut() {
            hdr_ok = h.present_bgra(c.bits, self.width, self.height);
            if !hdr_ok {
                // Device lost / TDR / driver reset: drop broken presenter, attempt one clean recreate,
                // else fall back cleanly to WS_EX_LAYERED GDI so the overlay never turns blank/invisible.
                self.hdr = None;
                self.sync_hdr_mode();
                if let Some(h2) = self.hdr.as_mut() {
                    if !self.anim_active {
                        h2.set_opacity(TARGET_ALPHA as f32);
                    }
                    hdr_ok = h2.present_bgra(c.bits, self.width, self.height);
                }
                if !hdr_ok {
                    self.restore_sdr_layered();
                }
            }
        }
        if !hdr_ok {
            unsafe {
                BitBlt(target_dc, 0, 0, self.width, self.height, c.mem_dc, 0, 0, SRCCOPY);
            }
        }
        self.cached_canvas = canvas_slot;
    }

    fn set_slider_from_x(&mut self, idx: usize, x: i32) -> OverlayAction {
        let sr = self.slider_rect(idx);
        let pad = 8.0 * (sr.h / 24.0).max(0.6);
        let left = sr.x + pad;
        let right = (sr.x + sr.w - pad).max(left + 10.0);
        let t = ((x as f32 - left) / (right - left)).clamp(0.0, 1.0) as f64;
        let max_v = if idx == 1 || idx == 3 { 50.0 } else { 100.0 };
        let val = (t * max_v * 10.0).round() / 10.0;
        let cur = self.get_slider_val(idx);
        if (val - cur).abs() < 0.0001 {
            return OverlayAction::None;
        }
        self.set_slider_val(idx, val);
        self.invalidate();
        OverlayAction::SettingsChanged(self.settings.clone())
    }

    pub fn on_mouse_down(&mut self, x: i32, y: i32) -> Vec<OverlayAction> {
        let mut out = Vec::new();
        if !self.mouse_enabled {
            return out;
        }
        self.ctrl_cursor_anchor = None;
        if self.editing_slider || self.slider_reset_backup.is_some() {
            self.editing_slider = false;
            self.slider_reset_backup = None;
            self.invalidate();
        }
        if self.editing_val_idx >= 0 {
            out.push(self.commit_inline_edit());
        }

        // In Move Mode: clicking ✛ exits Move Mode; dragging anywhere else moves the overlay.
        if self.move_mode {
            if Self::hit(self.btn_rect(4), x, y) {
                out.extend(self.set_move_mode(false));
                return out;
            }
            self.dragging_win = true;
            unsafe {
                GetCursorPos(&mut self.drag_start);
            }
            return out;
        }

        // Buttons
        for id in [7, 6, 5, 4] {
            if id == 6 && self.hdr.is_none() {
                continue;
            }
            if Self::hit(self.btn_rect(id), x, y) {
                match id {
                    4 => {
                        out.extend(self.set_move_mode(true));
                        return out;
                    }
                    5 => {
                        let r = self.btn_rect(5);
                        let delta = if (x as f32) < r.x + r.w * 0.5 { -0.05 } else { 0.05 };
                        let a = self.adjust_user_scale(delta, Some(5), true);
                        out.push(a);
                        return out;
                    }
                    6 => {
                        let r = self.btn_rect(6);
                        let delta = if (x as f32) < r.x + r.w * 0.5 { -10.0 } else { 10.0 };
                        let a = self.adjust_hdr_nits(delta, true);
                        out.push(a);
                        return out;
                    }
                    7 => {
                        out.push(self.toggle_shape());
                        return out;
                    }
                    _ => {}
                }
            }
        }

        // Sliders
        for i in 0..4 {
            if !self.is_slider_enabled(i) {
                continue;
            }
            if Self::hit(self.slider_rect(i), x, y) {
                self.focus_index = i as i32;
                self.drag_slider = i as i32;
                out.push(self.set_slider_from_x(i, x));
                self.invalidate();
                return out;
            }
            if Self::hit(self.val_rect(i), x, y) {
                self.open_inline_edit(i as i32);
                return out;
            }
        }

        // Header drag
        if y < self.pi(44) {
            self.dragging_win = true;
            unsafe {
                GetCursorPos(&mut self.drag_start);
            }
        }
        out
    }

    pub fn on_mouse_move(&mut self, x: i32, y: i32) -> OverlayAction {
        if !self.mouse_enabled {
            return OverlayAction::None;
        }
        if self.dragging_win {
            let mut now = POINT { x: 0, y: 0 };
            unsafe {
                GetCursorPos(&mut now);
            }
            let dx = now.x - self.drag_start.x;
            let dy = now.y - self.drag_start.y;
            self.drag_start = now;
            self.move_by(dx, dy);
            return OverlayAction::None;
        }
        if self.drag_slider >= 0 {
            return self.set_slider_from_x(self.drag_slider as usize, x);
        }
        // Ignore mouse hover while actively editing a slider via controller.
        if self.editing_slider {
            return OverlayAction::None;
        }
        // Ignore stationary/synthetic WM_MOUSEMOVE events (including cursor drift right after
        // resize/controller nav) so the mouse never fights controller selection.
        if !self.hwnd.is_null() {
            let mut pt = POINT { x: 0, y: 0 };
            unsafe {
                GetCursorPos(&mut pt);
            }
            if let Some((ax, ay)) = self.ctrl_cursor_anchor {
                if (pt.x - ax).abs() + (pt.y - ay).abs() < 8 {
                    return OverlayAction::None;
                }
                self.ctrl_cursor_anchor = None;
            }
            if (pt.x, pt.y) == self.last_screen_pos {
                return OverlayAction::None;
            }
            self.last_screen_pos = (pt.x, pt.y);
        }
        if (x, y) == self.last_mouse_pos {
            return OverlayAction::None;
        }
        self.last_mouse_pos = (x, y);
        let mut hs = -1;
        let mut hover_row = -1;
        for i in 0..4 {
            if !self.is_slider_enabled(i) {
                continue;
            }
            if Self::hit(self.slider_rect(i), x, y) {
                hs = i as i32;
                hover_row = i as i32;
                break;
            }
            if Self::hit(self.row_rect(i), x, y) {
                hover_row = i as i32;
            }
        }
        let mut hb = -1;
        for id in [7, 6, 5, 4] {
            if id == 6 && self.hdr.is_none() {
                continue;
            }
            if Self::hit(self.btn_rect(id), x, y) {
                hb = id;
                break;
            }
        }
        let mut focus_changed = false;
        if !self.move_mode {
            let new_focus = if hover_row >= 0 {
                hover_row
            } else if Self::is_header_focus(hb) {
                hb
            } else {
                -1
            };
            if new_focus >= 0 {
                self.focused_by_mouse = true;
                if new_focus != self.focus_index {
                    self.editing_slider = false;
                    self.slider_reset_backup = None;
                    self.focus_index = new_focus;
                    focus_changed = true;
                }
            } else if self.focused_by_mouse && self.focus_index >= 0 {
                self.editing_slider = false;
                self.slider_reset_backup = None;
                self.focus_index = -1;
                self.focused_by_mouse = false;
                focus_changed = true;
            }
        }
        if hs != self.hover_slider || hb != self.hover_btn || focus_changed {
            self.hover_slider = hs;
            self.hover_btn = hb;
            self.invalidate();
        }
        OverlayAction::None
    }

    pub fn on_mouse_leave(&mut self) {
        self.tracking_mouse = false;
        self.last_mouse_pos = (-99999, -99999);
        self.last_screen_pos = (-99999, -99999);
        if self.drag_slider >= 0 || self.dragging_win {
            return;
        }
        let mut changed = self.hover_slider != -1 || self.hover_btn != -1;
        self.hover_slider = -1;
        self.hover_btn = -1;
        if self.focused_by_mouse && !self.move_mode && self.focus_index >= 0 {
            self.focus_index = -1;
            self.focused_by_mouse = false;
            changed = true;
        }
        if changed {
            self.invalidate();
        }
    }

    pub fn on_mouse_up(&mut self) {
        if self.dragging_win {
            self.dragging_win = false;
            self.save_position();
        }
        if self.drag_slider >= 0 {
            self.drag_slider = -1;
            self.invalidate();
        }
    }

    pub fn on_right_click(&mut self, x: i32, y: i32) -> OverlayAction {
        if !self.mouse_enabled {
            return OverlayAction::None;
        }
        self.ctrl_cursor_anchor = None;
        if self.editing_slider || self.slider_reset_backup.is_some() {
            self.editing_slider = false;
            self.slider_reset_backup = None;
            self.invalidate();
        }
        if Self::hit(self.btn_rect(4), x, y) {
            self.reset_position(true);
            return OverlayAction::None;
        }
        if self.move_mode {
            return OverlayAction::None;
        }
        if Self::hit(self.btn_rect(5), x, y)
            && self.set_user_scale(crate::core::DEFAULT_OVERLAY_SCALE, Some(5))
        {
            return OverlayAction::ScaleChanged(crate::core::DEFAULT_OVERLAY_SCALE);
        }
        if self.hdr.is_some()
            && Self::hit(self.btn_rect(6), x, y)
            && self.set_hdr_nits(crate::core::DEFAULT_HDR_NITS)
        {
            return OverlayAction::HdrNitsChanged(crate::core::DEFAULT_HDR_NITS);
        }
        OverlayAction::None
    }

    pub fn on_mouse_wheel(&mut self, x: i32, y: i32, delta: i32, shift: bool) -> OverlayAction {
        if !self.mouse_enabled || self.move_mode {
            return OverlayAction::None;
        }
        if Self::hit(self.btn_rect(5), x, y) {
            return self.adjust_user_scale(if delta > 0 { 0.05 } else { -0.05 }, Some(5), false);
        }
        if self.hdr.is_some() && Self::hit(self.btn_rect(6), x, y) {
            let step = if shift { 1.0 } else { 10.0 };
            return self.adjust_hdr_nits(if delta > 0 { step } else { -step }, false);
        }
        for i in 0..4 {
            if !self.is_slider_enabled(i) {
                continue;
            }
            if Self::hit(self.slider_rect(i), x, y) || Self::hit(self.row_rect(i), x, y) {
                let step = if shift { 0.1 } else { 0.5 };
                let max_v = if i == 1 || i == 3 { 50.0 } else { 100.0 };
                let cur = self.get_slider_val(i);
                let next = ((cur + if delta > 0 { step } else { -step }).clamp(0.0, max_v) * 10.0)
                    .round()
                    / 10.0;
                if (next - cur).abs() < 0.0001 {
                    return OverlayAction::None;
                }
                self.set_slider_val(i, next);
                self.invalidate();
                return OverlayAction::SettingsChanged(self.settings.clone());
            }
        }
        OverlayAction::None
    }

    fn open_inline_edit(&mut self, idx: i32) {
        if self.edit_hwnd.is_null() {
            return;
        }
        self.editing_val_idx = idx;
        let vr = self.val_rect(idx as usize);
        let val = format!("{:.1}", self.get_slider_val(idx as usize));
        let w = crate::core::to_wide(&val);
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::SetWindowTextW(self.edit_hwnd, w.as_ptr());
            SetWindowPos(
                self.edit_hwnd,
                std::ptr::null_mut(),
                vr.x as i32 + 3,
                vr.y as i32 + 2,
                vr.w as i32 - 6,
                vr.h as i32 - 4,
                SWP_NOZORDER,
            );
            ShowWindow(self.edit_hwnd, SW_SHOW);
            windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus(self.edit_hwnd);
            SendMessageW(self.edit_hwnd, 0x00B1 /* EM_SETSEL */, 0, -1isize);
        }
        self.invalidate();
    }

    pub fn hide_inline_edit(&mut self) {
        if self.editing_val_idx < 0 {
            return;
        }
        self.editing_val_idx = -1;
        if !self.edit_hwnd.is_null() {
            unsafe {
                ShowWindow(self.edit_hwnd, SW_HIDE);
            }
        }
        self.invalidate();
    }

    pub fn commit_inline_edit(&mut self) -> OverlayAction {
        let idx = self.editing_val_idx;
        if idx < 0 || self.edit_hwnd.is_null() {
            return OverlayAction::None;
        }
        let mut buf = [0u16; 64];
        let len = unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::GetWindowTextW(
                self.edit_hwnd,
                buf.as_mut_ptr(),
                64,
            )
        };
        let raw = String::from_utf16_lossy(&buf[..len.max(0) as usize])
            .trim()
            .replace('%', "")
            .replace(',', ".");
        self.editing_val_idx = -1;
        unsafe {
            ShowWindow(self.edit_hwnd, SW_HIDE);
        }
        if let Ok(parsed) = raw.parse::<f64>() {
            if parsed.is_finite() {
                let max_v = if idx == 1 || idx == 3 { 50.0 } else { 100.0 };
                let clamped = (parsed.clamp(0.0, max_v) * 10.0).round() / 10.0;
                if (clamped - self.get_slider_val(idx as usize)).abs() < 0.0001 {
                    self.invalidate();
                    return OverlayAction::None;
                }
                self.set_slider_val(idx as usize, clamped);
                self.invalidate();
                return OverlayAction::SettingsChanged(self.settings.clone());
            }
        }
        self.invalidate();
        OverlayAction::None
    }

    pub fn ensure_edit_font(&mut self, dpi: u32) {
        let dpi_changed = self.edit_dpi != dpi;
        self.edit_dpi = dpi;
        if self.edit_brush.is_null() {
            self.edit_brush = unsafe { CreateSolidBrush(theme::ELEVATED.to_colorref()) };
        }
        if self.edit_font.is_null()
            || dpi_changed
            || (self.edit_font_scale - self.user_scale).abs() > 0.001
        {
            let old_font = self.edit_font;
            let h = -((9.0 * dpi as f32 / 72.0 * OVERLAY_BASE_SCALE * self.user_scale).round() as i32);
            let face = crate::core::to_wide("Segoe UI");
            let new_font = unsafe {
                CreateFontW(
                    h,
                    0,
                    0,
                    0,
                    400,
                    0,
                    0,
                    0,
                    1,
                    0,
                    0,
                    5,
                    0,
                    face.as_ptr(),
                )
            };
            self.edit_font = new_font;
            self.edit_font_scale = self.user_scale;
            if !self.edit_hwnd.is_null() {
                unsafe {
                    SendMessageW(self.edit_hwnd, WM_SETFONT, self.edit_font as usize, 1);
                }
            }
            if !old_font.is_null() {
                unsafe {
                    DeleteObject(old_font);
                }
            }
        }
    }

    pub fn release_canvas(&mut self) {
        self.cached_canvas = None;
    }

    pub fn invalidate(&self) {
        if !self.hwnd.is_null() {
            unsafe {
                windows_sys::Win32::Graphics::Gdi::InvalidateRect(self.hwnd, std::ptr::null(), 0);
            }
        }
    }
}

impl Drop for OverlayState {
    fn drop(&mut self) {
        self.cached_canvas = None;
        unsafe {
            if !self.edit_font.is_null() {
                DeleteObject(self.edit_font);
            }
            if !self.edit_brush.is_null() {
                DeleteObject(self.edit_brush);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spatial_nav_and_ab_select() {
        let mut ov = OverlayState::new(1.0);
        // Starts with nothing selected; header cycles [7, 5, 4].
        assert_eq!(ov.focus_index, -1);
        assert!(!ov.editing_slider);
        assert!(!ov.can_undo());
        ov.adjust_focused(5.0);
        assert!((ov.settings.left_anti_dz - 0.0).abs() < 0.001);
        // Both Buffers are disabled when their Anti-DZ is 0.0%
        assert!(!ov.is_slider_enabled(1));
        assert!(!ov.is_slider_enabled(3));
        assert!(!ov.has_nonzero_settings());

        // 2D grid browsing: Down from idle focuses Left Anti-DZ (0); Left/Right jumps between columns (0 <-> 2).
        ov.move_focus_vertical(1);
        assert_eq!(ov.focus_index, 0);
        ov.move_focus_vertical(1); // Left Buffer disabled -> stays on 0
        assert_eq!(ov.focus_index, 0);
        ov.move_focus_horizontal(1); // jump Right to Right Anti-DZ (2)
        assert_eq!(ov.focus_index, 2);
        ov.move_focus_horizontal(-1); // jump Left back to Left Anti-DZ (0)
        assert_eq!(ov.focus_index, 0);

        // Up from Left stick (0) lands on leftmost header button (7); Down returns to Left stick (0).
        ov.move_focus_vertical(-1);
        assert_eq!(ov.focus_index, 7);
        ov.move_focus_horizontal(1); // 7 -> 5
        assert_eq!(ov.focus_index, 5);
        ov.move_focus_horizontal(1); // 5 -> 4
        assert_eq!(ov.focus_index, 4);
        ov.move_focus_vertical(1); // remembered Left col -> 0
        assert_eq!(ov.focus_index, 0);

        // Up from Right stick (2) lands on rightmost header button (4); Down returns to Right stick (2).
        ov.move_focus_horizontal(1); // 0 -> 2
        assert_eq!(ov.focus_index, 2);
        ov.move_focus_vertical(-1);
        assert_eq!(ov.focus_index, 4);
        ov.move_focus_vertical(1); // remembered Right col -> 2
        assert_eq!(ov.focus_index, 2);

        // Browsing mode ignores adjust_focused until A / ✕ enters edit mode.
        ov.adjust_focused(15.0);
        assert!((ov.settings.right_anti_dz - 0.0).abs() < 0.001);
        ov.visible = true;
        ov.press_focused();
        assert!(ov.editing_slider);
        assert!(ov.is_editing_slider());
        // Vertical & horizontal nav are locked while editing.
        ov.move_focus_vertical(1);
        ov.move_focus_horizontal(-1);
        assert_eq!(ov.focus_index, 2);
        ov.adjust_focused(15.0);
        assert!(ov.is_slider_enabled(3));
        assert!(ov.has_nonzero_settings());
        assert!(!ov.can_undo());

        // Single-bar Reset <-> Undo inside edit mode on Right Buffer (3) leaves Right Anti-DZ intact.
        ov.press_focused(); // exit edit on 2
        assert!(!ov.editing_slider);
        ov.move_focus_vertical(1); // 2 -> 3
        assert_eq!(ov.focus_index, 3);
        ov.press_focused(); // enter edit on 3
        assert!(ov.editing_slider);
        ov.adjust_focused(19.5);
        assert!((ov.settings.right_buffer - 19.5).abs() < 0.001);
        ov.adjust_focused(0.1);
        assert!((ov.settings.right_buffer - 19.6).abs() < 0.001);
        ov.adjust_focused(500.0);
        assert!((ov.settings.right_buffer - 50.0).abs() < 0.001);
        // Y / △ resets only Right Buffer (3); Right Anti-DZ (2) stays 15.0%.
        ov.reset_focused(std::ptr::null_mut());
        assert!((ov.settings.right_buffer - 0.0).abs() < 0.001);
        assert!((ov.settings.right_anti_dz - 15.0).abs() < 0.001);
        assert!(ov.can_undo_active_slider());
        // Pressing Y / △ again restores Right Buffer (3) to 50.0%.
        ov.reset_focused(std::ptr::null_mut());
        assert!((ov.settings.right_buffer - 50.0).abs() < 0.001);
        assert!(!ov.can_undo_active_slider());
        // Exiting edit mode clears single-bar undo and lets Left jump to Left Anti-DZ (0) since Left Buffer (1) is disabled.
        ov.press_focused();
        assert!(!ov.editing_slider);
        ov.move_focus_horizontal(-1); // 3 -> 0 (Left Buffer disabled)
        assert_eq!(ov.focus_index, 0);

        // Editing Anti-DZ (2) then Reset <-> Undo restores BOTH Anti-DZ and its auto-zeroed Buffer.
        ov.move_focus_horizontal(1); // 0 -> 2
        ov.press_focused();
        ov.reset_focused(std::ptr::null_mut());
        assert!((ov.settings.right_anti_dz - 0.0).abs() < 0.001);
        assert!((ov.settings.right_buffer - 0.0).abs() < 0.001);
        assert!(ov.can_undo_active_slider());
        ov.reset_focused(std::ptr::null_mut());
        assert!((ov.settings.right_anti_dz - 15.0).abs() < 0.001);
        assert!((ov.settings.right_buffer - 50.0).abs() < 0.001);
        ov.exit_slider_edit();

        // Up from Right Anti-DZ (2) into header (4), cycles [4 -> 7 -> 5 -> 4].
        ov.move_focus_vertical(-1);
        assert_eq!(ov.focus_index, 4);
        ov.move_focus_vertical(-1);
        assert_eq!(ov.focus_index, 4);
        ov.move_focus_horizontal(1);
        assert_eq!(ov.focus_index, 7);
        ov.move_focus_horizontal(1);
        assert_eq!(ov.focus_index, 5);
        ov.move_focus_horizontal(1);
        assert_eq!(ov.focus_index, 4);
        // Adjust does nothing while on header.
        ov.adjust_focused(-5.0);
        assert!((ov.settings.right_buffer - 50.0).abs() < 0.001);

        // Move mode blocks all input including sticks (1); overlay open blocks ALL buttons+triggers (2, sticks live!).
        ov.visible = false;
        assert_eq!(ov.block_mode(), 0);
        ov.visible = true;
        assert_eq!(ov.block_mode(), 2);
        ov.set_move_mode(true);
        assert!(ov.should_block_game_input());
        assert_eq!(ov.block_mode(), 1);
        ov.set_move_mode(false);
        assert!(!ov.should_block_game_input());
        assert_eq!(ov.block_mode(), 2);

        // A on brightness button (6) is a no-op when HDR is inactive (ov.hdr is None).
        ov.focus_index = 6;
        ov.hdr_nits = 500.0;
        ov.press_focused();
        assert!((ov.hdr_nits - 500.0).abs() < 0.001);

        // Set Left stick values (12.0, 4.0) while browsing & editing, then test global Reset all <-> Undo.
        ov.focus_index = 0;
        ov.press_focused();
        ov.adjust_focused(12.0);
        ov.press_focused();
        ov.move_focus_vertical(1); // 0 -> 1 (enabled now)
        assert_eq!(ov.focus_index, 1);
        ov.press_focused();
        ov.adjust_focused(4.0);
        ov.press_focused();
        // Horizontal jump between enabled Buffers (1 <-> 3) works cleanly!
        ov.move_focus_horizontal(1);
        assert_eq!(ov.focus_index, 3);
        ov.move_focus_horizontal(-1);
        assert_eq!(ov.focus_index, 1);
        // Y / △ while browsing resets ALL 4 sliders to 0.0%.
        ov.reset_focused(std::ptr::null_mut());
        assert!(!ov.has_nonzero_settings());
        assert!((ov.settings.left_anti_dz + ov.settings.left_buffer + ov.settings.right_anti_dz + ov.settings.right_buffer).abs() < 0.001);
        assert!(!ov.is_slider_enabled(1));
        assert!(!ov.is_slider_enabled(3));
        assert!(ov.can_undo());
        // Pressing Y / △ again restores all 4 values & clears can_undo().
        ov.reset_focused(std::ptr::null_mut());
        assert!(!ov.can_undo());
        assert!((ov.settings.left_anti_dz - 12.0).abs() < 0.001);
        assert!((ov.settings.left_buffer - 4.0).abs() < 0.001);
        assert!((ov.settings.right_anti_dz - 15.0).abs() < 0.001);
        assert!((ov.settings.right_buffer - 50.0).abs() < 0.001);
        assert!(ov.is_slider_enabled(1));
        assert!(ov.is_slider_enabled(3));

        // Making a new slider edit after Reset clears reset_backup so Undo disappears.
        ov.reset_all_sliders();
        assert!(ov.can_undo());
        ov.focus_index = 0;
        ov.press_focused();
        ov.adjust_focused(5.0);
        assert!(!ov.can_undo());
        ov.exit_slider_edit();
        // adjust_focused ignores a directly targeted disabled slider even if editing_slider is forced true.
        ov.reset_all_sliders();
        ov.focus_index = 1;
        ov.editing_slider = true;
        ov.adjust_focused(5.0);
        assert!((ov.settings.left_buffer - 0.0).abs() < 0.001);
    }

    #[test]
    fn disabled_buffer_mouse_and_reset_edge_cases() {
        let mut ov = OverlayState::new(1.0);
        // Phantom .ini: Buffer > 0 while Anti-DZ == 0
        ov.settings.left_anti_dz = 0.0;
        ov.settings.left_buffer = 5.0;
        ov.focus_index = 1;
        assert!(!ov.has_nonzero_settings());
        ov.sanitize_state();
        assert!((ov.settings.left_buffer - 0.0).abs() < 0.001);
        assert_eq!(ov.focus_index, 0);

        // Mouse interactions on disabled Buffer row/val are completely ignored
        ov.focus_index = -1;
        let s1 = ov.slider_rect(1);
        let v1 = ov.val_rect(1);
        let sx = (s1.x + s1.w * 0.5) as i32;
        let sy = (s1.y + s1.h * 0.5) as i32;
        ov.on_mouse_move(sx, sy);
        assert_eq!(ov.focus_index, -1);
        assert_eq!(ov.hover_slider, -1);
        ov.on_mouse_down(sx, sy);
        ov.on_mouse_down((v1.x + 5.0) as i32, (v1.y + 5.0) as i32);
        ov.on_mouse_wheel(sx, sy, 120, false);
        ov.on_right_click(sx, sy);
        assert!((ov.settings.left_buffer - 0.0).abs() < 0.001);
        assert!(!ov.is_inline_editing());
        assert!(!ov.can_undo());

        // Normal slider drag & wheel edits do NOT show Undo reset button
        ov.settings.left_anti_dz = 25.0;
        let s0 = ov.slider_rect(0);
        let left = s0.x + 8.0;
        let w = s0.w - 16.0;
        let x25 = (left + 0.25 * w).round() as i32;
        let x50 = (left + 0.50 * w).round() as i32;
        let y0 = (s0.y + s0.h * 0.5) as i32;
        ov.on_mouse_down(x25, y0);
        ov.on_mouse_move(x50, y0);
        ov.on_mouse_up();
        ov.on_mouse_wheel(x50, y0, 120, false);
        assert!(!ov.can_undo());

        // Right-click on slider does NOT reset (only Y / △ resets all)
        let before = ov.settings.left_anti_dz;
        ov.on_right_click(x25, y0);
        assert!((ov.settings.left_anti_dz - before).abs() < 0.001);
        assert!(!ov.can_undo());

        // Reset via Y sets can_undo(); pressing reset_focused() again restores exact value & clears can_undo().
        ov.reset_all_sliders();
        assert!(ov.can_undo());
        assert!((ov.settings.left_anti_dz - 0.0).abs() < 0.001);
        ov.reset_focused(std::ptr::null_mut());
        assert!((ov.settings.left_anti_dz - before).abs() < 0.001);
        assert!(!ov.can_undo());

        // clear_undo wipes backup cleanly.
        ov.reset_all_sliders();
        assert!(ov.can_undo());
        ov.clear_undo();
        assert!(!ov.can_undo());

        // Header button layout has zero horizontal overlaps at 1.0x and 1.5x DPI
        for scale in [1.0f32, 1.5f32] {
            let o = OverlayState::new(scale);
            let b7 = o.btn_rect(7); // SDR Shape slot (o.hdr is None -> x=602)
            let b6 = o.btn_rect(6); // HDR slot (x=602)
            let b5 = o.btn_rect(5); // Resize slot (x=644)
            let b4 = o.btn_rect(4); // Move slot (flush right at 720)
            assert!(b7.x + b7.w < b5.x);
            assert!(b6.x + b6.w < b5.x);
            assert!(b5.x + b5.w < b4.x);
            assert!(b4.x + b4.w <= o.width as f32);
        }
        assert_eq!(OverlayState::sun_fill_pct(53.0), 0);
        assert_eq!(OverlayState::sun_fill_pct(203.0), 40);
        assert_eq!(OverlayState::sun_fill_pct(1003.0), 100);
        assert!(OverlayState::sun_fill_pct(500.0) > OverlayState::sun_fill_pct(203.0));
    }

    #[test]
    fn overlay_resize_button_mouse_controller_and_bounds() {
        let mut ov = OverlayState::new(1.25);
        assert!((ov.user_scale - 1.0).abs() < 0.001);
        assert_eq!(ov.width, (OVERLAY_BASE_W as f32 * 1.25 * OVERLAY_BASE_SCALE).round() as i32);

        // Mouse click right half of Resize button (5) grows +5%; left half shrinks -5%
        let r5 = ov.btn_rect(5);
        let acts = ov.on_mouse_down((r5.x + r5.w * 0.75) as i32, (r5.y + r5.h * 0.5) as i32);
        assert!(matches!(acts.last(), Some(OverlayAction::ScaleChanged(s)) if (*s - 1.05).abs() < 0.001));
        assert_eq!(ov.width, (OVERLAY_BASE_W as f32 * 1.25 * OVERLAY_BASE_SCALE * 1.05f32).round() as i32);

        let r5b = ov.btn_rect(5);
        let acts = ov.on_mouse_down((r5b.x + r5b.w * 0.25) as i32, (r5b.y + r5b.h * 0.5) as i32);
        assert!(matches!(acts.last(), Some(OverlayAction::ScaleChanged(s)) if (*s - 1.00).abs() < 0.001));

        // Scroll up grows +5%, right-click resets to 100%
        let r5c = ov.btn_rect(5);
        let a = ov.on_mouse_wheel((r5c.x + r5c.w * 0.5) as i32, (r5c.y + r5c.h * 0.5) as i32, 120, false);
        assert!(matches!(a, OverlayAction::ScaleChanged(s) if (s - 1.05).abs() < 0.001));
        let r5d = ov.btn_rect(5);
        let a = ov.on_right_click((r5d.x + r5d.w * 0.5) as i32, (r5d.y + r5d.h * 0.5) as i32);
        assert!(matches!(a, OverlayAction::ScaleChanged(s) if (s - 1.00).abs() < 0.001));

        // Clamping + NaN safety + controller A/✕ (+20% wrap) and X/☐ (-20% wrap), and Y resets to 100%.
        assert!(ov.set_user_scale(99.0, None));
        assert!((ov.user_scale - crate::core::MAX_OVERLAY_SCALE).abs() < 0.001);
        ov.focus_index = 5;
        let acts = ov.press_focused(); // 160% + 20% wraps -> 60%
        assert!(matches!(acts.last(), Some(OverlayAction::ScaleChanged(s)) if (*s - 0.60).abs() < 0.001));
        assert!((ov.user_scale - 0.60).abs() < 0.001);
        let acts = ov.secondary_press_focused(); // 60% - 20% wraps -> 160%
        assert!(matches!(acts.last(), Some(OverlayAction::ScaleChanged(s)) if (*s - 1.60).abs() < 0.001));
        assert!((ov.user_scale - 1.60).abs() < 0.001);
        let acts = ov.secondary_press_focused(); // 160% - 20% -> 140%
        assert!(matches!(acts.last(), Some(OverlayAction::ScaleChanged(s)) if (*s - 1.40).abs() < 0.001));
        let acts = ov.press_focused(); // 140% + 20% -> 160%
        assert!(matches!(acts.last(), Some(OverlayAction::ScaleChanged(s)) if (*s - 1.60).abs() < 0.001));
        let a = ov.reset_focused(std::ptr::null_mut());
        assert!(matches!(a, OverlayAction::ScaleChanged(s) if (s - 1.0).abs() < 0.001));
        assert!((crate::core::normalize_overlay_scale(f32::NAN) - 1.0).abs() < 0.001);
        assert!((crate::core::normalize_overlay_scale(f32::INFINITY) - 1.0).abs() < 0.001);
    }

    #[test]
    fn tap_wraps_from_max_to_min_while_hold_clamps() {
        // HDR nits: intermediate steps clamp first; single taps wrap BOTH ends (1003 <-> 53); hold clamps.
        assert!((step_hdr_nits(998.0, 10.0, true) - 1003.0).abs() < 0.01);
        assert!((step_hdr_nits(1003.0, 10.0, true) - 53.0).abs() < 0.01);
        assert!((step_hdr_nits(1003.0, 50.0, true) - 53.0).abs() < 0.01);
        assert!((step_hdr_nits(1003.0, 1.0, true) - 53.0).abs() < 0.01);
        assert!((step_hdr_nits(1003.0, 10.0, false) - 1003.0).abs() < 0.01);
        assert!((step_hdr_nits(1003.0, 50.0, false) - 1003.0).abs() < 0.01);
        assert!((step_hdr_nits(53.0, -10.0, true) - 1003.0).abs() < 0.01);
        assert!((step_hdr_nits(53.0, -50.0, true) - 1003.0).abs() < 0.01);
        assert!((step_hdr_nits(53.0, -50.0, false) - 53.0).abs() < 0.01);

        // Full loop from both ends using ±50 nits always passes through default 203 nits.
        let mut n = crate::core::MIN_HDR_NITS;
        let mut hit_default_up = false;
        for _ in 0..25 {
            n = step_hdr_nits(n, 50.0, true);
            if (n - crate::core::DEFAULT_HDR_NITS).abs() < 0.01 {
                hit_default_up = true;
            }
        }
        assert!(hit_default_up, "HDR +50 loop from MIN must pass through 203");
        let mut n = crate::core::MAX_HDR_NITS;
        let mut hit_default_down = false;
        for _ in 0..25 {
            n = step_hdr_nits(n, -50.0, true);
            if (n - crate::core::DEFAULT_HDR_NITS).abs() < 0.01 {
                hit_default_down = true;
            }
        }
        assert!(hit_default_down, "HDR -50 loop from MAX must pass through 203");

        // Overlay scale: intermediate steps clamp first; single taps wrap BOTH ends (1.60 <-> 0.60); hold clamps.
        assert!((step_overlay_scale(1.55, 0.10, true) - 1.60).abs() < 0.001);
        assert!((step_overlay_scale(1.60, 0.20, true) - 0.60).abs() < 0.001);
        assert!((step_overlay_scale(1.60, 0.10, true) - 0.60).abs() < 0.001);
        assert!((step_overlay_scale(1.60, 0.05, true) - 0.60).abs() < 0.001);
        assert!((step_overlay_scale(1.60, 0.10, false) - 1.60).abs() < 0.001);
        assert!((step_overlay_scale(1.60, 0.05, false) - 1.60).abs() < 0.001);
        assert!((step_overlay_scale(0.65, -0.10, true) - 0.60).abs() < 0.001);
        assert!((step_overlay_scale(0.60, -0.20, true) - 1.60).abs() < 0.001);
        assert!((step_overlay_scale(0.60, -0.05, true) - 1.60).abs() < 0.001);
        assert!((step_overlay_scale(0.60, -0.10, false) - 0.60).abs() < 0.001);

        // Full loop from both ends using ±20% always passes through default 100%.
        let mut s = crate::core::MIN_OVERLAY_SCALE;
        let mut hit_scale_up = false;
        for _ in 0..8 {
            s = step_overlay_scale(s, 0.20, true);
            if (s - crate::core::DEFAULT_OVERLAY_SCALE).abs() < 0.001 {
                hit_scale_up = true;
            }
        }
        assert!(hit_scale_up, "Scale +20% loop from MIN must pass through 100%");
        let mut s = crate::core::MAX_OVERLAY_SCALE;
        let mut hit_scale_down = false;
        for _ in 0..8 {
            s = step_overlay_scale(s, -0.20, true);
            if (s - crate::core::DEFAULT_OVERLAY_SCALE).abs() < 0.001 {
                hit_scale_down = true;
            }
        }
        assert!(hit_scale_down, "Scale -20% loop from MAX must pass through 100%");

        // End-to-end on OverlayState for Resize button
        let mut ov = OverlayState::new(1.0);
        ov.set_user_scale(crate::core::MAX_OVERLAY_SCALE, None);
        assert!(matches!(ov.adjust_user_scale(0.10, None, false), OverlayAction::None));
        assert!((ov.user_scale - 1.60).abs() < 0.001);
        let a = ov.adjust_user_scale(0.05, None, true);
        assert!(matches!(a, OverlayAction::ScaleChanged(s) if (s - 0.60).abs() < 0.001));
        let (mw, mh) = ov.max_hdr_dims();
        assert!(mw >= ov.width && mh >= ov.height);
        ov.set_user_scale(crate::core::MAX_OVERLAY_SCALE, None);
        let (mw2, mh2) = ov.max_hdr_dims();
        assert!(mw2 >= ov.width && mh2 >= ov.height);
        ov.pending_resize = true;
        ov.visible = true;
        ov.hide_animated();
        assert!(!ov.pending_resize);
    }

    #[test]
    fn footer_hint_uses_playstation_glyphs() {
        let b = ControllerBindings::default();
        let mut ov = OverlayState::new(1.0);
        ov.pad_style = PadStyle::PlayStation5;
        ov.focus_index = 0;
        let (browse_hint, _) = ov.footer_hint(&b);
        assert!(browse_hint.contains("Navigate"));
        assert!(browse_hint.contains("✕ Edit"));
        assert!(browse_hint.contains("△ Reset all"));
        assert!(!browse_hint.contains("☐"));
        assert!(browse_hint.contains("○ Close"));

        ov.editing_slider = true;
        let (edit_hint, _) = ov.footer_hint(&b);
        assert!(edit_hint.contains("L1/R1"));
        assert!(edit_hint.contains("L2/R2"));
        assert!(edit_hint.contains("△ Reset"));
        assert!(edit_hint.contains("✕ Done"));
        assert!(edit_hint.contains("○ Close"));
        ov.editing_slider = false;

        ov.focus_index = 4;
        let (move_btn_hint, _) = ov.footer_hint(&b);
        assert!(move_btn_hint.contains("✕ Move"));
        assert!(move_btn_hint.contains("△ Reset"));
        assert!(!move_btn_hint.contains("Reset pos"));
        assert!(move_btn_hint.contains("○ /"));

        ov.move_mode = true;
        let (mm_hint, _) = ov.footer_hint(&b);
        assert!(mm_hint.contains("✕ / ○ Lock & save"));
        assert!(mm_hint.contains("△ Reset"));
        assert!(!mm_hint.contains("Reset pos"));
    }

    #[test]
    fn shape_button_toggles_circle_and_cross_via_mouse_and_controller() {
        let b = ControllerBindings::default();
        let mut ov = OverlayState::new(1.0);
        assert_eq!(ov.settings.shape, "circle");
        assert!(!ov.is_axial_shape());

        // Clicking button 7 toggles circle -> cross -> circle and emits SettingsChanged.
        let r7 = ov.btn_rect(7);
        let cx = (r7.x + r7.w * 0.5) as i32;
        let cy = (r7.y + r7.h * 0.5) as i32;
        let acts = ov.on_mouse_down(cx, cy);
        assert!(matches!(acts.last(), Some(OverlayAction::SettingsChanged(s)) if s.shape == "cross"));
        assert!(ov.is_axial_shape());

        let acts = ov.on_mouse_down(cx, cy);
        assert!(matches!(acts.last(), Some(OverlayAction::SettingsChanged(s)) if s.shape == "circle"));
        assert!(!ov.is_axial_shape());

        // Right-click on button 7 does NOT reset (no Reset option on Circle / Cross / Square).
        ov.settings.shape = String::new();
        assert!(!ov.is_axial_shape());
        ov.settings.shape = "unknown".to_string();
        assert!(!ov.is_axial_shape());
        ov.settings.shape = "circle".to_string();
        assert!(matches!(ov.on_right_click(cx, cy), OverlayAction::None));
        ov.settings.shape = "square".to_string();
        assert!(ov.is_axial_shape());
        assert!(matches!(ov.on_right_click(cx, cy), OverlayAction::None));
        assert!(ov.is_axial_shape());

        // Controller focus on 7: A toggles, Y does nothing, hints never show Reset.
        ov.settings.shape = "circle".to_string();
        ov.focus_index = 7;
        ov.focused_by_mouse = false;
        let (h_circle_pad, _) = ov.footer_hint(&b);
        assert!(h_circle_pad.contains("Cross / Square"));
        assert!(!h_circle_pad.contains("Reset"));
        let acts = ov.press_focused();
        assert!(matches!(acts.last(), Some(OverlayAction::SettingsChanged(s)) if s.shape == "cross"));
        let (h_cross_pad, _) = ov.footer_hint(&b);
        assert!(h_cross_pad.contains("Circle"));
        assert!(!h_cross_pad.contains("Reset"));
        assert!(matches!(ov.reset_focused(std::ptr::null_mut()), OverlayAction::None));
        assert!(ov.is_axial_shape());
        assert!(!ov.footer_layout(&b).iter().any(|it| it.label.contains("Reset")));

        // PlayStation glyphs on button 7 hint stay controller-based even when focused_by_mouse == true.
        ov.settings.shape = "circle".to_string();
        ov.pad_style = PadStyle::PlayStation5;
        let (h_ps, _) = ov.footer_hint(&b);
        assert!(h_ps.contains("✕ Cross / Square"));
        ov.focused_by_mouse = true;
        let (h_mouse_circle, _) = ov.footer_hint(&b);
        assert!(h_mouse_circle.contains("✕ Cross / Square"));
        assert!(!h_mouse_circle.contains("Click"));
        ov.toggle_shape();
        let (h_mouse_axial, _) = ov.footer_hint(&b);
        assert!(h_mouse_axial.contains("✕ Circle"));
        assert!(!h_mouse_axial.contains("Reset"));
        assert!(!h_mouse_axial.contains("Click"));
    }

    #[test]
    fn visual_footer_layout_covers_xbox_ps5_custom_and_states() {
        let mut b = ControllerBindings::default();
        let mut ov = OverlayState::new(1.0);
        ov.focus_index = 0;

        // Browsing sliders on Xbox uses a 4-item single compact row.
        let browse = ov.footer_layout(&b);
        assert_eq!(browse.len(), 4);
        assert_eq!(browse[0].glyphs, vec![PromptGlyph::DpadAll]);
        assert_eq!(browse[0].label, "Navigate");
        assert_eq!(browse[1].glyphs, vec![PromptGlyph::FaceA(PadStyle::Xbox)]);
        assert_eq!(browse[1].label, "Edit");
        assert_eq!(browse[2].glyphs, vec![PromptGlyph::FaceY(PadStyle::Xbox)]);
        assert_eq!(browse[2].label, "Reset all");
        assert_eq!(browse[3].glyphs, vec![PromptGlyph::FaceB(PadStyle::Xbox)]);
        assert_eq!(browse[3].label, "Close");

        // Editing sliders on Xbox shows Adjust, ±5%, ±0.1%, Reset, A Done, B Close.
        ov.editing_slider = true;
        let items = ov.footer_layout(&b);
        assert_eq!(items.len(), 6);
        assert_eq!(items[0].glyphs, vec![PromptGlyph::DpadHoriz]);
        assert_eq!(items[0].label, "Adjust");
        assert_eq!(
            items[1].glyphs,
            vec![
                PromptGlyph::BumperLeft(PadStyle::Xbox),
                PromptGlyph::BumperRight(PadStyle::Xbox)
            ]
        );
        assert_eq!(items[1].label, "±5%");
        assert_eq!(
            items[2].glyphs,
            vec![
                PromptGlyph::TriggerLeft(PadStyle::Xbox),
                PromptGlyph::TriggerRight(PadStyle::Xbox)
            ]
        );
        assert_eq!(items[2].label, "±0.1%");
        assert_eq!(items[3].glyphs, vec![PromptGlyph::FaceY(PadStyle::Xbox)]);
        assert_eq!(items[3].label, "Reset");
        assert_eq!(items[4].glyphs, vec![PromptGlyph::FaceA(PadStyle::Xbox)]);
        assert_eq!(items[4].label, "Done");
        assert_eq!(items[5].glyphs, vec![PromptGlyph::FaceB(PadStyle::Xbox)]);
        assert_eq!(items[5].label, "Close");

        // PlayStation 5 switches every badge style automatically in edit mode.
        ov.pad_style = PadStyle::PlayStation5;
        let ps = ov.footer_layout(&b);
        assert_eq!(ps.len(), 6);
        assert_eq!(ps[1].glyphs, vec![PromptGlyph::BumperLeft(PadStyle::PlayStation5), PromptGlyph::BumperRight(PadStyle::PlayStation5)]);
        assert_eq!(ps[2].glyphs, vec![PromptGlyph::TriggerLeft(PadStyle::PlayStation5), PromptGlyph::TriggerRight(PadStyle::PlayStation5)]);
        assert_eq!(ps[3].glyphs, vec![PromptGlyph::FaceY(PadStyle::PlayStation5)]);
        assert_eq!(ps[4].glyphs, vec![PromptGlyph::FaceA(PadStyle::PlayStation5)]);
        assert_eq!(ps[4].label, "Done");
        assert_eq!(ps[5].glyphs, vec![PromptGlyph::FaceB(PadStyle::PlayStation5)]);
        assert_eq!(ps[5].label, "Close");

        // Single-bar Reset flips to Undo while editing; exiting restores browsing footer.
        ov.settings.left_anti_dz = 20.0;
        ov.reset_single_slider(0);
        assert!(ov.can_undo_active_slider());
        let ps_s_undo = ov.footer_layout(&b);
        assert_eq!(ps_s_undo[3].label, "Undo");
        ov.reset_single_slider(0);
        assert!((ov.settings.left_anti_dz - 20.0).abs() < 0.001);
        ov.editing_slider = false;

        // When can_undo() is true while browsing, Reset all flips to Undo on sliders and appears on idle.
        ov.reset_all_sliders();
        assert!(ov.can_undo());
        let ps_undo = ov.footer_layout(&b);
        assert_eq!(ps_undo[2].glyphs, vec![PromptGlyph::FaceY(PadStyle::PlayStation5)]);
        assert_eq!(ps_undo[2].label, "Undo");
        let (ps_undo_hint, _) = ov.footer_hint(&b);
        assert!(ps_undo_hint.contains("△ Undo"));
        ov.focus_index = -1;
        let idle_undo = ov.footer_layout(&b);
        assert!(idle_undo.iter().any(|it| it.label == "Undo" && it.glyphs == vec![PromptGlyph::FaceY(PadStyle::PlayStation5)]));
        let (idle_undo_hint, _) = ov.footer_hint(&b);
        assert!(idle_undo_hint.contains("△ Undo"));
        ov.clear_undo();

        // Hovering header buttons with mouse NEVER shows Click / Scroll / Right-click pills.
        ov.focused_by_mouse = true;
        for idx in [5, 6, 7] {
            ov.focus_index = idx;
            let row = ov.footer_layout(&b);
            for item in &row {
                for g in &item.glyphs {
                    if let PromptGlyph::Pill(s) = g {
                        assert!(
                            !s.contains("Click") && !s.contains("Scroll") && !s.contains("Right-click"),
                            "unexpected mouse pill {s:?} on focus_index={idx}"
                        );
                    }
                }
            }
            let (h, _) = ov.footer_hint(&b);
            assert!(!h.contains("Click") && !h.contains("Scroll") && !h.contains("Right-click"));
        }
        ov.focused_by_mouse = false;

        // Move mode and Move button use "Reset" (not "Reset pos") and show all 4 PS5 face glyphs across states.
        ov.focus_index = 4;
        let mv_btn = ov.footer_layout(&b);
        assert!(mv_btn.iter().any(|it| it.label == "Reset" && it.glyphs == vec![PromptGlyph::FaceY(PadStyle::PlayStation5)]));
        assert!(mv_btn.iter().any(|it| it.label == "Move" && it.glyphs == vec![PromptGlyph::FaceA(PadStyle::PlayStation5)]));
        assert!(!mv_btn.iter().any(|it| it.label.contains("Reset pos")));
        ov.move_mode = true;
        let mm = ov.footer_layout(&b);
        assert!(mm.iter().any(|it| it.label == "Reset" && it.glyphs == vec![PromptGlyph::FaceY(PadStyle::PlayStation5)]));
        assert!(mm.iter().any(|it| it.label == "Lock & save" && it.glyphs == vec![PromptGlyph::FaceA(PadStyle::PlayStation5), PromptGlyph::FaceB(PadStyle::PlayStation5)]));
        assert!(!mm.iter().any(|it| it.label.contains("Reset pos")));
        ov.move_mode = false;

        // Custom keyboard rebind renders cleanly as a Pill glyph; unbound hides item.
        ov.focus_index = 0;
        b.reset = 0;
        b.set_key(PadAction::Reset, 0x08); // Backspace
        let kb = ov.footer_layout(&b);
        assert_eq!(kb[2].glyphs, vec![PromptGlyph::Pill("Backspace".to_string())]);
        b.set_key(PadAction::Reset, 0);
        let ub = ov.footer_layout(&b);
        assert_eq!(ub.len(), 3);
        assert_eq!(ub[2].label, "Close");

        // Resize (5) and HDR (6) include X/A quick-step badges on both Xbox and PS5; Shape (7) has no Reset.
        ov.pad_style = PadStyle::Xbox;
        ov.focus_index = 5;
        let rz_x = ov.footer_layout(&b);
        assert!(rz_x.iter().any(|it| it.label == "±20%" && it.glyphs == vec![PromptGlyph::FaceX(PadStyle::Xbox), PromptGlyph::FaceA(PadStyle::Xbox)]));
        ov.focus_index = 6;
        let hdr_x = ov.footer_layout(&b);
        assert!(hdr_x.iter().any(|it| it.label == "±50" && it.glyphs == vec![PromptGlyph::FaceX(PadStyle::Xbox), PromptGlyph::FaceA(PadStyle::Xbox)]));
        ov.pad_style = PadStyle::PlayStation5;
        ov.focus_index = 5;
        let rz_ps = ov.footer_layout(&b);
        assert!(rz_ps.iter().any(|it| it.label == "±20%" && it.glyphs == vec![PromptGlyph::FaceX(PadStyle::PlayStation5), PromptGlyph::FaceA(PadStyle::PlayStation5)]));
        ov.focus_index = 6;
        let hdr_ps = ov.footer_layout(&b);
        assert!(hdr_ps.iter().any(|it| it.label == "±50" && it.glyphs == vec![PromptGlyph::FaceX(PadStyle::PlayStation5), PromptGlyph::FaceA(PadStyle::PlayStation5)]));
        ov.focus_index = 7;
        ov.settings.shape = "cross".to_string();
        assert!(!ov.footer_layout(&b).iter().any(|it| it.label.contains("Reset")));

        // Mouse hover does NOT steal focus while actively editing a slider via controller.
        ov.focus_index = 0;
        ov.editing_slider = true;
        let r5 = ov.btn_rect(5);
        ov.on_mouse_move((r5.x + r5.w * 0.5) as i32, (r5.y + r5.h * 0.5) as i32);
        assert_eq!(ov.focus_index, 0);
        assert!(ov.editing_slider);
        // Clicking header button or empty area clears editing_slider so mouse regains control.
        ov.on_mouse_down(5, 100);
        assert!(!ov.editing_slider);
        ov.on_mouse_move((r5.x + r5.w * 0.5) as i32, (r5.y + r5.h * 0.5) as i32);
        assert_eq!(ov.focus_index, 5);
        ov.editing_slider = true;
        ov.on_right_click(5, 100);
        assert!(!ov.editing_slider);

        // When any action (e.g. jump_minus) is bound to BTN_X, Resize/HDR footer drops FaceX and shows +20% / +50.
        let mut bx = ControllerBindings::default();
        bx.jump_minus = crate::bindings::pad_mask::BTN_X;
        ov.pad_style = PadStyle::Xbox;
        ov.focus_index = 5;
        let rz_bx = ov.footer_layout(&bx);
        assert!(rz_bx.iter().any(|it| it.label == "+20%" && it.glyphs == vec![PromptGlyph::FaceA(PadStyle::Xbox)]));
        let (rz_bx_hint, _) = ov.footer_hint(&bx);
        assert!(rz_bx_hint.contains("A +20%") && !rz_bx_hint.contains("±20%"));
        ov.focus_index = 6;
        let hdr_bx = ov.footer_layout(&bx);
        assert!(hdr_bx.iter().any(|it| it.label == "+50" && it.glyphs == vec![PromptGlyph::FaceA(PadStyle::Xbox)]));
        let (hdr_bx_hint, _) = ov.footer_hint(&bx);
        assert!(hdr_bx_hint.contains("A +50") && !hdr_bx_hint.contains("±50"));

        // All active focus states produce valid non-empty single-row layouts.
        for idx in [-1, 4, 5, 6, 7] {
            ov.focus_index = idx;
            assert!(!ov.footer_layout(&b).is_empty());
        }
    }

    #[test]
    fn resize_keeps_bottom_edge_aligned_for_default_and_custom_pos() {
        for saved in [false, true] {
            let mut ov = OverlayState::new(1.0);
            ov.has_saved_pos = saved;
            ov.target_x = 400;
            ov.target_y = 400;
            let expected_bottom = ov.target_y + ov.height;

            assert!(ov.set_user_scale(1.60, None));
            assert_eq!(
                ov.target_y + ov.height,
                expected_bottom,
                "growing to 160% with has_saved_pos={saved} must preserve bottom edge"
            );

            assert!(ov.set_user_scale(0.60, None));
            assert_eq!(
                ov.target_y + ov.height,
                expected_bottom,
                "shrinking to 60% with has_saved_pos={saved} must preserve bottom edge"
            );

            assert!(ov.set_user_scale(1.00, None));
            assert_eq!(
                ov.target_y + ov.height,
                expected_bottom,
                "returning to 100% with has_saved_pos={saved} must preserve bottom edge"
            );
        }
    }
}
