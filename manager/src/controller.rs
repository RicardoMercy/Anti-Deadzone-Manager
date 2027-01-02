use crate::bindings::{pad_mask, ControllerBindings, PadAction, PadStyle};
use crate::core::to_wide;
use crate::ps_pad::{PsModel, PsPadReader};
use std::time::Instant;
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct XInputGamepad {
    pub buttons: u16,
    pub left_trigger: u8,
    pub right_trigger: u8,
    pub thumb_lx: i16,
    pub thumb_ly: i16,
    pub thumb_rx: i16,
    pub thumb_ry: i16,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct XInputStateEx {
    pub packet_number: u32,
    pub gamepad: XInputGamepad,
    pub padding_reserved: u32,
}

type FnGetStateEx = unsafe extern "system" fn(u32, *mut XInputStateEx) -> u32;

pub enum ControllerEvent {
    RawMaskSampled(u32),
    ToggleOverlay,
    MoveRow(i32),
    MoveCol(i32),
    AdjustSlider(f64),
    MoveOverlayBy(i32, i32),
    MoveOverlayEnded,
    SelectPressed,
    SecondaryPressed,
    CloseOverlay,
    ExitMoveMode,
    TabSwitch(i32, bool),  // Fine: LT/RT on header buttons; (delta, is_repeat)
    JumpSwitch(i32, bool), // Jump: LB/RB on header buttons / main & mapping focus; (delta, is_repeat)
    ResetPressed,
}

pub struct ControllerNav {
    get_state_ex: Option<FnGetStateEx>,
    get_state: Option<FnGetStateEx>,
    ps_reader: PsPadReader,
    last_xi_input_mask: u32,
    last_ps_input_mask: u32,
    active_style: PadStyle,
    style_changed: bool,
    last_source_ps: bool,
    last_slot: Option<u32>,
    last_packet: u32,
    last_probe: Instant,
    prev_mask: u32,
    active_chords: u32,
    active_keys: u32,
    hold_dir: i32,
    hold_start: Instant,
    last_repeat: Instant,
    row_hold_dir: i32,
    row_hold_start: Instant,
    row_last_repeat: Instant,
    hdr_fine_dir: i32,
    hdr_fine_start: Instant,
    hdr_fine_last: Instant,
    hdr_jump_dir: i32,
    hdr_jump_start: Instant,
    hdr_jump_last: Instant,
    last_down_tap: Option<Instant>,
    was_moving_overlay: bool,
    secondary_down: bool,
    pub is_capturing: bool,
    pub is_on_slider: bool,
    pub is_on_hdr_btn: bool,
    pub is_on_resize_btn: bool,
    pub is_move_mode: bool,
    pub use_os_toggle_hotkey: bool,
}

fn choose_pad_source(
    xi: Option<XInputStateEx>,
    xi_active: bool,
    ps: Option<(XInputStateEx, PsModel)>,
    ps_active: bool,
    last_source_ps: bool,
    current_style: PadStyle,
) -> (Option<XInputStateEx>, bool, PadStyle) {
    match (xi, ps) {
        (Some(x), None) => (Some(x), false, PadStyle::Xbox),
        (None, Some((p, model))) => (Some(p), true, model.to_pad_style()),
        (None, None) => (None, false, current_style),
        (Some(x), Some((p, model))) => {
            if xi_active && ps_active {
                // DS4Windows / Steam Input mirrors physical Sony input onto XInput: prefer XInput to prevent double-input.
                (Some(x), false, PadStyle::Xbox)
            } else if ps_active {
                (Some(p), true, model.to_pad_style())
            } else if xi_active {
                (Some(x), false, PadStyle::Xbox)
            } else if last_source_ps {
                (Some(p), true, model.to_pad_style())
            } else {
                (Some(x), false, PadStyle::Xbox)
            }
        }
    }
}

impl ControllerNav {
    pub fn last_mask(&self) -> u32 {
        self.prev_mask
    }
    pub fn active_style(&self) -> PadStyle {
        self.active_style
    }
    pub fn take_style_changed(&mut self) -> bool {
        std::mem::take(&mut self.style_changed)
    }
    pub fn set_hid_active(&mut self, active: bool) {
        self.ps_reader.set_active(active);
    }
    fn set_style(&mut self, style: PadStyle) {
        if style != self.active_style {
            self.active_style = style;
            self.style_changed = true;
        }
    }
    pub fn new() -> Self {
        let (get_state_ex, get_state) = unsafe {
            let dll = to_wide(&crate::core::system_xinput_path().to_string_lossy());
            let hmod = LoadLibraryW(dll.as_ptr());
            if hmod.is_null() {
                (None, None)
            } else {
                let p_ex = GetProcAddress(hmod, 100usize as *const u8)
                    .map(|f| std::mem::transmute::<_, FnGetStateEx>(f));
                let p_std = GetProcAddress(hmod, b"XInputGetState\0".as_ptr())
                    .map(|f| std::mem::transmute::<_, FnGetStateEx>(f));
                (p_ex, p_std)
            }
        };
        let now = Instant::now();
        Self {
            get_state_ex,
            get_state,
            ps_reader: PsPadReader::new(),
            last_xi_input_mask: 0,
            last_ps_input_mask: 0,
            active_style: PadStyle::Xbox,
            style_changed: false,
            last_source_ps: false,
            last_slot: None,
            last_packet: 0,
            last_probe: now - std::time::Duration::from_secs(2),
            prev_mask: 0,
            active_chords: 0,
            active_keys: 0,
            hold_dir: 0,
            hold_start: now,
            last_repeat: now,
            row_hold_dir: 0,
            row_hold_start: now,
            row_last_repeat: now,
            hdr_fine_dir: 0,
            hdr_fine_start: now,
            hdr_fine_last: now,
            hdr_jump_dir: 0,
            hdr_jump_start: now,
            hdr_jump_last: now,
            last_down_tap: None,
            was_moving_overlay: false,
            secondary_down: false,
            is_capturing: false,
            is_on_slider: false,
            is_on_hdr_btn: false,
            is_on_resize_btn: false,
            is_move_mode: false,
            use_os_toggle_hotkey: false,
        }
    }

    fn read_xinput_state(&mut self) -> Option<XInputStateEx> {
        let mut st = XInputStateEx::default();
        let read_slot = |slot: u32, st: &mut XInputStateEx| -> bool {
            unsafe {
                if let Some(f) = self.get_state_ex {
                    f(slot, st) == 0
                } else if let Some(f) = self.get_state {
                    f(slot, st) == 0
                } else {
                    false
                }
            }
        };
        if let Some(slot) = self.last_slot {
            if read_slot(slot, &mut st) {
                let pkt_changed = st.packet_number != self.last_packet;
                self.last_packet = st.packet_number;
                let stick_moved = st.gamepad.thumb_lx.unsigned_abs() > 8000
                    || st.gamepad.thumb_ly.unsigned_abs() > 8000
                    || st.gamepad.thumb_rx.unsigned_abs() > 8000
                    || st.gamepad.thumb_ry.unsigned_abs() > 8000;
                let active = pkt_changed
                    || stick_moved
                    || st.gamepad.buttons != 0
                    || st.gamepad.left_trigger > 160
                    || st.gamepad.right_trigger > 160;
                // If current controller is completely idle, rarely check other slots (0 hitches in-game).
                if !active && (self.is_capturing || self.last_probe.elapsed().as_millis() >= 2000) {
                    self.last_probe = Instant::now();
                    let mut other = XInputStateEx::default();
                    for i in 0..4u32 {
                        if i == slot {
                            continue;
                        }
                        if read_slot(i, &mut other)
                            && (other.gamepad.buttons != 0
                                || other.gamepad.left_trigger > 160
                                || other.gamepad.right_trigger > 160
                                || other.gamepad.thumb_lx.unsigned_abs() > 8000
                                || other.gamepad.thumb_ly.unsigned_abs() > 8000
                                || other.gamepad.thumb_rx.unsigned_abs() > 8000
                                || other.gamepad.thumb_ry.unsigned_abs() > 8000)
                        {
                            self.last_slot = Some(i);
                            self.last_packet = other.packet_number;
                            return Some(other);
                        }
                    }
                }
                return Some(st);
            }
            self.last_slot = None;
            self.last_packet = 0;
            // Immediately scan remaining slots on disconnect before backing off.
            for i in 0..4u32 {
                if i != slot && read_slot(i, &mut st) {
                    self.last_slot = Some(i);
                    self.last_probe = Instant::now();
                    return Some(st);
                }
            }
            self.last_probe = Instant::now();
            return None;
        }
        // Back off empty-slot probing to 1 Hz when no controller is connected (0% idle overhead).
        if !self.is_capturing && self.last_probe.elapsed().as_millis() < 1000 {
            return None;
        }
        self.last_probe = Instant::now();
        let mut first_connected: Option<(u32, XInputStateEx)> = None;
        for i in 0..4u32 {
            if read_slot(i, &mut st) {
                if st.gamepad.buttons != 0
                    || st.gamepad.left_trigger > 160
                    || st.gamepad.right_trigger > 160
                {
                    self.last_slot = Some(i);
                    return Some(st);
                }
                if first_connected.is_none() {
                    first_connected = Some((i, st));
                }
            }
        }
        if let Some((i, st)) = first_connected {
            self.last_slot = Some(i);
            return Some(st);
        }
        None
    }

    fn input_mask(st: &XInputStateEx) -> u32 {
        let mut mask = st.gamepad.buttons as u32;
        if st.gamepad.left_trigger > 160 {
            mask |= pad_mask::LT;
        }
        if st.gamepad.right_trigger > 160 {
            mask |= pad_mask::RT;
        }
        mask
    }

    fn is_state_active(st: &XInputStateEx, prev_input_mask: u32) -> bool {
        let cur_mask = Self::input_mask(st);
        cur_mask != 0
            || cur_mask != prev_input_mask
            || st.gamepad.thumb_lx.unsigned_abs() > 8000
            || st.gamepad.thumb_ly.unsigned_abs() > 8000
            || st.gamepad.thumb_rx.unsigned_abs() > 8000
            || st.gamepad.thumb_ry.unsigned_abs() > 8000
    }

    fn read_state(&mut self) -> Option<XInputStateEx> {
        let xi = self.read_xinput_state();
        let ps = self.ps_reader.read_state(self.is_capturing, xi.is_some());
        let xi_active = xi
            .as_ref()
            .is_some_and(|s| Self::is_state_active(s, self.last_xi_input_mask));
        let ps_active = ps
            .as_ref()
            .is_some_and(|(s, _)| Self::is_state_active(s, self.last_ps_input_mask));
        self.last_xi_input_mask = xi.as_ref().map_or(0, Self::input_mask);
        self.last_ps_input_mask = ps.as_ref().map_or(0, |(s, _)| Self::input_mask(s));

        let (chosen, use_ps, style) = choose_pad_source(
            xi,
            xi_active,
            ps,
            ps_active,
            self.last_source_ps,
            self.active_style,
        );
        self.last_source_ps = use_ps;
        self.set_style(style);
        chosen
    }

    pub fn poll(&mut self, bindings: &ControllerBindings, overlay_open: bool) -> Vec<ControllerEvent> {
        let state = self.read_state();
        self.poll_input(bindings, overlay_open, state, |key| unsafe {
            (windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(key) as u16 & 0x8000) != 0
        })
    }

    fn poll_input(
        &mut self,
        bindings: &ControllerBindings,
        overlay_open: bool,
        state: Option<XInputStateEx>,
        down: impl Fn(i32) -> bool,
    ) -> Vec<ControllerEvent> {
        let mut events = Vec::new();
        // Keyboard chords must still work when the pad is absent or reconnecting.
        if state.is_none() {
            self.last_down_tap = None;
            self.secondary_down = false;
        }
        let state = state.unwrap_or_default();
        let mut mask = state.gamepad.buttons as u32;
        if state.gamepad.left_trigger > 160 {
            mask |= pad_mask::LT;
        }
        if state.gamepad.right_trigger > 160 {
            mask |= pad_mask::RT;
        }

        if self.is_capturing {
            events.push(ControllerEvent::RawMaskSampled(mask));
            self.prev_mask = mask;
            self.active_chords = 0;
            self.hold_dir = 0;
            self.row_hold_dir = 0;
            self.hdr_fine_dir = 0;
            self.hdr_jump_dir = 0;
            self.secondary_down = (mask & pad_mask::BTN_X) != 0;
            return events;
        }

        let chord_just_pressed = |chords: &mut u32, action: PadAction, cur_mask: u32| -> bool {
            let bit = action.bit();
            let req = bindings.get(action);
            if req == 0 {
                *chords &= !bit;
                return false;
            }
            let held = (cur_mask & req) == req;
            if held && (*chords & bit) == 0 {
                *chords |= bit;
                return true;
            }
            if !held {
                *chords &= !bit;
            }
            false
        };

        let down_just =
            (mask & pad_mask::DPAD_DOWN) != 0 && (self.prev_mask & pad_mask::DPAD_DOWN) == 0;
        if bindings.double_tap_down_toggle && down_just {
            let now = Instant::now();
            if let Some(prev) = self.last_down_tap {
                if now.duration_since(prev).as_millis() <= 360 {
                    self.last_down_tap = None;
                    self.prev_mask = mask;
                    events.push(ControllerEvent::ToggleOverlay);
                    return events;
                }
            }
            self.last_down_tap = Some(now);
        }

        let key_held = |packed: u32| -> bool {
            if packed == 0 {
                return false;
            }
            let mods = packed >> 16;
            let vk = (packed & 0xFFFF) as i32;
            let ctrl = (mods & 1) != 0;
            let alt = (mods & 2) != 0;
            let shift = (mods & 4) != 0;
            down(vk) && down(0x11) == ctrl && down(0x12) == alt && down(0x10) == shift
        };

        let key_chord_held = |action: PadAction| -> bool {
            let chord = bindings.get_key_chord_small(action);
            !chord.is_empty() && chord.as_slice().iter().all(|&packed| key_held(packed))
        };

        let key_just_pressed = |keys: &mut u32, action: PadAction| -> bool {
            let bit = action.bit();
            let held = key_chord_held(action);
            if held && (*keys & bit) == 0 {
                *keys |= bit;
                return true;
            }
            if !held {
                *keys &= !bit;
            }
            false
        };

        if chord_just_pressed(&mut self.active_chords, PadAction::ToggleOverlay, mask)
            || (!self.use_os_toggle_hotkey
                && key_just_pressed(&mut self.active_keys, PadAction::ToggleOverlay))
        {
            self.prev_mask = mask;
            events.push(ControllerEvent::ToggleOverlay);
            return events;
        }

        if !overlay_open {
            if self.active_chords != 0 || self.active_keys != 0 {
                for &a in PadAction::ALL {
                    if a == PadAction::ToggleOverlay {
                        continue;
                    }
                    let bit = a.bit();
                    if (self.active_chords & bit) != 0 {
                        let req = bindings.get(a);
                        if req == 0 || (mask & req) != req {
                            self.active_chords &= !bit;
                        }
                    }
                    if (self.active_keys & bit) != 0 && !key_chord_held(a) {
                        self.active_keys &= !bit;
                    }
                }
            }
            self.prev_mask = mask;
            self.hold_dir = 0;
            self.row_hold_dir = 0;
            self.hdr_fine_dir = 0;
            self.hdr_jump_dir = 0;
            self.secondary_down = (mask & pad_mask::BTN_X) != 0;
            return events;
        }

        let candidates = [
            PadAction::RowUp,
            PadAction::RowDown,
            PadAction::SliderLeft,
            PadAction::SliderRight,
            PadAction::FineMinus,
            PadAction::FinePlus,
            PadAction::JumpMinus,
            PadAction::JumpPlus,
            PadAction::SelectButton,
            PadAction::CloseOverlay,
            PadAction::Reset,
        ];

        let mut active_long_mask = 0u32;
        for a in candidates.iter().chain(std::iter::once(&PadAction::ToggleOverlay)) {
            let req = bindings.get(*a);
            if req != 0 && pad_mask::pop_count(req) >= 2 && (mask & req) == req {
                active_long_mask |= req;
            }
        }
        let is_suppressed = |a: PadAction| -> bool {
            let req = bindings.get(a);
            req != 0 && pad_mask::pop_count(req) == 1 && (active_long_mask & req) == req
        };

        // Move Mode: sticks OR D-Pad reposition overlay; A/B locks & saves
        if self.is_move_mode {
            const R_DEAD: i32 = 7500;
            let lx = state.gamepad.thumb_lx as i32;
            let ly = state.gamepad.thumb_ly as i32;
            let rx = state.gamepad.thumb_rx as i32;
            let ry = state.gamepad.thumb_ry as i32;
            let mx = if rx.abs() > R_DEAD {
                rx
            } else if lx.abs() > R_DEAD {
                lx
            } else {
                0
            };
            let my = if ry.abs() > R_DEAD {
                ry
            } else if ly.abs() > R_DEAD {
                ly
            } else {
                0
            };
            let mut dx = 0i32;
            let mut dy = 0i32;
            if mx != 0 {
                dx = (((mx.abs() - R_DEAD) as f64 / (32767 - R_DEAD) as f64)
                    * mx.signum() as f64
                    * 14.0)
                    .round() as i32;
            }
            if my != 0 {
                dy = (-((my.abs() - R_DEAD) as f64 / (32767 - R_DEAD) as f64)
                    * my.signum() as f64
                    * 14.0)
                    .round() as i32;
            }
            if (mask & pad_mask::DPAD_LEFT) != 0 {
                dx -= 8;
            }
            if (mask & pad_mask::DPAD_RIGHT) != 0 {
                dx += 8;
            }
            if (mask & pad_mask::DPAD_UP) != 0 {
                dy -= 8;
            }
            if (mask & pad_mask::DPAD_DOWN) != 0 {
                dy += 8;
            }
            if dx != 0 || dy != 0 {
                self.was_moving_overlay = true;
                events.push(ControllerEvent::MoveOverlayBy(dx, dy));
            } else if self.was_moving_overlay {
                self.was_moving_overlay = false;
                events.push(ControllerEvent::MoveOverlayEnded);
            }
            if (chord_just_pressed(&mut self.active_chords, PadAction::Reset, mask)
                && !is_suppressed(PadAction::Reset))
                || key_just_pressed(&mut self.active_keys, PadAction::Reset)
            {
                events.push(ControllerEvent::ResetPressed);
            }
            if (chord_just_pressed(&mut self.active_chords, PadAction::SelectButton, mask)
                && !is_suppressed(PadAction::SelectButton))
                || key_just_pressed(&mut self.active_keys, PadAction::SelectButton)
                || (chord_just_pressed(&mut self.active_chords, PadAction::CloseOverlay, mask)
                    && !is_suppressed(PadAction::CloseOverlay))
                || key_just_pressed(&mut self.active_keys, PadAction::CloseOverlay)
            {
                events.push(ControllerEvent::ExitMoveMode);
            }
            self.prev_mask = mask;
            self.secondary_down = (mask & pad_mask::BTN_X) != 0;
            return events;
        }
        if self.was_moving_overlay {
            self.was_moving_overlay = false;
            events.push(ControllerEvent::MoveOverlayEnded);
        }

        // Allow D-Pad Up/Down to switch rows only outside slider edit mode (prevents accidental
        // diagonal row slips while tuning a slider).
        if self.is_on_slider {
            self.row_hold_dir = 0;
        } else {
            let up_req = bindings.get(PadAction::RowUp);
            let down_req = bindings.get(PadAction::RowDown);
            let up_held = ((up_req != 0 && (mask & up_req) == up_req) && !is_suppressed(PadAction::RowUp))
                || key_chord_held(PadAction::RowUp);
            let down_held = ((down_req != 0 && (mask & down_req) == down_req) && !is_suppressed(PadAction::RowDown))
                || key_chord_held(PadAction::RowDown);
            let row_dir = if down_held {
                1
            } else if up_held {
                -1
            } else {
                0
            };
            if row_dir == 0 {
                self.row_hold_dir = 0;
            } else if row_dir != self.row_hold_dir {
                let now = Instant::now();
                self.row_hold_dir = row_dir;
                self.row_hold_start = now;
                self.row_last_repeat = now;
                events.push(ControllerEvent::MoveRow(row_dir));
            } else {
                let now = Instant::now();
                if now.duration_since(self.row_hold_start).as_millis() >= 360
                    && now.duration_since(self.row_last_repeat).as_millis() >= 75
                {
                    self.row_last_repeat = now;
                    events.push(ControllerEvent::MoveRow(row_dir));
                }
            }
        }
        if (chord_just_pressed(&mut self.active_chords, PadAction::CloseOverlay, mask)
            && !is_suppressed(PadAction::CloseOverlay))
            || key_just_pressed(&mut self.active_keys, PadAction::CloseOverlay)
        {
            events.push(ControllerEvent::CloseOverlay);
        }
        if (chord_just_pressed(&mut self.active_chords, PadAction::Reset, mask)
            && !is_suppressed(PadAction::Reset))
            || key_just_pressed(&mut self.active_keys, PadAction::Reset)
        {
            events.push(ControllerEvent::ResetPressed);
        }

        // On header buttons / main window (is_on_slider == false): Left/Right selects buttons, LB/RB/LT/RT switch or adjust, A presses.
        if !self.is_on_slider {
            if self.is_on_hdr_btn || self.is_on_resize_btn {
                // Keep active_chords/active_keys in sync so moving focus off HDR/Resize while holding
                // a bumper/trigger never triggers a spurious resize or slider step on the next frame.
                for a in [
                    PadAction::FineMinus,
                    PadAction::FinePlus,
                    PadAction::JumpMinus,
                    PadAction::JumpPlus,
                ] {
                    let bit = a.bit();
                    let req = bindings.get(a);
                    if req != 0 && (mask & req) == req {
                        self.active_chords |= bit;
                    } else {
                        self.active_chords &= !bit;
                    }
                    if key_chord_held(a) {
                        self.active_keys |= bit;
                    } else {
                        self.active_keys &= !bit;
                    }
                }
                let now = Instant::now();
                let fm_req = bindings.get(PadAction::FineMinus);
                let fp_req = bindings.get(PadAction::FinePlus);
                let fm_held = (fm_req != 0 && (mask & fm_req) == fm_req && !is_suppressed(PadAction::FineMinus))
                    || key_chord_held(PadAction::FineMinus);
                let fp_held = (fp_req != 0 && (mask & fp_req) == fp_req && !is_suppressed(PadAction::FinePlus))
                    || key_chord_held(PadAction::FinePlus);
                let fine_dir = if fp_held { 1 } else if fm_held { -1 } else { 0 };
                if fine_dir == 0 {
                    self.hdr_fine_dir = 0;
                } else if fine_dir != self.hdr_fine_dir {
                    self.hdr_fine_dir = fine_dir;
                    self.hdr_fine_start = now;
                    self.hdr_fine_last = now;
                    events.push(ControllerEvent::TabSwitch(fine_dir, false));
                } else {
                    let held_ms = now.duration_since(self.hdr_fine_start).as_millis();
                    let since_last = now.duration_since(self.hdr_fine_last).as_millis();
                    let repeat_ms = if self.is_on_hdr_btn { 65 } else { 130 };
                    if held_ms >= 320 && since_last >= repeat_ms {
                        self.hdr_fine_last = now;
                        let step = if self.is_on_hdr_btn {
                            if held_ms > 1600 {
                                5
                            } else if held_ms > 900 {
                                3
                            } else {
                                1
                            }
                        } else {
                            1
                        };
                        events.push(ControllerEvent::TabSwitch(fine_dir * step, true));
                    }
                }

                let jm_req = bindings.get(PadAction::JumpMinus);
                let jp_req = bindings.get(PadAction::JumpPlus);
                let jm_held = (jm_req != 0 && (mask & jm_req) == jm_req && !is_suppressed(PadAction::JumpMinus))
                    || key_chord_held(PadAction::JumpMinus);
                let jp_held = (jp_req != 0 && (mask & jp_req) == jp_req && !is_suppressed(PadAction::JumpPlus))
                    || key_chord_held(PadAction::JumpPlus);
                let jump_dir = if jp_held { 1 } else if jm_held { -1 } else { 0 };
                if jump_dir == 0 {
                    self.hdr_jump_dir = 0;
                } else if jump_dir != self.hdr_jump_dir {
                    self.hdr_jump_dir = jump_dir;
                    self.hdr_jump_start = now;
                    self.hdr_jump_last = now;
                    let init_step = if self.is_on_hdr_btn { 10 } else { 1 };
                    events.push(ControllerEvent::JumpSwitch(jump_dir * init_step, false));
                } else {
                    let held_ms = now.duration_since(self.hdr_jump_start).as_millis();
                    let since_last = now.duration_since(self.hdr_jump_last).as_millis();
                    let repeat_ms = if self.is_on_hdr_btn { 55 } else { 140 };
                    if held_ms >= 300 && since_last >= repeat_ms {
                        self.hdr_jump_last = now;
                        let step = if self.is_on_hdr_btn {
                            if held_ms > 1500 {
                                50
                            } else if held_ms > 850 {
                                25
                            } else {
                                10
                            }
                        } else {
                            1
                        };
                        events.push(ControllerEvent::JumpSwitch(jump_dir * step, true));
                    }
                }
                let x_now = bindings.secondary_x_available()
                    && (active_long_mask & pad_mask::BTN_X) == 0
                    && (mask & pad_mask::BTN_X) != 0;
                if x_now && !self.secondary_down {
                    events.push(ControllerEvent::SecondaryPressed);
                }
                self.secondary_down = x_now;
            } else {
                self.secondary_down = (mask & pad_mask::BTN_X) != 0;
                self.hdr_fine_dir = 0;
                self.hdr_jump_dir = 0;
                let jm = (chord_just_pressed(&mut self.active_chords, PadAction::JumpMinus, mask)
                    && !is_suppressed(PadAction::JumpMinus))
                    | key_just_pressed(&mut self.active_keys, PadAction::JumpMinus);
                let jp = (chord_just_pressed(&mut self.active_chords, PadAction::JumpPlus, mask)
                    && !is_suppressed(PadAction::JumpPlus))
                    | key_just_pressed(&mut self.active_keys, PadAction::JumpPlus);
                if jm {
                    events.push(ControllerEvent::JumpSwitch(-1, false));
                } else if jp {
                    events.push(ControllerEvent::JumpSwitch(1, false));
                }
                let fm = (chord_just_pressed(&mut self.active_chords, PadAction::FineMinus, mask)
                    && !is_suppressed(PadAction::FineMinus))
                    | key_just_pressed(&mut self.active_keys, PadAction::FineMinus);
                let fp = (chord_just_pressed(&mut self.active_chords, PadAction::FinePlus, mask)
                    && !is_suppressed(PadAction::FinePlus))
                    | key_just_pressed(&mut self.active_keys, PadAction::FinePlus);
                if fm {
                    events.push(ControllerEvent::TabSwitch(-1, false));
                } else if fp {
                    events.push(ControllerEvent::TabSwitch(1, false));
                }
            }
            let sl = (chord_just_pressed(&mut self.active_chords, PadAction::SliderLeft, mask)
                && !is_suppressed(PadAction::SliderLeft))
                | key_just_pressed(&mut self.active_keys, PadAction::SliderLeft);
            let sr = (chord_just_pressed(&mut self.active_chords, PadAction::SliderRight, mask)
                && !is_suppressed(PadAction::SliderRight))
                | key_just_pressed(&mut self.active_keys, PadAction::SliderRight);
            if sl {
                events.push(ControllerEvent::MoveCol(-1));
            } else if sr {
                events.push(ControllerEvent::MoveCol(1));
            }
            if (chord_just_pressed(&mut self.active_chords, PadAction::SelectButton, mask)
                && !is_suppressed(PadAction::SelectButton))
                || key_just_pressed(&mut self.active_keys, PadAction::SelectButton)
            {
                events.push(ControllerEvent::SelectPressed);
            }
            self.prev_mask = mask;
            self.hold_dir = 0;
            return events;
        }
        self.hdr_fine_dir = 0;
        self.hdr_jump_dir = 0;
        self.secondary_down = (mask & pad_mask::BTN_X) != 0;

        // Direct Slider Mode (no A needed): D-Pad Left/Right, LB/RB (±0.1%), LT/RT (±5%).
        let left_req = bindings.get(PadAction::SliderLeft);
        let right_req = bindings.get(PadAction::SliderRight);
        let left_held = ((left_req != 0 && (mask & left_req) == left_req)
            && !is_suppressed(PadAction::SliderLeft))
            || key_chord_held(PadAction::SliderLeft);
        let right_held = ((right_req != 0 && (mask & right_req) == right_req)
            && !is_suppressed(PadAction::SliderRight))
            || key_chord_held(PadAction::SliderRight);
        let dir = if right_held {
            1
        } else if left_held {
            -1
        } else {
            0
        };

        let now = Instant::now();
        if dir != 0 {
            if dir != self.hold_dir {
                self.hold_dir = dir;
                self.hold_start = now;
                self.last_repeat = now;
                events.push(ControllerEvent::AdjustSlider(dir as f64 * 0.5));
            } else {
                let held_ms = now.duration_since(self.hold_start).as_millis();
                let since_last = now.duration_since(self.last_repeat).as_millis();
                if held_ms > 300 && since_last >= 45 {
                    self.last_repeat = now;
                    let step = if held_ms > 1600 {
                        1.5
                    } else if held_ms > 900 {
                        1.0
                    } else {
                        0.5
                    };
                    events.push(ControllerEvent::AdjustSlider(dir as f64 * step));
                }
            }
        } else {
            self.hold_dir = 0;
        }

        if (chord_just_pressed(&mut self.active_chords, PadAction::FineMinus, mask) && !is_suppressed(PadAction::FineMinus))
            || key_just_pressed(&mut self.active_keys, PadAction::FineMinus)
        {
            events.push(ControllerEvent::AdjustSlider(-0.1));
        }
        if (chord_just_pressed(&mut self.active_chords, PadAction::FinePlus, mask) && !is_suppressed(PadAction::FinePlus))
            || key_just_pressed(&mut self.active_keys, PadAction::FinePlus)
        {
            events.push(ControllerEvent::AdjustSlider(0.1));
        }
        if (chord_just_pressed(&mut self.active_chords, PadAction::JumpMinus, mask) && !is_suppressed(PadAction::JumpMinus))
            || key_just_pressed(&mut self.active_keys, PadAction::JumpMinus)
        {
            events.push(ControllerEvent::AdjustSlider(-5.0));
        }
        if (chord_just_pressed(&mut self.active_chords, PadAction::JumpPlus, mask) && !is_suppressed(PadAction::JumpPlus))
            || key_just_pressed(&mut self.active_keys, PadAction::JumpPlus)
        {
            events.push(ControllerEvent::AdjustSlider(5.0));
        }
        // Pressing A / ✕ while editing a slider exits back to 2D browsing mode.
        if (chord_just_pressed(&mut self.active_chords, PadAction::SelectButton, mask)
            && !is_suppressed(PadAction::SelectButton))
            || key_just_pressed(&mut self.active_keys, PadAction::SelectButton)
        {
            events.push(ControllerEvent::SelectPressed);
        }

        self.prev_mask = mask;
        events
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyboard_chord_survives_missing_pad_and_reconnect() {
        let mut nav = ControllerNav::new();
        let mut bindings = ControllerBindings::default();
        bindings.set_key_chord(PadAction::ToggleOverlay, vec![191, 220]);
        let both = |vk| vk == 191 || vk == 220;
        assert!(nav.poll_input(&bindings, false, None, |vk| vk == 191).is_empty());
        assert!(matches!(nav.poll_input(&bindings, false, None, both).as_slice(),
                         [ControllerEvent::ToggleOverlay]));
        assert!(nav.poll_input(&bindings, true, Some(Default::default()), both).is_empty());
        assert!(nav.poll_input(&bindings, true, None, |_| false).is_empty());
        assert!(matches!(nav.poll_input(&bindings, true, None, both).as_slice(),
                         [ControllerEvent::ToggleOverlay]));
    }

    #[test]
    fn reset_button_fires_once_and_respects_state() {
        let pad_with = |buttons: u16| -> Option<XInputStateEx> {
            let mut st = XInputStateEx::default();
            st.gamepad.buttons = buttons;
            Some(st)
        };
        let mut nav = ControllerNav::new();
        let mut bindings = ControllerBindings::default();
        bindings.toggle_overlay = 0; // avoid accidental default chord match
        nav.is_on_slider = true;

        // Closed overlay -> no ResetPressed
        assert!(nav.poll_input(&bindings, false, pad_with(pad_mask::BTN_Y as u16), |_| false).is_empty());
        assert!(nav.poll_input(&bindings, false, pad_with(0), |_| false).is_empty());

        // Open overlay on slider -> Y fires once on press, not on hold, fires again after release
        assert!(matches!(
            nav.poll_input(&bindings, true, pad_with(pad_mask::BTN_Y as u16), |_| false).as_slice(),
            [ControllerEvent::ResetPressed]
        ));
        assert!(nav.poll_input(&bindings, true, pad_with(pad_mask::BTN_Y as u16), |_| false).is_empty());
        assert!(nav.poll_input(&bindings, true, pad_with(0), |_| false).is_empty());
        assert!(matches!(
            nav.poll_input(&bindings, true, pad_with(pad_mask::BTN_Y as u16), |_| false).as_slice(),
            [ControllerEvent::ResetPressed]
        ));
        nav.poll_input(&bindings, true, pad_with(0), |_| false);

        // X is no longer bound to reset on sliders or in move mode.
        assert!(nav.poll_input(&bindings, true, pad_with(pad_mask::BTN_X as u16), |_| false).is_empty());
        nav.poll_input(&bindings, true, pad_with(0), |_| false);

        // Move mode -> Y still fires ResetPressed; X stays ignored
        nav.is_move_mode = true;
        assert!(nav.poll_input(&bindings, true, pad_with(pad_mask::BTN_X as u16), |_| false).is_empty());
        nav.poll_input(&bindings, true, pad_with(0), |_| false);
        assert!(matches!(
            nav.poll_input(&bindings, true, pad_with(pad_mask::BTN_Y as u16), |_| false).as_slice(),
            [ControllerEvent::ResetPressed]
        ));
        nav.poll_input(&bindings, true, pad_with(0), |_| false);
        nav.is_move_mode = false;

        // Multi-button toggle chord containing Y suppresses single-button Reset (Y)
        bindings.toggle_overlay = pad_mask::LEFT_SHOULDER | pad_mask::BTN_Y;
        let evs = nav.poll_input(
            &bindings,
            true,
            pad_with((pad_mask::LEFT_SHOULDER | pad_mask::BTN_Y) as u16),
            |_| false,
        );
        assert!(matches!(evs.as_slice(), [ControllerEvent::ToggleOverlay]));
        nav.poll_input(&bindings, true, pad_with(0), |_| false);

        // In slider edit mode, D-Pad Up/Down does NOT emit MoveRow, and A / ✕ emits SelectPressed.
        bindings.toggle_overlay = 0;
        nav.is_on_slider = true;
        assert!(nav.poll_input(&bindings, true, pad_with(pad_mask::DPAD_DOWN as u16), |_| false).is_empty());
        nav.poll_input(&bindings, true, pad_with(0), |_| false);
        assert!(matches!(
            nav.poll_input(&bindings, true, pad_with(pad_mask::BTN_A as u16), |_| false).as_slice(),
            [ControllerEvent::SelectPressed]
        ));
        nav.poll_input(&bindings, true, pad_with(0), |_| false);

        // SecondaryPressed (X / ☐) fires once on HDR/Resize buttons only, with no ghost step on entry.
        nav.is_on_slider = false;
        nav.is_on_resize_btn = false;
        nav.is_on_hdr_btn = false;
        assert!(nav.poll_input(&bindings, true, pad_with(pad_mask::BTN_X as u16), |_| false).is_empty());
        nav.is_on_resize_btn = true; // enter while holding X -> no ghost event
        assert!(nav.poll_input(&bindings, true, pad_with(pad_mask::BTN_X as u16), |_| false).is_empty());
        assert!(nav.poll_input(&bindings, true, pad_with(0), |_| false).is_empty());
        assert!(matches!(
            nav.poll_input(&bindings, true, pad_with(pad_mask::BTN_X as u16), |_| false).as_slice(),
            [ControllerEvent::SecondaryPressed]
        ));
        assert!(nav.poll_input(&bindings, true, pad_with(pad_mask::BTN_X as u16), |_| false).is_empty());
        nav.poll_input(&bindings, true, pad_with(0), |_| false);
        nav.is_on_resize_btn = false;
        nav.is_on_hdr_btn = true;
        assert!(matches!(
            nav.poll_input(&bindings, true, pad_with(pad_mask::BTN_X as u16), |_| false).as_slice(),
            [ControllerEvent::SecondaryPressed]
        ));
        nav.poll_input(&bindings, true, pad_with(0), |_| false);
        // Any action bound to BTN_X disables SecondaryPressed on HDR/Resize buttons.
        bindings.jump_minus = pad_mask::BTN_X;
        assert!(!nav.poll_input(&bindings, true, pad_with(pad_mask::BTN_X as u16), |_| false)
            .iter()
            .any(|e| matches!(e, ControllerEvent::SecondaryPressed)));
    }

    #[test]
    fn hdr_brightness_repeat_and_acceleration() {
        let pad_with = |buttons: u16, rt: u8| -> Option<XInputStateEx> {
            let mut st = XInputStateEx::default();
            st.gamepad.buttons = buttons;
            st.gamepad.right_trigger = rt;
            Some(st)
        };
        let mut nav = ControllerNav::new();
        let mut bindings = ControllerBindings::default();
        bindings.toggle_overlay = 0;
        nav.is_on_slider = false;
        nav.is_on_hdr_btn = true;

        // Initial RT tap (FinePlus) -> +1 nit (is_repeat = false)
        let evs = nav.poll_input(&bindings, true, pad_with(0, 220), |_| false);
        assert!(matches!(evs.as_slice(), [ControllerEvent::TabSwitch(1, false)]));
        // Mid hold (>1000ms) -> +3 nits (is_repeat = true)
        nav.hdr_fine_start = Instant::now() - std::time::Duration::from_millis(1000);
        nav.hdr_fine_last = Instant::now() - std::time::Duration::from_millis(100);
        let evs = nav.poll_input(&bindings, true, pad_with(0, 220), |_| false);
        assert!(matches!(evs.as_slice(), [ControllerEvent::TabSwitch(3, true)]));
        // Long hold (>1700ms) -> +5 nits (is_repeat = true)
        nav.hdr_fine_start = Instant::now() - std::time::Duration::from_millis(1700);
        nav.hdr_fine_last = Instant::now() - std::time::Duration::from_millis(100);
        let evs = nav.poll_input(&bindings, true, pad_with(0, 220), |_| false);
        assert!(matches!(evs.as_slice(), [ControllerEvent::TabSwitch(5, true)]));
        nav.poll_input(&bindings, true, pad_with(0, 0), |_| false);

        // Initial RB tap (JumpPlus) -> +10 nits (is_repeat = false)
        let evs = nav.poll_input(&bindings, true, pad_with(pad_mask::RIGHT_SHOULDER as u16, 0), |_| false);
        assert!(matches!(evs.as_slice(), [ControllerEvent::JumpSwitch(10, false)]));
        // Mid hold (>950ms) -> +25 nits (is_repeat = true)
        nav.hdr_jump_start = Instant::now() - std::time::Duration::from_millis(950);
        nav.hdr_jump_last = Instant::now() - std::time::Duration::from_millis(100);
        let evs = nav.poll_input(&bindings, true, pad_with(pad_mask::RIGHT_SHOULDER as u16, 0), |_| false);
        assert!(matches!(evs.as_slice(), [ControllerEvent::JumpSwitch(25, true)]));
        // Long hold (>1600ms) -> +50 nits (is_repeat = true)
        nav.hdr_jump_start = Instant::now() - std::time::Duration::from_millis(1600);
        nav.hdr_jump_last = Instant::now() - std::time::Duration::from_millis(100);
        let evs = nav.poll_input(&bindings, true, pad_with(pad_mask::RIGHT_SHOULDER as u16, 0), |_| false);
        assert!(matches!(evs.as_slice(), [ControllerEvent::JumpSwitch(50, true)]));
    }

    #[test]
    fn opposing_buttons_release_state_updates_same_frame() {
        let pad_triggers = |lt: u8, rt: u8| -> Option<XInputStateEx> {
            let mut st = XInputStateEx::default();
            st.gamepad.left_trigger = lt;
            st.gamepad.right_trigger = rt;
            Some(st)
        };
        let mut nav = ControllerNav::new();
        let mut bindings = ControllerBindings::default();
        bindings.toggle_overlay = 0;
        nav.is_on_slider = false;
        nav.is_on_hdr_btn = false;

        // Frame 1: hold RT (FinePlus) -> TabSwitch(1, false)
        let evs = nav.poll_input(&bindings, true, pad_triggers(0, 220), |_| false);
        assert!(matches!(evs.as_slice(), [ControllerEvent::TabSwitch(1, false)]));
        // Frame 2: release RT AND press LT on the exact same frame -> TabSwitch(-1, false), RT cleared
        let evs = nav.poll_input(&bindings, true, pad_triggers(220, 0), |_| false);
        assert!(matches!(evs.as_slice(), [ControllerEvent::TabSwitch(-1, false)]));
        // Frame 3: release LT AND press RT again -> TabSwitch(1, false) must NOT be swallowed
        let evs = nav.poll_input(&bindings, true, pad_triggers(0, 220), |_| false);
        assert!(matches!(evs.as_slice(), [ControllerEvent::TabSwitch(1, false)]));
    }

    #[test]
    fn hdr_hold_then_leave_does_not_fire_ghost_step() {
        let pad_with = |buttons: u16, rt: u8| -> Option<XInputStateEx> {
            let mut st = XInputStateEx::default();
            st.gamepad.buttons = buttons;
            st.gamepad.right_trigger = rt;
            Some(st)
        };
        let mut nav = ControllerNav::new();
        let mut bindings = ControllerBindings::default();
        bindings.toggle_overlay = 0;
        nav.is_on_slider = false;
        nav.is_on_hdr_btn = true;

        // Hold RB (JumpPlus) on HDR button -> +10 nits
        let evs = nav.poll_input(&bindings, true, pad_with(pad_mask::RIGHT_SHOULDER as u16, 0), |_| false);
        assert!(matches!(evs.as_slice(), [ControllerEvent::JumpSwitch(10, false)]));
        // Move focus off HDR button while still holding RB -> must NOT fire ghost JumpSwitch
        nav.is_on_hdr_btn = false;
        let evs = nav.poll_input(&bindings, true, pad_with(pad_mask::RIGHT_SHOULDER as u16, 0), |_| false);
        assert!(evs.is_empty());
        // Release and press again -> fires normally
        nav.poll_input(&bindings, true, pad_with(0, 0), |_| false);
        let evs = nav.poll_input(&bindings, true, pad_with(pad_mask::RIGHT_SHOULDER as u16, 0), |_| false);
        assert!(matches!(evs.as_slice(), [ControllerEvent::JumpSwitch(1, false)]));
    }

    #[test]
    fn resize_hold_repeat_and_tap_flag() {
        let pad_with = |buttons: u16, rt: u8| -> Option<XInputStateEx> {
            let mut st = XInputStateEx::default();
            st.gamepad.buttons = buttons;
            st.gamepad.right_trigger = rt;
            Some(st)
        };
        let mut nav = ControllerNav::new();
        let mut bindings = ControllerBindings::default();
        bindings.toggle_overlay = 0;
        nav.is_on_slider = false;
        nav.is_on_hdr_btn = false;
        nav.is_on_resize_btn = true;

        // Tap RT -> Fine (+1, false)
        let evs = nav.poll_input(&bindings, true, pad_with(0, 220), |_| false);
        assert!(matches!(evs.as_slice(), [ControllerEvent::TabSwitch(1, false)]));
        // Hold RT -> repeat (+1, true)
        nav.hdr_fine_start = Instant::now() - std::time::Duration::from_millis(400);
        nav.hdr_fine_last = Instant::now() - std::time::Duration::from_millis(160);
        let evs = nav.poll_input(&bindings, true, pad_with(0, 220), |_| false);
        assert!(matches!(evs.as_slice(), [ControllerEvent::TabSwitch(1, true)]));
        nav.poll_input(&bindings, true, pad_with(0, 0), |_| false);

        // Tap RB -> Jump (+1, false)
        let evs = nav.poll_input(&bindings, true, pad_with(pad_mask::RIGHT_SHOULDER as u16, 0), |_| false);
        assert!(matches!(evs.as_slice(), [ControllerEvent::JumpSwitch(1, false)]));
        // Hold RB -> repeat (+1, true)
        nav.hdr_jump_start = Instant::now() - std::time::Duration::from_millis(400);
        nav.hdr_jump_last = Instant::now() - std::time::Duration::from_millis(160);
        let evs = nav.poll_input(&bindings, true, pad_with(pad_mask::RIGHT_SHOULDER as u16, 0), |_| false);
        assert!(matches!(evs.as_slice(), [ControllerEvent::JumpSwitch(1, true)]));

        // Move focus off Resize while holding RB -> no ghost event
        nav.is_on_resize_btn = false;
        let evs = nav.poll_input(&bindings, true, pad_with(pad_mask::RIGHT_SHOULDER as u16, 0), |_| false);
        assert!(evs.is_empty());
    }

    #[test]
    fn choose_pad_source_switches_and_avoids_ds4windows_double_input() {
        let mut xi = XInputStateEx::default();
        xi.gamepad.buttons = pad_mask::BTN_A as u16;
        let mut ps = XInputStateEx::default();
        ps.gamepad.buttons = pad_mask::BTN_B as u16;

        // XInput only -> Xbox
        let (st, is_ps, style) = choose_pad_source(Some(xi), false, None, false, true, PadStyle::PlayStation5);
        assert_eq!(st.unwrap().gamepad.buttons, pad_mask::BTN_A as u16);
        assert!(!is_ps);
        assert_eq!(style, PadStyle::Xbox);

        // DualSense only -> PS5
        let (st, is_ps, style) = choose_pad_source(None, false, Some((ps, PsModel::DualSense)), false, false, PadStyle::Xbox);
        assert_eq!(st.unwrap().gamepad.buttons, pad_mask::BTN_B as u16);
        assert!(is_ps);
        assert_eq!(style, PadStyle::PlayStation5);

        // DS4 only -> PS4
        let (_, is_ps, style) = choose_pad_source(None, false, Some((ps, PsModel::DualShock4)), false, false, PadStyle::Xbox);
        assert!(is_ps);
        assert_eq!(style, PadStyle::PlayStation4);

        // Both connected, only PS active -> switch to PS5
        let (st, is_ps, style) = choose_pad_source(
            Some(XInputStateEx::default()), false,
            Some((ps, PsModel::DualSense)), true,
            false, PadStyle::Xbox,
        );
        assert_eq!(st.unwrap().gamepad.buttons, pad_mask::BTN_B as u16);
        assert!(is_ps);
        assert_eq!(style, PadStyle::PlayStation5);

        // Both connected, only Xbox active -> switch back to Xbox
        let (st, is_ps, style) = choose_pad_source(
            Some(xi), true,
            Some((XInputStateEx::default(), PsModel::DualSense)), false,
            true, PadStyle::PlayStation5,
        );
        assert_eq!(st.unwrap().gamepad.buttons, pad_mask::BTN_A as u16);
        assert!(!is_ps);
        assert_eq!(style, PadStyle::Xbox);

        // Both active simultaneously (e.g. DS4Windows / Steam Input) -> prefer XInput (no double-input)
        let (st, is_ps, style) = choose_pad_source(
            Some(xi), true,
            Some((ps, PsModel::DualSense)), true,
            true, PadStyle::PlayStation5,
        );
        assert_eq!(st.unwrap().gamepad.buttons, pad_mask::BTN_A as u16);
        assert!(!is_ps);
        assert_eq!(style, PadStyle::Xbox);

        // Neither connected -> retain current style (no flicker during transient reconnect)
        let (st, is_ps, style) = choose_pad_source(None, false, None, false, true, PadStyle::PlayStation5);
        assert!(st.is_none());
        assert!(!is_ps);
        assert_eq!(style, PadStyle::PlayStation5);
    }

    #[test]
    fn sub_deadzone_drift_with_changing_packet_does_not_flip_prompts() {
        let mut xi_drift = XInputStateEx {
            packet_number: 42,
            ..Default::default()
        };
        xi_drift.gamepad.thumb_lx = 900; // tiny idle drift below 8000 threshold
        xi_drift.gamepad.left_trigger = 12; // below 160 threshold
        assert!(!ControllerNav::is_state_active(&xi_drift, 0));

        let mut ps_drift = XInputStateEx {
            packet_number: 99,
            ..Default::default()
        };
        ps_drift.gamepad.thumb_ry = -600;
        assert!(!ControllerNav::is_state_active(&ps_drift, 0));

        // Even while both pads report drifting packet numbers, last_source_ps stays stable (no flicker).
        let (_, is_ps, style) = choose_pad_source(
            Some(xi_drift),
            ControllerNav::is_state_active(&xi_drift, 0),
            Some((ps_drift, PsModel::DualSense)),
            ControllerNav::is_state_active(&ps_drift, 0),
            true,
            PadStyle::PlayStation5,
        );
        assert!(is_ps);
        assert_eq!(style, PadStyle::PlayStation5);

        // Button press or release edge DOES activate.
        assert!(ControllerNav::is_state_active(&xi_drift, pad_mask::BTN_A));
        xi_drift.gamepad.buttons = pad_mask::BTN_A as u16;
        assert!(ControllerNav::is_state_active(&xi_drift, 0));
    }
}
