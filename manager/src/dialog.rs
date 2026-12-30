//! Silent, dark themed modal dialog matching Anti-Deadzone Manager's exact palette
//! and typography — zero white Windows MessageBox flash and zero warning sound.

use crate::core::to_wide;
use crate::gfx::{theme, Canvas, HAlign, IconKind, RectF, Rgb};
use std::cell::RefCell;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, EndPaint, GetMonitorInfoW, InvalidateRect, MonitorFromPoint, UpdateWindow,
    HDC, MONITORINFO, MONITOR_DEFAULTTONEAREST, PAINTSTRUCT, SRCCOPY,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows_sys::Win32::UI::HiDpi::GetDpiForSystem;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_ESCAPE, VK_LEFT,
    VK_RETURN, VK_RIGHT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW,
    GetSystemMetrics, GetWindowRect, IsWindow, KillTimer, LoadCursorW, PostQuitMessage,
    RegisterClassExW, SetForegroundWindow, SetTimer, SetWindowPos, ShowWindow, TranslateMessage,
    IDC_ARROW, MSG, SWP_NOZORDER, SW_SHOW, WM_CLOSE, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_PAINT, WM_TIMER, WNDCLASSEXW, WS_POPUP,
};

static MODAL_OPEN: AtomicUsize = AtomicUsize::new(0);

pub fn is_modal_open() -> bool {
    MODAL_OPEN.load(Ordering::Relaxed) > 0
}

struct ModalGuard;

impl ModalGuard {
    fn acquire() -> Self {
        MODAL_OPEN.fetch_add(1, Ordering::Relaxed);
        Self
    }
}

impl Drop for ModalGuard {
    fn drop(&mut self) {
        let _ = MODAL_OPEN.try_update(Ordering::Relaxed, Ordering::Relaxed, |v| {
            Some(v.saturating_sub(1))
        });
    }
}

