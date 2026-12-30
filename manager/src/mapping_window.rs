//! Embedded Controller Mapping page state and painter (rendered directly inside the main window).

use crate::bindings::{pad_mask, ControllerBindings, PadAction, PadStyle};
use crate::gfx::{theme, Canvas, HAlign, IconKind, RectF, Rgb};

pub const MAP_ROWS: &[(PadAction, &str)] = &[
    (PadAction::ToggleOverlay, "Toggle Overlay"),
    (PadAction::RowUp, "Navigate Up"),
    (PadAction::RowDown, "Navigate Down"),
    (PadAction::SliderLeft, "Left / Decrease"),
    (PadAction::SliderRight, "Right / Increase"),
    (PadAction::FineMinus, "Fine −  (0.1% / 1 nit / Size)"),
    (PadAction::FinePlus, "Fine +  (0.1% / 1 nit / Size)"),
    (PadAction::JumpMinus, "Jump −  (5% / 10 nits / Size)"),
    (PadAction::JumpPlus, "Jump +  (5% / 10 nits / Size)"),
    (PadAction::SelectButton, "Select / Confirm"),
    (PadAction::CloseOverlay, "Back / Close"),
    (PadAction::ResetSlider, "Reset Sliders (0%)"),
    (PadAction::ResetPosition, "Reset Pos / HDR / Size"),
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CaptureTarget {
    Any(PadAction),
    ToggleKey,
    TogglePad,
}

pub struct MappingState {
    pub capturing: Option<CaptureTarget>,
    captured_combo: u32,
    captured_keys: Vec<u32>,
    captured_keys_mods: u32,
    hint_text: String,
    hint_color: Rgb,
    pub hover_id: i32, // -1 none, 0..12 bind (0=ToggleKey), 100..112 clear (100=ToggleKey clear), 200 reset, 300 TogglePad bind, 301 TogglePad clear
    focus_id: i32,     // -1 none, 0..12 bind, 100..112 clear, 200 reset, 300 TogglePad bind, 301 TogglePad clear
    focused_by_mouse: bool,
    ignore_capture_until_release: bool,
    pub scroll_offset: i32,
}

impl MappingState {
    pub fn new() -> Self {
        Self {
            capturing: None,
            captured_combo: 0,
            captured_keys: Vec::new(),
            captured_keys_mods: 0,
            hint_text: "Click a binding, hold button(s) or key(s) & release (Esc cancels).".to_string(),
            hint_color: theme::TEXT_DIM,
            hover_id: -1,
            focus_id: -1,
            focused_by_mouse: false,
            ignore_capture_until_release: false,
            scroll_offset: 0,
        }
    }

    pub fn enter(&mut self) {
        self.capturing = None;
        self.captured_combo = 0;
        self.captured_keys.clear();
        self.captured_keys_mods = 0;
        self.hint_text = "Click a binding, hold button(s) or key(s) & release (Esc cancels).".to_string();
        self.hint_color = theme::TEXT_DIM;
        self.hover_id = -1;
        self.focus_id = -1;
        self.focused_by_mouse = false;
        self.ignore_capture_until_release = false;
        self.scroll_offset = 0;
    }

    #[inline]
    fn p(scale: f32, v: i32) -> f32 {
        (v as f32 * scale).round()
    }

    #[inline]
    fn pi(scale: f32, v: i32) -> i32 {
        (v as f32 * scale).round() as i32
    }

    fn list_top(scale: f32) -> i32 {
        Self::pi(scale, 78)
    }

    fn bottom_bar_h(scale: f32) -> i32 {
        Self::pi(scale, 56)
    }

    fn list_h(h: i32, scale: f32) -> i32 {
        (h - Self::list_top(scale) - Self::bottom_bar_h(scale)).max(Self::pi(scale, 72))
    }

    fn row_h(scale: f32) -> i32 {
        Self::pi(scale, 36)
    }

    fn content_height(scale: f32) -> i32 {
        MAP_ROWS.len() as i32 * Self::row_h(scale)
    }

    fn max_scroll(h: i32, scale: f32) -> i32 {
        (Self::content_height(scale) - Self::list_h(h, scale)).max(0)
    }

    fn scroll_gutter(h: i32, scale: f32) -> f32 {
        if Self::max_scroll(h, scale) > 0 {
            Self::p(scale, 10)
        } else {
            0.0
        }
    }

    fn card_rect(w: i32, h: i32, scale: f32) -> RectF {
        let pad = Self::p(scale, 24);
        let top = Self::list_top(scale) as f32;
        let avail_h = Self::list_h(h, scale) as f32;
        let card_h = (Self::content_height(scale) as f32)
            .min(avail_h)
            .max(Self::row_h(scale) as f32);
        RectF::new(
            pad,
            top,
            (w as f32 - pad * 2.0).max(Self::p(scale, 200)),
            card_h,
        )
    }

    fn clear_rect(&self, i: usize, w: i32, h: i32, scale: f32) -> RectF {
        let card = Self::card_rect(w, h, scale);
        let cw = Self::p(scale, 28);
        let ch = Self::p(scale, 28);
        let inner_pad = Self::p(scale, 12);
        let gutter = Self::scroll_gutter(h, scale);
        let y = card.y
            + ((i as i32) * Self::row_h(scale) - self.scroll_offset) as f32
            + Self::p(scale, 4);
        RectF::new(card.x + card.w - inner_pad - gutter - cw, y, cw, ch)
    }

    fn bind_rect(&self, i: usize, w: i32, h: i32, scale: f32) -> RectF {
        let cr = self.clear_rect(i, w, h, scale);
        let card = Self::card_rect(w, h, scale);
        let bw = (card.w * 0.38).clamp(Self::p(scale, 156), Self::p(scale, 224));
        let gap = Self::p(scale, 6);
        RectF::new(cr.x - gap - bw, cr.y, bw, cr.h)
    }

    /// Returns `(key_bind, key_clear, pad_bind, pad_clear)` side-by-side for row 0 (`Toggle Overlay`).
    fn toggle_rects(&self, w: i32, h: i32, scale: f32) -> (RectF, RectF, RectF, RectF) {
        let card = Self::card_rect(w, h, scale);
        let cw = Self::p(scale, 24);
        let ch = Self::p(scale, 28);
        let inner_pad = Self::p(scale, 12);
        let inner_gap = Self::p(scale, 4);
        let pair_gap = Self::p(scale, 8);
        let gutter = Self::scroll_gutter(h, scale);
        let right = card.x + card.w - inner_pad - gutter;
        let y = card.y + (-self.scroll_offset) as f32 + Self::p(scale, 4);
        let span = (card.w - Self::p(scale, 154) - gutter).max(Self::p(scale, 210));
        let bw = ((span - pair_gap - cw * 2.0 - inner_gap * 2.0) * 0.5).max(Self::p(scale, 72));

        let pad_clear = RectF::new(right - cw, y, cw, ch);
        let pad_bind = RectF::new(pad_clear.x - inner_gap - bw, y, bw, ch);
        let key_clear = RectF::new(pad_bind.x - pair_gap - cw, y, cw, ch);
        let key_bind = RectF::new(key_clear.x - inner_gap - bw, y, bw, ch);
        (key_bind, key_clear, pad_bind, pad_clear)
    }

    fn reset_rect(w: i32, h: i32, scale: f32) -> RectF {
        let pad = Self::p(scale, 24);
        let bw = Self::p(scale, 136);
        let bh = Self::p(scale, 32);
        let by = (h - Self::bottom_bar_h(scale)) as f32;
        RectF::new(
            w as f32 - pad - bw,
            by + (Self::bottom_bar_h(scale) as f32 - bh) * 0.5,
            bw,
            bh,
        )
    }

    fn hit(r: RectF, x: i32, y: i32) -> bool {
        let fx = x as f32;
        let fy = y as f32;
        fx >= r.x && fx <= r.x + r.w && fy >= r.y && fy <= r.y + r.h
    }

    pub fn clamp_scroll(&mut self, h: i32, scale: f32) {
        self.scroll_offset = self.scroll_offset.clamp(0, Self::max_scroll(h, scale));
    }

    pub fn scroll_by(&mut self, delta: i32, h: i32, scale: f32) -> bool {
        let max_s = Self::max_scroll(h, scale);
        if max_s <= 0 {
            return false;
        }
        let next = (self.scroll_offset + delta).clamp(0, max_s);
        if next != self.scroll_offset {
            self.scroll_offset = next;
            true
        } else {
            false
        }
    }

    fn ensure_focus_visible(&mut self, h: i32, scale: f32) {
        let len = MAP_ROWS.len() as i32;
        let row = if (0..len).contains(&self.focus_id) {
            self.focus_id
        } else if (100..100 + len).contains(&self.focus_id) {
            self.focus_id - 100
        } else if self.focus_id == 300 || self.focus_id == 301 {
            0
        } else {
            return;
        };
        let rh = Self::row_h(scale);
        let lh = Self::list_h(h, scale);
        let row_top = row * rh;
        let row_bot = row_top + rh;
        if row_top < self.scroll_offset {
            self.scroll_offset = row_top;
        } else if row_bot > self.scroll_offset + lh {
            self.scroll_offset = (row_bot - lh).max(0);
        }
        self.clamp_scroll(h, scale);
    }

    /// Returns `true` if the UI needs repainting.
    pub fn cancel_capture(&mut self) -> bool {
        if self.capturing.is_some() {
            self.capturing = None;
            self.captured_combo = 0;
            self.captured_keys.clear();
            self.captured_keys_mods = 0;
            self.hint_text = "Click a binding, hold button(s) or key(s) & release (Esc cancels).".to_string();
            self.hint_color = theme::TEXT_DIM;
            true
        } else {
            false
        }
    }

    /// Returns `(bindings_changed, needs_repaint)`.
    pub fn on_raw_mask(
        &mut self,
        mask: u32,
        bindings: &mut ControllerBindings,
        pad_style: PadStyle,
    ) -> (bool, bool) {
        let Some(target) = self.capturing else {
            return (false, false);
        };
        if target == CaptureTarget::ToggleKey {
            return (false, false);
        }
        if self.ignore_capture_until_release {
            if mask == 0 {
                self.ignore_capture_until_release = false;
            }
            return (false, false);
        }
        if mask != 0 {
            self.captured_keys.clear();
            self.captured_keys_mods = 0;
            let prev = self.captured_combo;
            self.captured_combo |= mask;
            return (false, self.captured_combo != prev);
        }
        if self.captured_combo != 0 {
            match target {
                CaptureTarget::TogglePad => {
                    bindings.double_tap_down_toggle = false;
                    bindings.toggle_overlay = self.captured_combo;
                    bindings.save();
                    self.hint_text = format!(
                        "Saved controller {}!",
                        bindings.format_toggle_pad_styled(pad_style)
                    );
                }
                CaptureTarget::Any(action) => {
                    if action == PadAction::ToggleOverlay {
                        bindings.double_tap_down_toggle = false;
                    }
                    bindings.set_key(action, 0);
                    bindings.set(action, self.captured_combo);
                    bindings.save();
                    self.hint_text = format!(
                        "Saved {}!",
                        bindings.format_action_styled(action, pad_style)
                    );
                }
                CaptureTarget::ToggleKey => return (false, false),
            }
            self.capturing = None;
            self.captured_combo = 0;
            self.captured_keys.clear();
            self.captured_keys_mods = 0;
            self.hint_color = theme::SUCCESS;
            return (true, true);
        }
        (false, false)
    }

    /// Records a held keyboard key (supports multi-key chords). Returns `true` if repaint needed.
    pub fn on_key_down_capture(&mut self, vk: u32, mods: u32) -> bool {
        let Some(target) = self.capturing else {
            return false;
        };
        if target == CaptureTarget::TogglePad {
            return false;
        }
        if matches!(vk, 0x10 | 0x11 | 0x12 | 0x5B | 0x5C | 0xA0..=0xA5) {
            return false;
        }
        let raw_vk = vk & 0xFFFF;
        self.captured_combo = 0;
        if self.captured_keys.is_empty() {
            self.captured_keys_mods = mods;
        } else {
            self.captured_keys_mods |= mods;
        }
        if !self.captured_keys.contains(&raw_vk) && self.captured_keys.len() < 4 {
            self.captured_keys.push(raw_vk);
            true
        } else {
            false
        }
    }

    /// Commits the captured key or multi-key chord once all held keys are released.
    /// Returns `true` if bindings changed (and repaint is needed).
    pub fn on_key_up_capture(&mut self, released_vk: u32, bindings: &mut ControllerBindings) -> bool {
        let Some(target) = self.capturing else {
            return false;
        };
        if target == CaptureTarget::TogglePad {
            return false;
        }
        let rel = released_vk & 0xFFFF;
        // Windows skips WM_KEYDOWN for PrintScreen (VK_SNAPSHOT = 0x2C) and only sends WM_KEYUP.
        if rel == 0x2C && !self.captured_keys.contains(&0x2C) && self.captured_keys.len() < 4 {
            self.captured_keys.push(0x2C);
        }
        if self.captured_keys.is_empty() {
            return false;
        }
        let still_held = self.captured_keys.iter().any(|&vk| {
            vk != rel
                && unsafe {
                    (windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(vk as i32)
                        as u16
                        & 0x8000)
                        != 0
                }
        });
        if still_held {
            return false;
        }
        let final_keys: Vec<u32> = if self.captured_keys.len() == 1 {
            vec![(self.captured_keys_mods << 16) | self.captured_keys[0]]
        } else {
            self.captured_keys.clone()
        };
        match target {
            CaptureTarget::ToggleKey => {
                bindings.set_key_chord(PadAction::ToggleOverlay, final_keys);
                bindings.save();
                self.hint_text = format!("Saved keyboard {}!", bindings.format_toggle_key());
            }
            CaptureTarget::Any(action) => {
                if action == PadAction::ToggleOverlay {
                    bindings.double_tap_down_toggle = false;
                }
                bindings.set(action, 0);
                bindings.set_key_chord(action, final_keys);
                bindings.save();
                self.hint_text = format!("Saved {}!", bindings.format_action(action));
            }
            CaptureTarget::TogglePad => return false,
        }
        self.capturing = None;
        self.captured_combo = 0;
        self.captured_keys.clear();
        self.captured_keys_mods = 0;
        self.hint_color = theme::SUCCESS;
        true
    }

    pub fn paint_body(
        &self,
        c: &Canvas,
        w: i32,
        h: i32,
        scale: f32,
        bindings: &ControllerBindings,
        pad_style: PadStyle,
    ) {
        let pad = Self::p(scale, 24);
        c.draw_text(
            &self.hint_text,
            RectF::new(
                pad,
                Self::p(scale, 52),
                (w as f32 - pad * 2.0).max(120.0),
                Self::p(scale, 22),
            ),
            8.25,
            false,
            self.hint_color,
            HAlign::Left,
            true,
        );

        let card = Self::card_rect(w, h, scale);
        let card_r = Self::p(scale, 8);
        c.fill_round_rect(card, card_r, theme::SEARCH_BG);
        c.set_clip(
            card.x + 1.0,
            card.y + 1.0,
            (card.w - 2.0).max(1.0),
            (card.h - 2.0).max(1.0),
        );

        let gutter = Self::scroll_gutter(h, scale);
        let text_x = card.x + Self::p(scale, 14);
        let rh = Self::row_h(scale);
        for (i, (action, label)) in MAP_ROWS.iter().enumerate() {
            let y = card.y + ((i as i32) * rh - self.scroll_offset) as f32;
            let is_toggle = *action == PadAction::ToggleOverlay;
            if is_toggle {
                let (kr, kcr, pr, pcr) = self.toggle_rects(w, h, scale);
                c.draw_text(
                    label,
                    RectF::new(
                        text_x,
                        y,
                        (kr.x - text_x - Self::p(scale, 10)).max(Self::p(scale, 60)),
                        rh as f32,
                    ),
                    9.25,
                    true,
                    theme::TEXT,
                    HAlign::Left,
                    true,
                );
                let draw_pair = |bind_r: RectF,
                                 clr_r: RectF,
                                 bind_id: i32,
                                 clr_id: i32,
                                 icon: IconKind,
                                 txt: &str,
                                 is_cap: bool,
                                 unbound: bool| {
                    let focused = self.focus_id == bind_id && !self.focused_by_mouse;
                    let bg = if is_cap {
                        theme::ACCENT
                    } else if focused {
                        theme::BTN_FOCUS_BG
                    } else if self.hover_id == bind_id {
                        theme::HOVER
                    } else {
                        theme::ELEVATED
                    };
                    let fg = if is_cap {
                        Rgb::rgb(255, 255, 255)
                    } else if unbound {
                        theme::TEXT_MUTE
                    } else {
                        theme::TEXT
                    };
                    c.draw_button(
                        bind_r,
                        Self::p(scale, 5),
                        txt,
                        icon,
                        bg,
                        if is_cap {
                            None
                        } else if focused {
                            Some(theme::BTN_FOCUS_BORDER)
                        } else {
                            Some(theme::BORDER)
                        },
                        fg,
                        8.0,
                        is_cap,
                        scale,
                    );
                    let clear_active = (self.focus_id == clr_id && !self.focused_by_mouse)
                        || self.hover_id == clr_id;
                    c.draw_button(
                        clr_r,
                        Self::p(scale, 5),
                        "",
                        IconKind::Close,
                        if clear_active {
                            theme::REMOVE_BTN_HOVER_BG
                        } else {
                            theme::ELEVATED
                        },
                        Some(if clear_active {
                            theme::REMOVE_BTN_HOVER_BORDER
                        } else {
                            theme::BORDER
                        }),
                        if clear_active {
                            theme::REMOVE_BTN_HOVER_FG
                        } else {
                            theme::TEXT_MUTE
                        },
                        8.5,
                        false,
                        scale,
                    );
                };

                let cap_k = self.capturing == Some(CaptureTarget::ToggleKey);
                let k_txt = if cap_k {
                    if !self.captured_keys.is_empty() {
                        if self.captured_keys.len() == 1 && self.captured_keys_mods != 0 {
                            ControllerBindings::format_vk(
                                (self.captured_keys_mods << 16) | self.captured_keys[0],
                            )
                        } else {
                            ControllerBindings::format_key_chord(&self.captured_keys)
                        }
                    } else {
                        "Press key...".to_string()
                    }
                } else {
                    bindings.format_toggle_key()
                };
                draw_pair(
                    kr,
                    kcr,
                    0,
                    100,
                    IconKind::Keyboard,
                    &k_txt,
                    cap_k,
                    !cap_k && k_txt == "Unbound",
                );

                let cap_p = self.capturing == Some(CaptureTarget::TogglePad);
                let p_txt = if cap_p {
                    if self.captured_combo != 0 {
                        pad_mask::format_styled(self.captured_combo, pad_style)
                    } else {
                        "Hold btn...".to_string()
                    }
                } else {
                    bindings.format_toggle_pad_styled(pad_style)
                };
                draw_pair(
                    pr,
                    pcr,
                    300,
                    301,
                    IconKind::Gamepad,
                    &p_txt,
                    cap_p,
                    !cap_p && p_txt == "Unbound",
                );
            } else {
                let br = self.bind_rect(i, w, h, scale);
                let cr = self.clear_rect(i, w, h, scale);
                c.draw_text(
                    label,
                    RectF::new(
                        text_x,
                        y,
                        (br.x - text_x - Self::p(scale, 12)).max(Self::p(scale, 80)),
                        rh as f32,
                    ),
                    9.25,
                    false,
                    theme::TEXT_DIM,
                    HAlign::Left,
                    true,
                );
                let is_cap = self.capturing == Some(CaptureTarget::Any(*action));
                let txt = if is_cap {
                    if !self.captured_keys.is_empty() {
                        if self.captured_keys.len() == 1 && self.captured_keys_mods != 0 {
                            ControllerBindings::format_vk(
                                (self.captured_keys_mods << 16) | self.captured_keys[0],
                            )
                        } else {
                            ControllerBindings::format_key_chord(&self.captured_keys)
                        }
                    } else if self.captured_combo != 0 {
                        pad_mask::format_styled(self.captured_combo, pad_style)
                    } else {
                        "Hold button/key...".to_string()
                    }
                } else {
                    bindings.format_action_styled(*action, pad_style)
                };
                let focused = self.focus_id == i as i32 && !self.focused_by_mouse;
                let bg = if is_cap {
                    theme::ACCENT
                } else if focused {
                    theme::BTN_FOCUS_BG
                } else if self.hover_id == i as i32 {
                    theme::HOVER
                } else {
                    theme::ELEVATED
                };
                c.draw_button(
                    br,
                    Self::p(scale, 5),
                    &txt,
                    IconKind::None,
                    bg,
                    if is_cap {
                        None
                    } else if focused {
                        Some(theme::BTN_FOCUS_BORDER)
                    } else {
                        Some(theme::BORDER)
                    },
                    if is_cap { Rgb::rgb(255, 255, 255) } else { theme::TEXT },
                    8.5,
                    is_cap,
                    scale,
                );
                let clear_active = (self.focus_id == 100 + i as i32 && !self.focused_by_mouse)
                    || self.hover_id == 100 + i as i32;
                c.draw_button(
                    cr,
                    Self::p(scale, 5),
                    "",
                    IconKind::Close,
                    if clear_active {
                        theme::REMOVE_BTN_HOVER_BG
                    } else {
                        theme::ELEVATED
                    },
                    Some(if clear_active {
                        theme::REMOVE_BTN_HOVER_BORDER
                    } else {
                        theme::BORDER
                    }),
                    if clear_active {
                        theme::REMOVE_BTN_HOVER_FG
                    } else {
                        theme::TEXT_MUTE
                    },
                    8.5,
                    false,
                    scale,
                );
            }
            if i + 1 < MAP_ROWS.len() {
                let ly = y + rh as f32;
                c.draw_line(
                    text_x,
                    ly,
                    card.x + card.w - Self::p(scale, 14) - gutter,
                    ly,
                    theme::DIVIDER,
                    1.0,
                );
            }
        }

        let max_s = Self::max_scroll(h, scale);
        if max_s > 0 {
            let ch = Self::content_height(scale).max(1) as f32;
            let th_track = (card.h - Self::p(scale, 8)).max(Self::p(scale, 20));
            let thumb_h = (th_track * (card.h / ch)).max(Self::p(scale, 28));
            let thumb_y = card.y
                + Self::p(scale, 4)
                + (th_track - thumb_h) * (self.scroll_offset as f32 / max_s as f32);
            let bar_w = (4.0 * scale).max(4.0);
            let bar_x = card.x + card.w - Self::p(scale, 10) + (Self::p(scale, 10) - bar_w) * 0.5;
            c.fill_round_rect(
                RectF::new(bar_x, thumb_y, bar_w, thumb_h),
                bar_w * 0.5,
                theme::SCROLL_THUMB,
            );
        }

        c.reset_clip();
        c.draw_round_rect(card, card_r, theme::BORDER, 1.0);

        let reset_focused = self.focus_id == 200 && !self.focused_by_mouse;
        c.draw_button(
            Self::reset_rect(w, h, scale),
            Self::p(scale, 6),
            "Reset defaults",
            IconKind::Undo,
            if reset_focused {
                theme::BTN_FOCUS_BG
            } else if self.hover_id == 200 {
                theme::HOVER
            } else {
                theme::ELEVATED
            },
            Some(if reset_focused {
                theme::BTN_FOCUS_BORDER
            } else {
                theme::BORDER
            }),
            theme::TEXT,
            8.5,
            false,
            scale,
        );
    }

    pub fn move_focus_vertical(&mut self, h: i32, scale: f32, delta: i32) {
        let len = MAP_ROWS.len() as i32;
        self.hover_id = -1;
        self.focused_by_mouse = false;
        self.focus_id = if self.focus_id == 300 {
            if delta > 0 { 1 } else { len - 1 }
        } else if self.focus_id == 301 {
            if delta > 0 { 101 } else { 100 + len - 1 }
        } else if (0..len).contains(&self.focus_id) {
            (self.focus_id + delta).rem_euclid(len)
        } else if (100..100 + len).contains(&self.focus_id) {
            100 + ((self.focus_id - 100) + delta).rem_euclid(len)
        } else {
            0
        };
        self.ensure_focus_visible(h, scale);
    }

    pub fn move_focus_horizontal(&mut self) -> bool {
        let len = MAP_ROWS.len() as i32;
        self.hover_id = -1;
        self.focused_by_mouse = false;
        self.focus_id = match self.focus_id {
            0 => 100,
            100 => 300,
            300 => 301,
            301 => 0,
            id if (1..len).contains(&id) => 100 + id,
            id if (101..100 + len).contains(&id) => id - 100,
            _ => return false,
        };
        true
    }

    pub fn toggle_bottom_focus(&mut self) {
        self.hover_id = -1;
        self.focused_by_mouse = false;
        self.focus_id = if self.focus_id == 200 { -1 } else { 200 };
    }

    /// Returns `true` if the page should return to Games; otherwise clears one level of selection.
    pub fn back_pressed(&mut self) -> bool {
        let len = MAP_ROWS.len() as i32;
        if self.focus_id == 301 {
            self.focus_id = 300;
            false
        } else if self.focus_id == 300 {
            self.focus_id = 0;
            false
        } else if (100..100 + len).contains(&self.focus_id) {
            self.focus_id -= 100;
            false
        } else if self.focus_id == 200 || (0..len).contains(&self.focus_id) {
            self.focus_id = -1;
            false
        } else {
            true
        }
    }

    pub fn press_focused(&mut self, bindings: &mut ControllerBindings) -> (bool, bool) {
        let id = self.focus_id;
        if id < 0 {
            return (false, false);
        }
        self.activate_id(id, bindings, true)
    }

    /// Returns `(bindings_changed, needs_repaint)`.
    fn activate_id(
        &mut self,
        id: i32,
        bindings: &mut ControllerBindings,
        from_controller: bool,
    ) -> (bool, bool) {
        if id == 200 {
            self.capturing = None;
            self.captured_combo = 0;
            self.captured_keys.clear();
            self.captured_keys_mods = 0;
            bindings.reset_defaults();
            bindings.double_tap_down_toggle = false;
            bindings.save();
            self.hint_text = "Defaults restored.".to_string();
            self.hint_color = theme::SUCCESS;
            return (true, true);
        }
        if id == 0 {
            self.capturing = Some(CaptureTarget::ToggleKey);
            self.captured_combo = 0;
            self.captured_keys.clear();
            self.captured_keys_mods = 0;
            self.ignore_capture_until_release = false;
            self.hint_text = "Press key(s) & release (Esc cancels).".to_string();
            self.hint_color = theme::ACCENT;
            return (false, true);
        }
        if id == 300 {
            self.capturing = Some(CaptureTarget::TogglePad);
            self.captured_combo = 0;
            self.captured_keys.clear();
            self.captured_keys_mods = 0;
            self.ignore_capture_until_release = from_controller;
            self.hint_text = "Hold controller button(s) & release (Esc cancels).".to_string();
            self.hint_color = theme::ACCENT;
            return (false, true);
        }
        if id == 100 {
            let _ = self.cancel_capture();
            bindings.set_key(PadAction::ToggleOverlay, 0);
            bindings.save();
            return (true, true);
        }
        if id == 301 {
            let _ = self.cancel_capture();
            bindings.double_tap_down_toggle = false;
            bindings.toggle_overlay = 0;
            bindings.save();
            return (true, true);
        }
        if (1..MAP_ROWS.len() as i32).contains(&id) {
            let (action, _) = MAP_ROWS[id as usize];
            self.capturing = Some(CaptureTarget::Any(action));
            self.captured_combo = 0;
            self.captured_keys.clear();
            self.captured_keys_mods = 0;
            self.ignore_capture_until_release = from_controller;
            self.hint_text = "Hold button(s) or key(s) together & release (Esc cancels).".to_string();
            self.hint_color = theme::ACCENT;
            return (false, true);
        }
        if (101..100 + MAP_ROWS.len() as i32).contains(&id) {
            let (action, _) = MAP_ROWS[(id - 100) as usize];
            let _ = self.cancel_capture();
            bindings.set(action, 0);
            bindings.set_key(action, 0);
            bindings.save();
            return (true, true);
        }
        (false, false)
    }

    pub fn on_mouse_move(&mut self, x: i32, y: i32, w: i32, h: i32, scale: f32) -> bool {
        let mut hov = -1;
        if x >= 0 && y >= 0 && x <= w && y <= h {
            if Self::hit(Self::reset_rect(w, h, scale), x, y) {
                hov = 200;
            } else {
                let card = Self::card_rect(w, h, scale);
                if Self::hit(card, x, y) {
                    let (kr, kcr, pr, pcr) = self.toggle_rects(w, h, scale);
                    if Self::hit(kr, x, y) {
                        hov = 0;
                    } else if Self::hit(kcr, x, y) {
                        hov = 100;
                    } else if Self::hit(pr, x, y) {
                        hov = 300;
                    } else if Self::hit(pcr, x, y) {
                        hov = 301;
                    } else {
                        for i in 1..MAP_ROWS.len() {
                            if Self::hit(self.bind_rect(i, w, h, scale), x, y) {
                                hov = i as i32;
                                break;
                            }
                            if Self::hit(self.clear_rect(i, w, h, scale), x, y) {
                                hov = 100 + i as i32;
                                break;
                            }
                        }
                    }
                }
            }
        }
        let mut focus_changed = false;
        if hov >= 0 {
            self.focused_by_mouse = true;
            if hov != self.focus_id {
                self.focus_id = hov;
                focus_changed = true;
            }
        } else if self.focused_by_mouse && self.capturing.is_none() && self.focus_id >= 0 {
            self.focus_id = -1;
            self.focused_by_mouse = false;
            focus_changed = true;
        }
        if hov != self.hover_id || focus_changed {
            self.hover_id = hov;
            true
        } else {
            false
        }
    }

    pub fn on_mouse_leave(&mut self) -> bool {
        let mut changed = self.hover_id != -1;
        self.hover_id = -1;
        if self.focused_by_mouse && self.capturing.is_none() && self.focus_id >= 0 {
            self.focus_id = -1;
            self.focused_by_mouse = false;
            changed = true;
        }
        changed
    }

    /// Returns `(bindings_changed, needs_repaint)`.
    pub fn on_mouse_down(
        &mut self,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        scale: f32,
        bindings: &mut ControllerBindings,
    ) -> (bool, bool) {
        if Self::hit(Self::reset_rect(w, h, scale), x, y) {
            return self.activate_id(200, bindings, false);
        }
        let card = Self::card_rect(w, h, scale);
        if Self::hit(card, x, y) {
            let (kr, kcr, pr, pcr) = self.toggle_rects(w, h, scale);
            for (r, id) in [(kr, 0), (kcr, 100), (pr, 300), (pcr, 301)] {
                if Self::hit(r, x, y) {
                    self.focus_id = id;
                    return self.activate_id(id, bindings, false);
                }
            }
            for i in 1..MAP_ROWS.len() {
                if Self::hit(self.bind_rect(i, w, h, scale), x, y) {
                    self.focus_id = i as i32;
                    return self.activate_id(i as i32, bindings, false);
                }
                if Self::hit(self.clear_rect(i, w, h, scale), x, y) {
                    self.focus_id = 100 + i as i32;
                    return self.activate_id(100 + i as i32, bindings, false);
                }
            }
        }
        (false, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mapping_fits_all_rows_at_default_size_and_scrolls_when_small() {
        assert_eq!(MappingState::max_scroll(610, 1.0), 0);
        assert!(MappingState::max_scroll(380, 1.0) > 0);
        let mut st = MappingState::new();
        assert!(st.scroll_by(120, 380, 1.0));
        assert!(st.scroll_offset > 0);
        st.move_focus_vertical(380, 1.0, -1);
        assert_eq!(st.focus_id, 0);
        assert_eq!(st.scroll_offset, 0);
        st.clamp_scroll(610, 1.0);
        assert_eq!(st.scroll_offset, 0);
    }

    #[test]
    fn toggle_row_dual_rects_non_overlapping_and_independent() {
        let mut st = MappingState::new();
        for w in [440, 530] {
            let (kr, kcr, pr, pcr) = st.toggle_rects(w, 610, 1.0);
            assert!(kr.x - (24.0 + 14.0) - 10.0 >= 112.0);
            assert!(kr.x + kr.w < kcr.x);
            assert!(kcr.x + kcr.w < pr.x);
            assert!(pr.x + pr.w < pcr.x);
            assert!(pcr.x + pcr.w <= w as f32 - 24.0);
        }

        let mut b = ControllerBindings::default();
        // Bind controller without touching keyboard
        let _ = st.activate_id(300, &mut b, false);
        assert_eq!(st.capturing, Some(CaptureTarget::TogglePad));
        assert!(!st.on_key_down_capture(0x41, 0)); // ignores keyboard while capturing pad
        let _ = st.on_raw_mask(pad_mask::LEFT_SHOULDER | pad_mask::RIGHT_SHOULDER, &mut b, PadStyle::Xbox);
        let (changed, _) = st.on_raw_mask(0, &mut b, PadStyle::Xbox);
        assert!(changed);
        assert_eq!(b.format_toggle_key(), "Ctrl + Alt + D");
        assert_eq!(b.format_toggle_pad(), "LB + RB");

        // Clear keyboard only
        let (changed, _) = st.activate_id(100, &mut b, false);
        assert!(changed);
        assert_eq!(b.format_toggle_key(), "Unbound");
        assert_eq!(b.format_toggle_pad(), "LB + RB");
    }
}