unsafe fn apply_dwm_frame(hwnd: HWND) {
    let dark = 1i32;
    DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as *const _, 4);
    let round = DWMWCP_ROUND;
    DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &round as *const _ as *const _, 4);
    let border = theme::BORDER.to_colorref();
    DwmSetWindowAttribute(hwnd, DWMWA_BORDER_COLOR, &border as *const _ as *const _, 4);
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct DlgXInputGamepad {
    buttons: u16,
    _rest: [u8; 10],
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct DlgXInputState {
    _packet: u32,
    gamepad: DlgXInputGamepad,
}

type FnXInputGetState = unsafe extern "system" fn(u32, *mut DlgXInputState) -> u32;
const DLG_PAD_TIMER: usize = 9001;
const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_CAPTURECHANGED: u32 = 0x0215;

fn poll_pad_buttons(get_state: Option<FnXInputGetState>) -> (u16, bool) {
    let mut combined = 0u16;
    let mut any = false;
    if let Some(f) = get_state {
        let mut st = DlgXInputState::default();
        for slot in 0..4u32 {
            if unsafe { f(slot, &mut st) } == 0 {
                any = true;
                combined |= st.gamepad.buttons;
            }
        }
    }
    let (ps_btns, ps_conn) = crate::ps_pad::latest_modal_buttons();
    if ps_conn {
        any = true;
        combined |= ps_btns;
    }
    (combined, any)
}

#[link(name = "user32")]
extern "system" {
    fn EnableWindow(hwnd: HWND, b_enable: i32) -> i32;
}

const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
const DWMWA_BORDER_COLOR: u32 = 34;
const DWMWCP_ROUND: i32 = 2;

#[derive(Clone, Copy)]
pub enum DialogIcon {
    Warning,
    Logo,
}

#[derive(Clone)]
pub struct DialogButton {
    pub label: &'static str,
    pub value: i32,
    pub primary: bool,
    pub danger_hover: bool,
}

struct DialogState {
    hwnd: HWND,
    scale: f32,
    width: i32,
    height: i32,
    title: String,
    lines: Vec<String>,
    icon: DialogIcon,
    buttons: Vec<DialogButton>,
    hover_id: i32, // -1 none, 100 close X, 101 checkbox, 0..buttons.len()
    tracking_mouse: bool,
    focus_idx: usize,
    show_focus: bool,
    checkbox_label: Option<String>,
    checkbox_checked: bool,
    pad_get_state: Option<FnXInputGetState>,
    pad_connected: bool,
    pad_last_probe: Instant,
    pad_prev: u16,
    pad_wait_release: bool,
    dragging: bool,
    drag_start: POINT,
    result: Option<i32>,
    cancel_value: i32,
}

thread_local! {
    static ACTIVE_DLG: RefCell<Option<DialogState>> = const { RefCell::new(None) };
    static CLS_REGISTERED: RefCell<bool> = const { RefCell::new(false) };
}

fn pi(scale: f32, v: i32) -> i32 {
    ((v as f32) * scale).round() as i32
}
fn pf(scale: f32, v: i32) -> f32 {
    ((v as f32) * scale).round()
}
fn loword(l: isize) -> i32 {
    (l as i16) as i32
}
fn hiword(l: isize) -> i32 {
    ((l >> 16) as i16) as i32
}
fn hit(r: RectF, x: i32, y: i32) -> bool {
    let fx = x as f32;
    let fy = y as f32;
    fx >= r.x && fx <= r.x + r.w && fy >= r.y && fy <= r.y + r.h
}

impl DialogState {
    fn p(&self, v: i32) -> f32 {
        pf(self.scale, v)
    }

    fn close_rect(&self) -> RectF {
        let w = (46.0 * self.scale).round();
        RectF::new(self.width as f32 - w, 0.0, w, self.p(32))
    }

    fn checkbox_rect(&self) -> Option<RectF> {
        self.checkbox_label.as_ref()?;
        let pad = self.p(22);
        Some(RectF::new(
            pad,
            self.height as f32 - self.p(98),
            self.width as f32 - pad * 2.0,
            self.p(24),
        ))
    }

    fn button_rects(&self) -> Vec<RectF> {
        let pad = self.p(22);
        let gap = self.p(10);
        let h = self.p(34);
        let y = self.height as f32 - self.p(50);
        let mut x = self.width as f32 - pad;
        let mut out = vec![RectF::new(0.0, 0.0, 0.0, 0.0); self.buttons.len()];
        // Lay out right-to-left so the last (safe/primary) button sits cleanly on the far right.
        for i in (0..self.buttons.len()).rev() {
            let w = (self.buttons[i].label.len() as f32 * 7.2 + 30.0).max(86.0) * self.scale;
            x -= w;
            out[i] = RectF::new(x, y, w, h);
            x -= gap;
        }
        out
    }

    fn paint(&self, target_dc: HDC) {
        let Some(c) = Canvas::new(target_dc, self.width, self.height) else {
            return;
        };
        c.clear(theme::SURFACE);

        let pad = self.p(22);
        // Header icon + title
        match self.icon {
            DialogIcon::Warning => {
                c.draw_icon(IconKind::Warning, pad + self.p(10), self.p(27), self.scale * 1.15, theme::WARNING);
            }
            DialogIcon::Logo => {
                c.draw_logo(pad + self.p(10), self.p(27), self.p(11));
            }
        }
        c.draw_text(
            &self.title,
            RectF::new(pad + self.p(30), self.p(12), self.width as f32 - pad * 2.0 - self.p(64), self.p(30)),
            11.0,
            true,
            theme::TEXT,
            HAlign::Left,
            true,
        );

        // Close button (×)
        let cr = self.close_rect();
        if self.hover_id == 100 {
            c.fill_rect(cr, Rgb::rgb(232, 17, 35));
        }
        let cx = cr.x + cr.w * 0.5;
        let cy = cr.y + cr.h * 0.5;
        let arm = 4.5 * self.scale;
        let lw = (1.15 * self.scale).max(1.0);
        let fg = if self.hover_id == 100 { Rgb::rgb(255, 255, 255) } else { theme::TEXT_DIM };
        c.draw_line(cx - arm, cy - arm, cx + arm, cy + arm, fg, lw);
        c.draw_line(cx + arm, cy - arm, cx - arm, cy + arm, fg, lw);

        // Body lines
        let line_h = self.p(19);
        let mut y = self.p(56);
        for line in &self.lines {
            if line.is_empty() {
                y += self.p(9);
                continue;
            }
            c.draw_text(
                line,
                RectF::new(pad, y, self.width as f32 - pad * 2.0, line_h + 2.0),
                9.25,
                false,
                theme::TEXT_DIM,
                HAlign::Left,
                false,
            );
            y += line_h;
        }

        // Optional checkbox
        if let (Some(lbl), Some(cr)) = (&self.checkbox_label, self.checkbox_rect()) {
            let hov = self.hover_id == 101;
            let focused = self.show_focus && self.focus_idx == self.buttons.len();
            let box_sz = self.p(16);
            let br = RectF::new(cr.x, cr.y + (cr.h - box_sz) * 0.5, box_sz, box_sz);
            if self.checkbox_checked {
                c.fill_round_rect(br, self.p(4), if hov || focused { theme::ACCENT_HOVER } else { theme::ACCENT });
                if focused {
                    c.draw_round_rect(br, self.p(4), Rgb::rgb(255, 255, 255), 1.2);
                }
                let lw = (1.8 * self.scale).max(1.5);
                c.draw_line(
                    br.x + box_sz * 0.24,
                    br.y + box_sz * 0.54,
                    br.x + box_sz * 0.43,
                    br.y + box_sz * 0.72,
                    Rgb::rgb(255, 255, 255),
                    lw,
                );
                c.draw_line(
                    br.x + box_sz * 0.43,
                    br.y + box_sz * 0.72,
                    br.x + box_sz * 0.77,
                    br.y + box_sz * 0.30,
                    Rgb::rgb(255, 255, 255),
                    lw,
                );
            } else {
                c.fill_round_rect(br, self.p(4), if hov { theme::HOVER } else { theme::ELEVATED });
                c.draw_round_rect(
                    br,
                    self.p(4),
                    if focused {
                        theme::BTN_FOCUS_BORDER
                    } else if hov {
                        theme::TEXT_MUTE
                    } else {
                        theme::BORDER
                    },
                    1.0,
                );
            }
            c.draw_text(
                lbl,
                RectF::new(br.x + box_sz + self.p(8), cr.y, cr.w - box_sz - self.p(8), cr.h),
                8.75,
                false,
                if hov || focused { theme::TEXT } else { theme::TEXT_DIM },
                HAlign::Left,
                true,
            );
        }

        // Bottom divider + buttons
        let div_y = self.height as f32 - self.p(66);
        c.draw_line(pad, div_y, self.width as f32 - pad, div_y, theme::DIVIDER, 1.0);
        let rects = self.button_rects();
        for (i, (btn, r)) in self.buttons.iter().zip(rects.iter()).enumerate() {
            let hov = self.hover_id == i as i32;
            let focused = self.show_focus && self.focus_idx == i;
            let (bg, border, fg) = if btn.primary {
                (
                    if hov { theme::PRIMARY_BTN_HOVER_BG } else if focused { theme::BTN_FOCUS_BG } else { theme::PRIMARY_BTN_BG },
                    Some(if focused { theme::BTN_FOCUS_BORDER } else if hov { theme::PRIMARY_BTN_HOVER_BORDER } else { theme::PRIMARY_BTN_BORDER }),
                    if hov || focused { theme::PRIMARY_BTN_HOVER_FG } else { theme::PRIMARY_BTN_FG },
                )
            } else if (hov || focused) && btn.danger_hover {
                (
                    theme::REMOVE_BTN_HOVER_BG,
                    Some(theme::REMOVE_BTN_HOVER_BORDER),
                    theme::REMOVE_BTN_HOVER_FG,
                )
            } else {
                (
                    if hov { theme::HOVER } else if focused { theme::BTN_FOCUS_BG } else { theme::ELEVATED },
                    Some(if focused { theme::BTN_FOCUS_BORDER } else { theme::BORDER }),
                    theme::TEXT,
                )
            };
            c.draw_button(
                *r,
                self.p(7),
                btn.label,
                IconKind::None,
                bg,
                border,
                fg,
                9.0,
                btn.primary,
                self.scale,
            );
        }

        unsafe {
            BitBlt(target_dc, 0, 0, self.width, self.height, c.mem_dc, 0, 0, SRCCOPY);
        }
    }

    fn invalidate(&self) {
        if !self.hwnd.is_null() {
            unsafe {
                InvalidateRect(self.hwnd, std::ptr::null(), 0);
            }
        }
    }
}

fn wrap_lines(text: &str, max_chars: usize) -> Vec<String> {
    let limit = max_chars.max(12);
    let mut out = Vec::new();
    for para in text.split('\n') {
        let trimmed = para.trim();
        if trimmed.is_empty() {
            out.push(String::new());
            continue;
        }
        let mut cur = String::new();
        let mut cur_chars = 0usize;
        for word in trimmed.split_whitespace() {
            let wlen = word.chars().count();
            if wlen > limit {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                    cur_chars = 0;
                }
                let mut chunk = String::new();
                let mut clen = 0usize;
                for ch in word.chars() {
                    chunk.push(ch);
                    clen += 1;
                    if clen >= limit {
                        out.push(std::mem::take(&mut chunk));
                        clen = 0;
                    }
                }
                if !chunk.is_empty() {
                    cur = chunk;
                    cur_chars = clen;
                }
            } else if cur.is_empty() {
                cur.push_str(word);
                cur_chars = wlen;
            } else if cur_chars + 1 + wlen <= limit {
                cur.push(' ');
                cur.push_str(word);
                cur_chars += 1 + wlen;
            } else {
                out.push(cur);
                cur = word.to_string();
                cur_chars = wlen;
            }
        }
        if !cur.is_empty() {
            out.push(cur);
        }
    }
    out
}

unsafe extern "system" fn dlg_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        0x0014 /* WM_ERASEBKGND */ => return 1,
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            ACTIVE_DLG.with(|c| {
                if let Ok(opt) = c.try_borrow() {
                    if let Some(d) = opt.as_ref() {
                        d.paint(hdc);
                    }
                }
            });
            EndPaint(hwnd, &ps);
            return 0;
        }
        WM_MOUSEMOVE => {
            let x = loword(lparam);
            let y = hiword(lparam);
            ACTIVE_DLG.with(|c| {
                let Ok(mut opt) = c.try_borrow_mut() else { return };
                let Some(d) = opt.as_mut() else { return };
                if d.dragging {
                    let mut now = POINT { x: 0, y: 0 };
                    GetCursorPos(&mut now);
                    let mut rc = RECT { left: 0, top: 0, right: 0, bottom: 0 };
                    GetWindowRect(hwnd, &mut rc);
                    SetWindowPos(
                        hwnd,
                        std::ptr::null_mut(),
                        rc.left + now.x - d.drag_start.x,
                        rc.top + now.y - d.drag_start.y,
                        0,
                        0,
                        0x0001 | SWP_NOZORDER,
                    );
                    d.drag_start = now;
                    return;
                }
                if !d.tracking_mouse {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    TrackMouseEvent(&mut tme);
                    d.tracking_mouse = true;
                }
                let mut hov = if hit(d.close_rect(), x, y) { 100 } else { -1 };
                if hov < 0 && d.checkbox_rect().is_some_and(|cr| hit(cr, x, y)) {
                    hov = 101;
                }
                if hov < 0 {
                    for (i, r) in d.button_rects().iter().enumerate() {
                        if hit(*r, x, y) {
                            hov = i as i32;
                            break;
                        }
                    }
                }
                let mut focus_changed = false;
                if hov >= 0 && d.show_focus {
                    d.show_focus = false;
                    focus_changed = true;
                }
                if hov != d.hover_id || focus_changed {
                    d.hover_id = hov;
                    d.invalidate();
                }
            });
            return 0;
        }
        WM_MOUSELEAVE => {
            ACTIVE_DLG.with(|c| {
                if let Ok(mut opt) = c.try_borrow_mut() {
                    if let Some(d) = opt.as_mut() {
                        d.tracking_mouse = false;
                        if d.hover_id != -1 {
                            d.hover_id = -1;
                            d.invalidate();
                        }
                    }
                }
            });
            return 0;
        }
        WM_CAPTURECHANGED => {
            ACTIVE_DLG.with(|c| {
                if let Ok(mut opt) = c.try_borrow_mut() {
                    if let Some(d) = opt.as_mut() {
                        d.dragging = false;
                    }
                }
            });
            return 0;
        }
        WM_LBUTTONDOWN => {
            let x = loword(lparam);
            let y = hiword(lparam);
            let (chosen, start_drag) = ACTIVE_DLG.with(|c| {
                let Ok(mut opt) = c.try_borrow_mut() else {
                    return (None, false);
                };
                let Some(d) = opt.as_mut() else {
                    return (None, false);
                };
                if hit(d.close_rect(), x, y) {
                    d.result = Some(d.cancel_value);
                    return (Some(d.cancel_value), false);
                }
                if d.checkbox_rect().is_some_and(|cr| hit(cr, x, y)) {
                    d.checkbox_checked = !d.checkbox_checked;
                    d.invalidate();
                    return (None, false);
                }
                for (i, r) in d.button_rects().iter().enumerate() {
                    if hit(*r, x, y) {
                        let v = d.buttons[i].value;
                        d.result = Some(v);
                        return (Some(v), false);
                    }
                }
                if y < pi(d.scale, 48) {
                    d.dragging = true;
                    GetCursorPos(&mut d.drag_start);
                    return (None, true);
                }
                (None, false)
            });
            if start_drag {
                SetCapture(hwnd);
            }
            if chosen.is_some() {
                DestroyWindow(hwnd);
            }
            return 0;
        }
        WM_LBUTTONUP => {
            let mut release = false;
            ACTIVE_DLG.with(|c| {
                if let Ok(mut opt) = c.try_borrow_mut() {
                    if let Some(d) = opt.as_mut() {
                        if d.dragging {
                            d.dragging = false;
                            release = true;
                        }
                    }
                }
            });
            if release {
                ReleaseCapture();
            }
            return 0;
        }
        WM_KEYDOWN => {
            if wparam == VK_ESCAPE as usize {
                ACTIVE_DLG.with(|c| {
                    if let Ok(mut opt) = c.try_borrow_mut() {
                        if let Some(d) = opt.as_mut() {
                            d.result = Some(d.cancel_value);
                        }
                    }
                });
                DestroyWindow(hwnd);
                return 0;
            }
            if wparam == 0x20 /* VK_SPACE */ {
                ACTIVE_DLG.with(|c| {
                    if let Ok(mut opt) = c.try_borrow_mut() {
                        if let Some(d) = opt.as_mut() {
                            if d.checkbox_label.is_some() {
                                d.checkbox_checked = !d.checkbox_checked;
                                d.invalidate();
                            }
                        }
                    }
                });
                return 0;
            }
            if wparam == 0x26 /* VK_UP */ || wparam == 0x28 /* VK_DOWN */ {
                ACTIVE_DLG.with(|c| {
                    if let Ok(mut opt) = c.try_borrow_mut() {
                        if let Some(d) = opt.as_mut() {
                            if d.checkbox_label.is_some() && !d.buttons.is_empty() {
                                d.show_focus = true;
                                d.focus_idx = if d.focus_idx == d.buttons.len() {
                                    d.buttons
                                        .iter()
                                        .position(|b| b.primary)
                                        .unwrap_or(d.buttons.len() - 1)
                                } else {
                                    d.buttons.len()
                                };
                                d.invalidate();
                            }
                        }
                    }
                });
                return 0;
            }
            if wparam == VK_RETURN as usize {
                let confirmed = ACTIVE_DLG.with(|c| {
                    let Ok(mut opt) = c.try_borrow_mut() else {
                        return None;
                    };
                    let d = opt.as_mut()?;
                    if d.checkbox_label.is_some() && d.focus_idx == d.buttons.len() {
                        d.checkbox_checked = !d.checkbox_checked;
                        d.invalidate();
                        return None;
                    }
                    let b = d.buttons.get(d.focus_idx)?;
                    d.result = Some(b.value);
                    Some(b.value)
                });
                if confirmed.is_some() {
                    DestroyWindow(hwnd);
                }
                return 0;
            }
            if wparam == VK_LEFT as usize || wparam == VK_RIGHT as usize {
                ACTIVE_DLG.with(|c| {
                    if let Ok(mut opt) = c.try_borrow_mut() {
                        if let Some(d) = opt.as_mut() {
                            if !d.buttons.is_empty() {
                                d.show_focus = true;
                                let len = d.buttons.len();
                                let cur = if d.focus_idx >= len { len - 1 } else { d.focus_idx };
                                d.focus_idx = if wparam == VK_LEFT as usize {
                                    (cur + len - 1) % len
                                } else {
                                    (cur + 1) % len
                                };
                                d.invalidate();
                            }
                        }
                    }
                });
                return 0;
            }
        }
        WM_TIMER => {
            if wparam == DLG_PAD_TIMER {
                let mut close = false;
                ACTIVE_DLG.with(|c| {
                    let Ok(mut opt) = c.try_borrow_mut() else { return };
                    let Some(d) = opt.as_mut() else { return };
                    if !d.pad_connected && d.pad_last_probe.elapsed().as_millis() < 1000 {
                        return;
                    }
                    let (cur, any) = poll_pad_buttons(d.pad_get_state);
                    d.pad_connected = any;
                    if !any {
                        d.pad_last_probe = Instant::now();
                    }
                    if d.pad_wait_release {
                        if (cur & (0x1000 | 0x2000 | 0x000F)) == 0 {
                            d.pad_wait_release = false;
                        }
                        d.pad_prev = cur;
                        return;
                    }
                    let just = cur & !d.pad_prev;
                    d.pad_prev = cur;
                    if (just & 0x0001) != 0 || (just & 0x0002) != 0 {
                        // D-Up / D-Down toggles focus between checkbox and buttons
                        if d.checkbox_label.is_some() && !d.buttons.is_empty() {
                            d.show_focus = true;
                            d.focus_idx = if d.focus_idx == d.buttons.len() {
                                d.buttons
                                    .iter()
                                    .position(|b| b.primary)
                                    .unwrap_or(d.buttons.len() - 1)
                            } else {
                                d.buttons.len()
                            };
                            d.invalidate();
                        }
                    } else if (just & 0x0004) != 0 && !d.buttons.is_empty() {
                        // D-Left
                        d.show_focus = true;
                        let len = d.buttons.len();
                        let cur = if d.focus_idx >= len { len - 1 } else { d.focus_idx };
                        d.focus_idx = (cur + len - 1) % len;
                        d.invalidate();
                    } else if (just & 0x0008) != 0 && !d.buttons.is_empty() {
                        // D-Right
                        d.show_focus = true;
                        let len = d.buttons.len();
                        let cur = if d.focus_idx >= len { len - 1 } else { d.focus_idx };
                        d.focus_idx = (cur + 1) % len;
                        d.invalidate();
                    } else if (just & 0x1000) != 0 {
                        // A toggles checkbox or confirms focused button
                        if d.checkbox_label.is_some() && d.focus_idx == d.buttons.len() {
                            d.checkbox_checked = !d.checkbox_checked;
                            d.invalidate();
                        } else if let Some(b) = d.buttons.get(d.focus_idx) {
                            d.result = Some(b.value);
                            close = true;
                        }
                    } else if (just & 0x2000) != 0 {
                        // B cancels
                        d.result = Some(d.cancel_value);
                        close = true;
                    }
                });
                if close {
                    DestroyWindow(hwnd);
                }
                return 0;
            }
        }
        WM_CLOSE => {
            ACTIVE_DLG.with(|c| {
                if let Ok(mut opt) = c.try_borrow_mut() {
                    if let Some(d) = opt.as_mut() {
                        d.result = Some(d.cancel_value);
                    }
                }
            });
            DestroyWindow(hwnd);
            return 0;
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

/// Shows a silent dark modal dialog centered over `owner` (or the screen).
/// Returns the clicked button's `value`, or `cancel_value` if dismissed.
fn dialog_base_width(buttons: &[DialogButton]) -> i32 {
    let row_w: f32 = buttons
        .iter()
        .map(|b| (b.label.len() as f32 * 7.2 + 30.0).max(86.0))
        .sum::<f32>()
        + (buttons.len().saturating_sub(1) as f32 * 10.0)
        + 44.0;
    row_w.ceil().max(430.0) as i32
}

pub fn show_dialog(
    owner: HWND,
    title: &str,
    body: &str,
    icon: DialogIcon,
    buttons: Vec<DialogButton>,
    cancel_value: i32,
) -> i32 {
    show_dialog_with_checkbox(owner, title, body, icon, buttons, cancel_value, None).0
}

pub fn show_dialog_with_checkbox(
    owner: HWND,
    title: &str,
    body: &str,
    icon: DialogIcon,
    buttons: Vec<DialogButton>,
    cancel_value: i32,
    checkbox_label: Option<&str>,
) -> (i32, bool) {
    if ACTIVE_DLG.with(|c| c.try_borrow().map_or(true, |o| o.is_some())) {
        return (cancel_value, false);
    }
    unsafe {
        let hinst = GetModuleHandleW(std::ptr::null());
        let cls_name = to_wide("AntiDeadzoneDialogWnd");
        CLS_REGISTERED.with(|flag| {
            if !*flag.borrow() {
                let arrow = LoadCursorW(std::ptr::null_mut(), IDC_ARROW);
                RegisterClassExW(&WNDCLASSEXW {
                    cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                    style: 0,
                    lpfnWndProc: Some(dlg_wnd_proc),
                    hInstance: hinst,
                    hCursor: arrow,
                    lpszClassName: cls_name.as_ptr(),
                    ..std::mem::zeroed()
                });
                *flag.borrow_mut() = true;
            }
        });

        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let dpi = {
            let mut dx = 0u32;
            let mut dy = 0u32;
            if windows_sys::Win32::UI::HiDpi::GetDpiForMonitor(
                mon,
                windows_sys::Win32::UI::HiDpi::MDT_EFFECTIVE_DPI,
                &mut dx,
                &mut dy,
            ) == 0
                && dx > 0
            {
                dx
            } else {
                GetDpiForSystem().max(96)
            }
        };
        let scale = (dpi as f32 / 96.0).max(1.0);
        let base_w = dialog_base_width(&buttons);
        let wrap_cols = (((base_w - 44) as f32) / 7.1).round().max(54.0) as usize;
        let lines = wrap_lines(body, wrap_cols);
        let body_h: i32 = lines
            .iter()
            .map(|l| if l.is_empty() { pi(scale, 9) } else { pi(scale, 19) })
            .sum();
        let w = pi(scale, base_w);
        let cb_extra = if checkbox_label.is_some() { pi(scale, 34) } else { 0 };
        let h = (pi(scale, 56) + body_h + cb_extra + pi(scale, 86)).max(pi(scale, 175));

        let effective_owner = if !owner.is_null()
            && windows_sys::Win32::UI::WindowsAndMessaging::IsWindowVisible(owner) != 0
        {
            owner
        } else {
            std::ptr::null_mut()
        };
        let (raw_x, raw_y, anchor_pt) = if !effective_owner.is_null() {
            let mut rc = RECT { left: 0, top: 0, right: 0, bottom: 0 };
            if GetWindowRect(effective_owner, &mut rc) != 0 && rc.right > rc.left {
                let cx = (rc.left + rc.right) / 2;
                let cy = (rc.top + rc.bottom) / 2;
                (cx - w / 2, cy - h / 2, POINT { x: cx, y: cy })
            } else {
                let cx = GetSystemMetrics(0) / 2;
                let cy = GetSystemMetrics(1) / 2;
                (cx - w / 2, cy - h / 2, POINT { x: cx, y: cy })
            }
        } else {
            let cx = GetSystemMetrics(0) / 2;
            let cy = GetSystemMetrics(1) / 2;
            (cx - w / 2, cy - h / 2, POINT { x: cx, y: cy })
        };
        let mon = MonitorFromPoint(anchor_pt, MONITOR_DEFAULTTONEAREST);
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        let (x, y) = if GetMonitorInfoW(mon, &mut mi) != 0 {
            let wa = mi.rcWork;
            (
                raw_x.clamp(wa.left, wa.left.max(wa.right - w)),
                raw_y.clamp(wa.top, wa.top.max(wa.bottom - h)),
            )
        } else {
            (raw_x, raw_y)
        };

        let title_w = to_wide(title);
        let hwnd = CreateWindowExW(
            0x0000_0008 /* WS_EX_TOPMOST */ | 0x0000_0080 /* WS_EX_TOOLWINDOW */,
            cls_name.as_ptr(),
            title_w.as_ptr(),
            WS_POPUP,
            x,
            y,
            w,
            h,
            effective_owner,
            std::ptr::null_mut(),
            hinst,
            std::ptr::null(),
        );
        if hwnd.is_null() {
            return (cancel_value, false);
        }

        let _modal_guard = ModalGuard::acquire();
        apply_dwm_frame(hwnd);

        let focus_idx = buttons
            .iter()
            .position(|b| b.primary)
            .unwrap_or_else(|| buttons.len().saturating_sub(1));
        static PAD_GET_STATE: std::sync::OnceLock<Option<FnXInputGetState>> =
            std::sync::OnceLock::new();
        let pad_get_state: Option<FnXInputGetState> = *PAD_GET_STATE.get_or_init(|| {
            let dll = to_wide(&crate::core::system_xinput_path().to_string_lossy());
            let hmod = LoadLibraryW(dll.as_ptr());
            if hmod.is_null() {
                None
            } else {
                GetProcAddress(hmod, b"XInputGetState\0".as_ptr())
                    .map(|f| std::mem::transmute::<_, FnXInputGetState>(f))
            }
        });
        let (init_pad, pad_connected) = poll_pad_buttons(pad_get_state);

        ACTIVE_DLG.with(|c| {
            if let Ok(mut slot) = c.try_borrow_mut() {
                *slot = Some(DialogState {
                hwnd,
                scale,
                width: w,
                height: h,
                title: title.to_string(),
                lines,
                icon,
                buttons,
                hover_id: -1,
                tracking_mouse: false,
                focus_idx,
                show_focus: false,
                checkbox_label: checkbox_label.map(|s| s.to_string()),
                checkbox_checked: false,
                pad_get_state,
                pad_connected,
                pad_last_probe: Instant::now(),
                pad_prev: init_pad,
                pad_wait_release: (init_pad & (0x1000 | 0x2000 | 0x000F)) != 0,
                dragging: false,
                drag_start: POINT { x: 0, y: 0 },
                result: None,
                cancel_value,
            });
            }
        });

        SetTimer(hwnd, DLG_PAD_TIMER, 30, None);
        let had_owner = !effective_owner.is_null();
        if had_owner {
            EnableWindow(effective_owner, 0);
        }
        ShowWindow(hwnd, SW_SHOW);
        UpdateWindow(hwnd);
        SetForegroundWindow(hwnd);

        let mut msg: MSG = std::mem::zeroed();
        loop {
            let done = ACTIVE_DLG.with(|c| {
                c.try_borrow()
                    .ok()
                    .is_none_or(|o| o.as_ref().is_none_or(|d| d.result.is_some()))
            });
            if done {
                break;
            }
            let gm = GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0);
            if gm <= 0 {
                if gm == 0 {
                    PostQuitMessage(msg.wParam as i32);
                }
                break;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        KillTimer(hwnd, DLG_PAD_TIMER);
        if IsWindow(hwnd) != 0 {
            DestroyWindow(hwnd);
        }

        if had_owner {
            EnableWindow(effective_owner, 1);
            SetForegroundWindow(effective_owner);
        }
        ACTIVE_DLG.with(|c| {
            c.try_borrow_mut()
                .ok()
                .and_then(|mut o| o.take())
                .map(|d| (d.result.unwrap_or(cancel_value), d.checkbox_checked))
                .unwrap_or((cancel_value, false))
        })
    }
}

/// Dark themed popup menu item (`id == 0` renders a horizontal divider).
#[derive(Clone)]
pub struct MenuItem {
    pub label: String,
    pub id: usize,
    pub checked: bool,
    pub danger_hover: bool,
}

impl MenuItem {
    pub fn separator() -> Self {
        Self {
            label: String::new(),
            id: 0,
            checked: false,
            danger_hover: false,
        }
    }
}

struct PopupMenuState {
    hwnd: HWND,
    scale: f32,
    width: i32,
    height: i32,
    items: Vec<MenuItem>,
    rects: Vec<RectF>,
    has_checks: bool,
    hover_idx: Option<usize>,
    tracking_mouse: bool,
    result: Option<usize>,
}

thread_local! {
    static ACTIVE_MENU: RefCell<Option<PopupMenuState>> = const { RefCell::new(None) };
    static MENU_CLS_REGISTERED: RefCell<bool> = const { RefCell::new(false) };
}

fn step_menu_index(items: &[MenuItem], current: Option<usize>, dir: i32) -> Option<usize> {
    let selectable: Vec<usize> = items
        .iter()
        .enumerate()
        .filter(|(_, it)| it.id != 0)
        .map(|(i, _)| i)
        .collect();
    if selectable.is_empty() {
        return None;
    }
    match current.and_then(|c| selectable.iter().position(|&i| i == c)) {
        None => {
            if dir >= 0 {
                selectable.first().copied()
            } else {
                selectable.last().copied()
            }
        }
        Some(pos) => {
            let len = selectable.len() as i32;
            let next = (pos as i32 + dir).rem_euclid(len) as usize;
            Some(selectable[next])
        }
    }
}

impl PopupMenuState {
    fn p(&self, v: i32) -> f32 {
        pf(self.scale, v)
    }

    fn paint(&self, target_dc: HDC) {
        let Some(c) = Canvas::new(target_dc, self.width, self.height) else {
            return;
        };
        c.clear(theme::SURFACE);

        let left_gutter = if self.has_checks { self.p(30) } else { self.p(14) };
        let inset_x = self.p(6);

        for (i, (item, r)) in self.items.iter().zip(self.rects.iter()).enumerate() {
            if item.id == 0 {
                let my = (r.y + r.h * 0.5).round();
                c.draw_line(
                    self.p(10),
                    my,
                    self.width as f32 - self.p(10),
                    my,
                    theme::DIVIDER,
                    1.0,
                );
                continue;
            }
            let hov = self.hover_idx == Some(i);
            if hov {
                let bg = if item.danger_hover {
                    theme::REMOVE_HOVER
                } else {
                    theme::HOVER
                };
                c.fill_round_rect(*r, self.p(5), bg);
            }
            let fg = if hov {
                if item.danger_hover {
                    theme::REMOVE_TEXT
                } else {
                    Rgb::rgb(255, 255, 255)
                }
            } else {
                theme::TEXT
            };
            if item.checked {
                let cx = self.p(17);
                let cy = r.y + r.h * 0.5;
                let col = if hov { Rgb::rgb(255, 255, 255) } else { theme::ACCENT };
                let lw = (1.6 * self.scale).max(1.3);
                c.draw_line(cx - self.p(4), cy, cx - self.p(1), cy + self.p(3), col, lw);
                c.draw_line(cx - self.p(1), cy + self.p(3), cx + self.p(5), cy - self.p(3), col, lw);
            }
            c.draw_text(
                &item.label,
                RectF::new(
                    left_gutter,
                    r.y,
                    (self.width as f32 - left_gutter - inset_x - self.p(8)).max(20.0),
                    r.h,
                ),
                9.25,
                false,
                fg,
                HAlign::Left,
                true,
            );
        }

        unsafe {
            BitBlt(target_dc, 0, 0, self.width, self.height, c.mem_dc, 0, 0, SRCCOPY);
        }
    }

    fn invalidate(&self) {
        if !self.hwnd.is_null() {
            unsafe {
                InvalidateRect(self.hwnd, std::ptr::null(), 0);
            }
        }
    }
}

unsafe extern "system" fn menu_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        0x0014 /* WM_ERASEBKGND */ => return 1,
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            ACTIVE_MENU.with(|c| {
                if let Ok(opt) = c.try_borrow() {
                    if let Some(m) = opt.as_ref() {
                        m.paint(hdc);
                    }
                }
            });
            EndPaint(hwnd, &ps);
            return 0;
        }
        WM_MOUSEMOVE => {
            let x = loword(lparam);
            let y = hiword(lparam);
            ACTIVE_MENU.with(|c| {
                let Ok(mut opt) = c.try_borrow_mut() else { return };
                let Some(m) = opt.as_mut() else { return };
                if !m.tracking_mouse {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    TrackMouseEvent(&mut tme);
                    m.tracking_mouse = true;
                }
                let hov = m
                    .items
                    .iter()
                    .zip(m.rects.iter())
                    .enumerate()
                    .find(|(_, (it, r))| it.id != 0 && hit(**r, x, y))
                    .map(|(i, _)| i);
                if hov != m.hover_idx {
                    m.hover_idx = hov;
                    m.invalidate();
                }
            });
            return 0;
        }
        WM_MOUSELEAVE => {
            ACTIVE_MENU.with(|c| {
                if let Ok(mut opt) = c.try_borrow_mut() {
                    if let Some(m) = opt.as_mut() {
                        m.tracking_mouse = false;
                        if m.hover_idx.is_some() {
                            m.hover_idx = None;
                            m.invalidate();
                        }
                    }
                }
            });
            return 0;
        }
        WM_LBUTTONDOWN => {
            let x = loword(lparam);
            let y = hiword(lparam);
            let picked = ACTIVE_MENU.with(|c| {
                let Ok(mut opt) = c.try_borrow_mut() else { return None };
                let m = opt.as_mut()?;
                if let Some((it, _)) = m
                    .items
                    .iter()
                    .zip(m.rects.iter())
                    .find(|(it, r)| it.id != 0 && hit(**r, x, y))
                {
                    m.result = Some(it.id);
                    return Some(it.id);
                }
                if x < 0 || y < 0 || x >= m.width || y >= m.height {
                    m.result = Some(0);
                    return Some(0);
                }
                None
            });
            if picked.is_some() {
                DestroyWindow(hwnd);
            }
            return 0;
        }
        WM_KEYDOWN => {
            if wparam == VK_ESCAPE as usize {
                ACTIVE_MENU.with(|c| {
                    if let Ok(mut opt) = c.try_borrow_mut() {
                        if let Some(m) = opt.as_mut() {
                            m.result = Some(0);
                        }
                    }
                });
                DestroyWindow(hwnd);
                return 0;
            }
            if wparam == 0x26 /* VK_UP */ || wparam == 0x28 /* VK_DOWN */ {
                let dir = if wparam == 0x26 { -1 } else { 1 };
                ACTIVE_MENU.with(|c| {
                    if let Ok(mut opt) = c.try_borrow_mut() {
                        if let Some(m) = opt.as_mut() {
                            let next = step_menu_index(&m.items, m.hover_idx, dir);
                            if next != m.hover_idx {
                                m.hover_idx = next;
                                m.invalidate();
                            }
                        }
                    }
                });
                return 0;
            }
            if wparam == VK_RETURN as usize {
                let picked = ACTIVE_MENU.with(|c| {
                    let Ok(mut opt) = c.try_borrow_mut() else { return None };
                    let m = opt.as_mut()?;
                    let id = m.hover_idx.and_then(|i| m.items.get(i)).map(|it| it.id)?;
                    m.result = Some(id);
                    Some(id)
                });
                if picked.is_some() {
                    DestroyWindow(hwnd);
                }
                return 0;
            }
        }
        0x0006 /* WM_ACTIVATE */ => {
            if (wparam & 0xFFFF) == 0 {
                let should_close = ACTIVE_MENU.with(|c| {
                    if let Ok(mut opt) = c.try_borrow_mut() {
                        if let Some(m) = opt.as_mut() {
                            if m.result.is_none() {
                                m.result = Some(0);
                                return true;
                            }
                        }
                    }
                    false
                });
                if should_close {
                    DestroyWindow(hwnd);
                }
                return 0;
            }
        }
        WM_CLOSE => {
            ACTIVE_MENU.with(|c| {
                if let Ok(mut opt) = c.try_borrow_mut() {
                    if let Some(m) = opt.as_mut() {
                        m.result = Some(0);
                    }
                }
            });
            DestroyWindow(hwnd);
            return 0;
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

/// Shows a dark themed popup context menu at the cursor position.
/// Returns the selected item's `id`, or `0` if dismissed.
pub fn show_popup_menu(items: Vec<MenuItem>, anchor_bottom: bool) -> usize {
    if items.is_empty() {
        return 0;
    }
    if ACTIVE_MENU.with(|c| c.try_borrow().map_or(true, |o| o.is_some())) {
        return 0;
    }
    unsafe {
        let hinst = GetModuleHandleW(std::ptr::null());
        let cls_name = to_wide("AntiDeadzoneMenuWnd");
        MENU_CLS_REGISTERED.with(|flag| {
            if !*flag.borrow() {
                let arrow = LoadCursorW(std::ptr::null_mut(), IDC_ARROW);
                RegisterClassExW(&WNDCLASSEXW {
                    cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                    style: 0,
                    lpfnWndProc: Some(menu_wnd_proc),
                    hInstance: hinst,
                    hCursor: arrow,
                    lpszClassName: cls_name.as_ptr(),
                    ..std::mem::zeroed()
                });
                *flag.borrow_mut() = true;
            }
        });

        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let dpi = {
            let mut dx = 0u32;
            let mut dy = 0u32;
            if windows_sys::Win32::UI::HiDpi::GetDpiForMonitor(
                mon,
                windows_sys::Win32::UI::HiDpi::MDT_EFFECTIVE_DPI,
                &mut dx,
                &mut dy,
            ) == 0
                && dx > 0
            {
                dx
            } else {
                GetDpiForSystem().max(96)
            }
        };
        let scale = (dpi as f32 / 96.0).max(1.0);
        let has_checks = items.iter().any(|it| it.id != 0 && it.checked);

        let mut max_label_w = 0.0f32;
        let sys_dpi = GetDpiForSystem().max(96);
        let screen_dc = windows_sys::Win32::Graphics::Gdi::GetDC(std::ptr::null_mut());
        if !screen_dc.is_null() {
            if let Some(c) = Canvas::new(screen_dc, 1, 1) {
                for it in &items {
                    if it.id != 0 {
                        max_label_w = max_label_w.max(c.measure_text_width(&it.label, 9.25, false));
                    }
                }
            }
            windows_sys::Win32::Graphics::Gdi::ReleaseDC(std::ptr::null_mut(), screen_dc);
        }
        max_label_w *= (dpi as f32 / sys_dpi as f32).max(1.0);

        let row_h = pi(scale, 32);
        let sep_h = pi(scale, 9);
        let pad = pi(scale, 6);
        let left_gutter = if has_checks { pi(scale, 30) } else { pi(scale, 14) };
        let w = (left_gutter + max_label_w.ceil() as i32 + pi(scale, 28)).max(pi(scale, 184));
        let mut h = pad * 2;
        let mut rects = Vec::with_capacity(items.len());
        let mut y = pad;
        for it in &items {
            let ih = if it.id == 0 { sep_h } else { row_h };
            rects.push(RectF::new(
                pad as f32,
                y as f32,
                (w - pad * 2) as f32,
                ih as f32,
            ));
            y += ih;
            h += ih;
        }

        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        let (x, y) = if GetMonitorInfoW(mon, &mut mi) != 0 {
            let wa = mi.rcWork;
            let raw_x = if pt.x + w > wa.right { pt.x - w } else { pt.x };
            let raw_y = if anchor_bottom {
                if pt.y - h >= wa.top { pt.y - h } else { pt.y }
            } else if pt.y + h > wa.bottom {
                pt.y - h
            } else {
                pt.y
            };
            (
                raw_x.clamp(wa.left, wa.left.max(wa.right - w)),
                raw_y.clamp(wa.top, wa.top.max(wa.bottom - h)),
            )
        } else {
            (pt.x, pt.y)
        };

        let hwnd = CreateWindowExW(
            0x0000_0008 /* WS_EX_TOPMOST */ | 0x0000_0080 /* WS_EX_TOOLWINDOW */,
            cls_name.as_ptr(),
            std::ptr::null(),
            WS_POPUP,
            x,
            y,
            w,
            h,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinst,
            std::ptr::null(),
        );
        if hwnd.is_null() {
            return 0;
        }

        let _modal_guard = ModalGuard::acquire();
        apply_dwm_frame(hwnd);

        ACTIVE_MENU.with(|c| {
            if let Ok(mut slot) = c.try_borrow_mut() {
                *slot = Some(PopupMenuState {
                    hwnd,
                    scale,
                    width: w,
                    height: h,
                    items,
                    rects,
                    has_checks,
                    hover_idx: None,
                    tracking_mouse: false,
                    result: None,
                });
            }
        });

        ShowWindow(hwnd, SW_SHOW);
        UpdateWindow(hwnd);
        SetForegroundWindow(hwnd);

        let mut msg: MSG = std::mem::zeroed();
        loop {
            let done = ACTIVE_MENU.with(|c| {
                c.try_borrow()
                    .ok()
                    .is_none_or(|o| o.as_ref().is_none_or(|m| m.result.is_some()))
            });
            if done {
                break;
            }
            let gm = GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0);
            if gm <= 0 {
                if gm == 0 {
                    PostQuitMessage(msg.wParam as i32);
                }
                break;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if IsWindow(hwnd) != 0 {
            DestroyWindow(hwnd);
        }
        ACTIVE_MENU.with(|c| {
            c.try_borrow_mut()
                .ok()
                .and_then(|mut o| o.take())
                .and_then(|m| m.result)
                .unwrap_or(0)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrap_lines_breaks_long_unbreakable_paths() {
        let long_path = "C:\\VeryLongFolderName\\SubFolderWithLotsOfCharacters\\AnotherOne\\game.exe";
        let lines = wrap_lines(long_path, 24);
        assert!(lines.len() >= 3);
        assert!(lines.iter().all(|l| l.chars().count() <= 24));
        assert_eq!(lines.concat(), long_path);
    }

    #[test]
    fn step_menu_index_skips_separators_and_wraps() {
        let items = vec![
            MenuItem { label: "Toggle Overlay".into(), id: 1, checked: false, danger_hover: false },
            MenuItem { label: "Controller Mapping...".into(), id: 2, checked: false, danger_hover: false },
            MenuItem::separator(),
            MenuItem { label: "Launch on startup".into(), id: 3, checked: true, danger_hover: false },
            MenuItem::separator(),
            MenuItem { label: "Quit".into(), id: 4, checked: false, danger_hover: true },
        ];
        assert_eq!(step_menu_index(&items, None, 1), Some(0));
        assert_eq!(step_menu_index(&items, None, -1), Some(5));
        assert_eq!(step_menu_index(&items, Some(1), 1), Some(3));
        assert_eq!(step_menu_index(&items, Some(3), 1), Some(5));
        assert_eq!(step_menu_index(&items, Some(5), 1), Some(0));
        assert_eq!(step_menu_index(&items, Some(0), -1), Some(5));
        assert_eq!(step_menu_index(&items, Some(3), -1), Some(1));
        assert_eq!(step_menu_index(&[MenuItem::separator()], None, 1), None);
    }

    #[test]
    fn four_button_dialog_width_never_clips_left_margin() {
        let buttons = vec![
            DialogButton { label: "Don't use RHI", value: 3, primary: false, danger_hover: false },
            DialogButton { label: "Auto-Detect", value: 2, primary: false, danger_hover: false },
            DialogButton { label: "Cancel", value: 0, primary: false, danger_hover: false },
            DialogButton { label: "Change...", value: 1, primary: true, danger_hover: false },
        ];
        let base_w = dialog_base_width(&buttons);
        let d = DialogState {
            hwnd: std::ptr::null_mut(),
            scale: 1.0,
            width: base_w,
            height: 200,
            title: String::new(),
            lines: Vec::new(),
            icon: DialogIcon::Logo,
            buttons,
            hover_id: -1,
            tracking_mouse: false,
            focus_idx: 3,
            show_focus: false,
            checkbox_label: None,
            checkbox_checked: false,
            pad_get_state: None,
            pad_connected: false,
            pad_last_probe: Instant::now(),
            pad_prev: 0,
            pad_wait_release: false,
            dragging: false,
            drag_start: POINT { x: 0, y: 0 },
            result: None,
            cancel_value: 0,
        };
        let rects = d.button_rects();
        assert!(rects[0].x >= 22.0, "leftmost button x={} clipped margin", rects[0].x);
        assert!(rects[3].x + rects[3].w <= base_w as f32 - 22.0 + 0.01);
    }

    #[test]
    fn modal_guard_tracks_nested_depth() {
        MODAL_OPEN.store(0, Ordering::Relaxed);
        assert!(!is_modal_open());
        let outer = ModalGuard::acquire();
        assert!(is_modal_open());
        {
            let inner = ModalGuard::acquire();
            assert!(is_modal_open());
            drop(inner);
        }
        assert!(is_modal_open());
        drop(outer);
        assert!(!is_modal_open());
    }
}
