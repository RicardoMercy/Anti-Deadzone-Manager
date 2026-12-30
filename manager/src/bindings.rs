use crate::core::data_dir;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PadStyle {
    #[default]
    Xbox,
    PlayStation4,
    PlayStation5,
}

pub mod pad_mask {
    use super::PadStyle;
    pub const DPAD_UP: u32 = 0x0001;
    pub const DPAD_DOWN: u32 = 0x0002;
    pub const DPAD_LEFT: u32 = 0x0004;
    pub const DPAD_RIGHT: u32 = 0x0008;
    pub const START: u32 = 0x0010;
    pub const BACK: u32 = 0x0020;
    pub const LEFT_THUMB: u32 = 0x0040;
    pub const RIGHT_THUMB: u32 = 0x0080;
    pub const LEFT_SHOULDER: u32 = 0x0100;
    pub const RIGHT_SHOULDER: u32 = 0x0200;
    pub const GUIDE: u32 = 0x0400;
    pub const SHARE: u32 = 0x0800;
    pub const BTN_A: u32 = 0x1000;
    pub const BTN_B: u32 = 0x2000;
    pub const BTN_X: u32 = 0x4000;
    pub const BTN_Y: u32 = 0x8000;
    pub const LT: u32 = 0x10000;
    pub const RT: u32 = 0x20000;

    const LABELS: &[(u32, &str)] = &[
        (GUIDE, "Guide"),
        (SHARE, "Share"),
        (BACK, "View"),
        (START, "Menu"),
        (LEFT_SHOULDER, "LB"),
        (RIGHT_SHOULDER, "RB"),
        (LT, "LT"),
        (RT, "RT"),
        (LEFT_THUMB, "LS"),
        (RIGHT_THUMB, "RS"),
        (DPAD_UP, "D-Up"),
        (DPAD_DOWN, "D-Down"),
        (DPAD_LEFT, "D-Left"),
        (DPAD_RIGHT, "D-Right"),
        (BTN_A, "A"),
        (BTN_B, "B"),
        (BTN_X, "X"),
        (BTN_Y, "Y"),
    ];

    const PS4_LABELS: &[(u32, &str)] = &[
        (GUIDE, "PS"),
        (SHARE, "Touchpad"),
        (BACK, "Share"),
        (START, "Options"),
        (LEFT_SHOULDER, "L1"),
        (RIGHT_SHOULDER, "R1"),
        (LT, "L2"),
        (RT, "R2"),
        (LEFT_THUMB, "L3"),
        (RIGHT_THUMB, "R3"),
        (DPAD_UP, "D-Up"),
        (DPAD_DOWN, "D-Down"),
        (DPAD_LEFT, "D-Left"),
        (DPAD_RIGHT, "D-Right"),
        (BTN_A, "✕"),
        (BTN_B, "○"),
        (BTN_X, "☐"),
        (BTN_Y, "△"),
    ];

    const PS5_LABELS: &[(u32, &str)] = &[
        (GUIDE, "PS"),
        (SHARE, "Touchpad"),
        (BACK, "Create"),
        (START, "Options"),
        (LEFT_SHOULDER, "L1"),
        (RIGHT_SHOULDER, "R1"),
        (LT, "L2"),
        (RT, "R2"),
        (LEFT_THUMB, "L3"),
        (RIGHT_THUMB, "R3"),
        (DPAD_UP, "D-Up"),
        (DPAD_DOWN, "D-Down"),
        (DPAD_LEFT, "D-Left"),
        (DPAD_RIGHT, "D-Right"),
        (BTN_A, "✕"),
        (BTN_B, "○"),
        (BTN_X, "☐"),
        (BTN_Y, "△"),
    ];

    pub fn format_styled(mask: u32, style: PadStyle) -> String {
        if mask == 0 {
            return "Unbound".to_string();
        }
        let table = match style {
            PadStyle::Xbox => LABELS,
            PadStyle::PlayStation4 => PS4_LABELS,
            PadStyle::PlayStation5 => PS5_LABELS,
        };
        let parts: Vec<&str> = table
            .iter()
            .filter(|(bit, _)| (mask & bit) != 0)
            .map(|(_, label)| *label)
            .collect();
        if parts.is_empty() {
            format!("0x{:X}", mask)
        } else {
            parts.join(" + ")
        }
    }

    pub fn pop_count(mask: u32) -> u32 {
        mask.count_ones()
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SmallChord {
    keys: [u32; 4],
    len: u8,
}

impl SmallChord {
    #[inline]
    pub fn as_slice(&self) -> &[u32] {
        &self.keys[..self.len as usize]
    }
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PadAction {
    ToggleOverlay,
    RowUp,
    RowDown,
    SliderLeft,
    SliderRight,
    FineMinus,
    FinePlus,
    JumpMinus,
    JumpPlus,
    SelectButton,
    CloseOverlay,
    ResetSlider,
    ResetPosition,
}

impl PadAction {
    #[inline]
    pub const fn bit(self) -> u32 {
        1u32 << (self as u32)
    }

    pub const ALL: &'static [PadAction] = &[
        PadAction::ToggleOverlay,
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
        PadAction::ResetSlider,
        PadAction::ResetPosition,
    ];
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct ControllerBindings {
    #[serde(default)]
    pub double_tap_down_toggle: bool,
    #[serde(default = "default_toggle")]
    pub toggle_overlay: u32,
    #[serde(default = "default_up")]
    pub row_up: u32,
    #[serde(default = "default_down")]
    pub row_down: u32,
    #[serde(default = "default_left")]
    pub slider_left: u32,
    #[serde(default = "default_right")]
    pub slider_right: u32,
    #[serde(default = "default_fine_m")]
    pub fine_minus: u32,
    #[serde(default = "default_fine_p")]
    pub fine_plus: u32,
    #[serde(default = "default_jump_m")]
    pub jump_minus: u32,
    #[serde(default = "default_jump_p")]
    pub jump_plus: u32,
    #[serde(default = "default_select")]
    pub select_button: u32,
    #[serde(default = "default_close")]
    pub close_overlay: u32,
    #[serde(default = "default_reset_slider")]
    pub reset_slider: u32,
    #[serde(default = "default_reset_pos")]
    pub reset_position: u32,
    /// Optional single keyboard VK bindings (`(mods << 16) | vk`, mods: 1=Ctrl, 2=Alt, 4=Shift).
    #[serde(default)]
    pub key_binds: std::collections::HashMap<String, u32>,
    /// Optional multi-key keyboard chords (e.g. `[F6, F7]` for GameSir G7 Pro `L5 + R5` mapped to two keys).
    #[serde(default)]
    pub key_chords: std::collections::HashMap<String, Vec<u32>>,
    #[serde(skip)]
    chord_cache: [SmallChord; 13],
    #[serde(skip)]
    chord_cache_valid: bool,
}

pub const DEFAULT_TOGGLE_KEY: u32 = (3 << 16) | 0x44; // Ctrl + Alt + D

fn default_toggle() -> u32 {
    0
}
fn default_up() -> u32 {
    pad_mask::DPAD_UP
}
fn default_down() -> u32 {
    pad_mask::DPAD_DOWN
}
fn default_left() -> u32 {
    pad_mask::DPAD_LEFT
}
fn default_right() -> u32 {
    pad_mask::DPAD_RIGHT
}
fn default_fine_m() -> u32 {
    pad_mask::LT
}
fn default_fine_p() -> u32 {
    pad_mask::RT
}
fn default_jump_m() -> u32 {
    pad_mask::LEFT_SHOULDER
}
fn default_jump_p() -> u32 {
    pad_mask::RIGHT_SHOULDER
}
fn default_select() -> u32 {
    pad_mask::BTN_A
}
fn default_close() -> u32 {
    pad_mask::BTN_B
}
fn default_reset_slider() -> u32 {
    pad_mask::BTN_X
}
fn default_reset_pos() -> u32 {
    pad_mask::BTN_Y
}

impl Default for ControllerBindings {
    fn default() -> Self {
        let mut key_binds = std::collections::HashMap::new();
        key_binds.insert("ToggleOverlay".to_string(), DEFAULT_TOGGLE_KEY);
        let mut out = Self {
            double_tap_down_toggle: false,
            toggle_overlay: default_toggle(),
            row_up: default_up(),
            row_down: default_down(),
            slider_left: default_left(),
            slider_right: default_right(),
            fine_minus: default_fine_m(),
            fine_plus: default_fine_p(),
            jump_minus: default_jump_m(),
            jump_plus: default_jump_p(),
            select_button: default_select(),
            close_overlay: default_close(),
            reset_slider: default_reset_slider(),
            reset_position: default_reset_pos(),
            key_binds,
            key_chords: std::collections::HashMap::new(),
            chord_cache: [SmallChord::default(); 13],
            chord_cache_valid: false,
        };
        out.rebuild_chord_cache();
        out
    }
}

impl ControllerBindings {
    fn db_path() -> PathBuf {
        data_dir().join("bindings.json")
    }

    pub fn get(&self, a: PadAction) -> u32 {
        match a {
            PadAction::ToggleOverlay => self.toggle_overlay,
            PadAction::RowUp => self.row_up,
            PadAction::RowDown => self.row_down,
            PadAction::SliderLeft => self.slider_left,
            PadAction::SliderRight => self.slider_right,
            PadAction::FineMinus => self.fine_minus,
            PadAction::FinePlus => self.fine_plus,
            PadAction::JumpMinus => self.jump_minus,
            PadAction::JumpPlus => self.jump_plus,
            PadAction::SelectButton => self.select_button,
            PadAction::CloseOverlay => self.close_overlay,
            PadAction::ResetSlider => self.reset_slider,
            PadAction::ResetPosition => self.reset_position,
        }
    }

    pub fn set(&mut self, a: PadAction, mask: u32) {
        match a {
            PadAction::ToggleOverlay => self.toggle_overlay = mask,
            PadAction::RowUp => self.row_up = mask,
            PadAction::RowDown => self.row_down = mask,
            PadAction::SliderLeft => self.slider_left = mask,
            PadAction::SliderRight => self.slider_right = mask,
            PadAction::FineMinus => self.fine_minus = mask,
            PadAction::FinePlus => self.fine_plus = mask,
            PadAction::JumpMinus => self.jump_minus = mask,
            PadAction::JumpPlus => self.jump_plus = mask,
            PadAction::SelectButton => self.select_button = mask,
            PadAction::CloseOverlay => self.close_overlay = mask,
            PadAction::ResetSlider => self.reset_slider = mask,
            PadAction::ResetPosition => self.reset_position = mask,
        }
    }

    pub fn action_key(a: PadAction) -> &'static str {
        match a {
            PadAction::ToggleOverlay => "ToggleOverlay",
            PadAction::RowUp => "RowUp",
            PadAction::RowDown => "RowDown",
            PadAction::SliderLeft => "SliderLeft",
            PadAction::SliderRight => "SliderRight",
            PadAction::FineMinus => "FineMinus",
            PadAction::FinePlus => "FinePlus",
            PadAction::JumpMinus => "JumpMinus",
            PadAction::JumpPlus => "JumpPlus",
            PadAction::SelectButton => "SelectButton",
            PadAction::CloseOverlay => "CloseOverlay",
            PadAction::ResetSlider => "ResetSlider",
            PadAction::ResetPosition => "ResetPosition",
        }
    }

    pub fn get_key(&self, a: PadAction) -> u32 {
        self.key_binds.get(Self::action_key(a)).copied().unwrap_or(0)
    }

    fn lookup_key_chord_uncached(&self, a: PadAction) -> SmallChord {
        let mut out = SmallChord::default();
        if self.key_chords.is_empty() && self.key_binds.is_empty() {
            return out;
        }
        let k = Self::action_key(a);
        if let Some(ch) = self.key_chords.get(k) {
            for &v in ch.iter().take(4) {
                if v != 0 {
                    out.keys[out.len as usize] = v;
                    out.len += 1;
                }
            }
            if out.len > 0 {
                return out;
            }
        }
        if let Some(&single) = self.key_binds.get(k) {
            if single != 0 {
                out.keys[0] = single;
                out.len = 1;
            }
        }
        out
    }

    pub fn rebuild_chord_cache(&mut self) {
        let mut cache = [SmallChord::default(); 13];
        if !self.key_chords.is_empty() || !self.key_binds.is_empty() {
            for &a in PadAction::ALL {
                cache[a as usize] = self.lookup_key_chord_uncached(a);
            }
        }
        self.chord_cache = cache;
        self.chord_cache_valid = true;
    }

    pub fn set_key(&mut self, a: PadAction, packed: u32) {
        let k = Self::action_key(a).to_string();
        self.key_chords.remove(&k);
        if packed == 0 {
            self.key_binds.remove(&k);
        } else {
            self.key_binds.insert(k, packed);
        }
        self.rebuild_chord_cache();
    }

    #[inline]
    pub fn get_key_chord_small(&self, a: PadAction) -> SmallChord {
        if self.chord_cache_valid {
            return self.chord_cache[a as usize];
        }
        self.lookup_key_chord_uncached(a)
    }

    pub fn get_key_chord(&self, a: PadAction) -> Vec<u32> {
        self.get_key_chord_small(a).as_slice().to_vec()
    }

    pub fn set_key_chord(&mut self, a: PadAction, vks: Vec<u32>) {
        let k = Self::action_key(a).to_string();
        if vks.is_empty() {
            self.key_binds.remove(&k);
            self.key_chords.remove(&k);
        } else if vks.len() == 1 {
            self.key_chords.remove(&k);
            self.key_binds.insert(k, vks[0]);
        } else {
            self.key_binds.remove(&k);
            self.key_chords.insert(k, vks);
        }
        self.rebuild_chord_cache();
    }

    pub fn format_key_chord(vks: &[u32]) -> String {
        vks.iter()
            .filter(|&&v| v != 0)
            .map(|&v| Self::format_vk(v))
            .collect::<Vec<_>>()
            .join(" + ")
    }

    pub fn format_vk(packed: u32) -> String {
        let mods = packed >> 16;
        let vk = packed & 0xFFFF;
        if vk == 0 {
            return String::new();
        }
        let mut parts: Vec<String> = Vec::new();
        if (mods & 1) != 0 {
            parts.push("Ctrl".to_string());
        }
        if (mods & 2) != 0 {
            parts.push("Alt".to_string());
        }
        if (mods & 4) != 0 {
            parts.push("Shift".to_string());
        }
        let key_name = match vk {
            0x70..=0x87 => format!("F{}", vk - 0x6F), // F1..F24
            0x30..=0x39 => format!("{}", vk as u8 as char),
            0x41..=0x5A => format!("{}", vk as u8 as char),
            0x60..=0x69 => format!("Num{}", vk - 0x60),
            0x6A => "Num*".to_string(),
            0x6B => "Num+".to_string(),
            0x6D => "Num-".to_string(),
            0x6E => "Num.".to_string(),
            0x6F => "Num/".to_string(),
            0x08 => "Backspace".to_string(),
            0x09 => "Tab".to_string(),
            0x0D => "Enter".to_string(),
            0x13 => "Pause".to_string(),
            0x20 => "Space".to_string(),
            0x21 => "PgUp".to_string(),
            0x22 => "PgDn".to_string(),
            0x23 => "End".to_string(),
            0x24 => "Home".to_string(),
            0x25 => "Left".to_string(),
            0x26 => "Up".to_string(),
            0x27 => "Right".to_string(),
            0x28 => "Down".to_string(),
            0x2C => "PrtSc".to_string(),
            0x2D => "Ins".to_string(),
            0x2E => "Del".to_string(),
            0x90 => "NumLock".to_string(),
            0x91 => "ScrollLock".to_string(),
            0xBA => ";".to_string(),
            0xBB => "=".to_string(),
            0xBC => ",".to_string(),
            0xBD => "-".to_string(),
            0xBE => ".".to_string(),
            0xBF => "/".to_string(),
            0xC0 => "`".to_string(),
            0xDB => "[".to_string(),
            0xDC => "\\".to_string(),
            0xDD => "]".to_string(),
            0xDE => "'".to_string(),
            _ => format!("Key 0x{:X}", vk),
        };
        parts.push(key_name);
        parts.join(" + ")
    }

    pub fn format_toggle_key(&self) -> String {
        let ch = self.get_key_chord(PadAction::ToggleOverlay);
        if ch.is_empty() {
            "Unbound".to_string()
        } else {
            Self::format_key_chord(&ch)
        }
    }

    pub fn format_toggle_pad_styled(&self, style: PadStyle) -> String {
        if self.double_tap_down_toggle {
            "D-Down ×2".to_string()
        } else {
            pad_mask::format_styled(self.toggle_overlay, style)
        }
    }

    #[cfg(test)]
    pub fn format_toggle_pad(&self) -> String {
        self.format_toggle_pad_styled(PadStyle::Xbox)
    }

    pub fn format_action_styled(&self, a: PadAction, style: PadStyle) -> String {
        if a == PadAction::ToggleOverlay {
            let k = self.format_toggle_key();
            let p = self.format_toggle_pad_styled(style);
            return match (k == "Unbound", p == "Unbound") {
                (false, false) => format!("{k} / {p}"),
                (false, true) => k,
                (true, _) => p,
            };
        }
        let ch = self.get_key_chord(a);
        if !ch.is_empty() {
            return Self::format_key_chord(&ch);
        }
        pad_mask::format_styled(self.get(a), style)
    }

    pub fn format_action(&self, a: PadAction) -> String {
        self.format_action_styled(a, PadStyle::Xbox)
    }

    pub fn load() -> Self {
        if let Ok(text) = fs::read_to_string(Self::db_path()) {
            if let Ok(mut b) = serde_json::from_str::<Self>(text.trim_start_matches('\u{feff}')) {
                b.rebuild_chord_cache();
                return b;
            }
        }
        Self::default()
    }

    pub fn save(&self) {
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = crate::core::atomic_write(&Self::db_path(), json.as_bytes());
        }
    }

    pub fn reset_defaults(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_chord() {
        let mut d = ControllerBindings::default();
        assert_eq!(d.format_action(PadAction::ToggleOverlay), "Ctrl + Alt + D");
        assert_eq!(d.toggle_overlay, 0);
        assert_eq!(d.format_action(PadAction::SelectButton), "A");
        assert_eq!(d.format_action(PadAction::CloseOverlay), "B");
        assert_eq!(d.format_action(PadAction::ResetSlider), "X");
        assert_eq!(d.format_action(PadAction::ResetPosition), "Y");
        d.set_key_chord(PadAction::ToggleOverlay, vec![0x75, 0x76]);
        assert_eq!(d.format_toggle_key(), "F6 + F7");
        assert_eq!(d.format_toggle_pad(), "Unbound");
        assert_eq!(d.format_action(PadAction::ToggleOverlay), "F6 + F7");
        d.toggle_overlay = pad_mask::LEFT_SHOULDER | pad_mask::RIGHT_SHOULDER;
        assert_eq!(d.format_toggle_key(), "F6 + F7");
        assert_eq!(d.format_toggle_pad(), "LB + RB");
        assert_eq!(d.format_action(PadAction::ToggleOverlay), "F6 + F7 / LB + RB");
        assert_eq!(d.get_key(PadAction::ToggleOverlay), 0);
        assert_eq!(d.get_key_chord(PadAction::ToggleOverlay), vec![0x75, 0x76]);
    }

    #[test]
    fn reset_slider_legacy_json_and_explicit_clear() {
        let legacy = r#"{
  "DoubleTapDownToggle": false,
  "ToggleOverlay": 0,
  "RowUp": 1,
  "RowDown": 2,
  "SliderLeft": 4,
  "SliderRight": 8,
  "FineMinus": 256,
  "FinePlus": 512,
  "JumpMinus": 65536,
  "JumpPlus": 131072,
  "SelectButton": 4096,
  "CloseOverlay": 8192,
  "KeyBinds": { "ToggleOverlay": 191 },
  "KeyChords": {}
}"#;
        let b: ControllerBindings = serde_json::from_str(legacy).unwrap();
        assert_eq!(b.reset_slider, pad_mask::BTN_X);
        assert_eq!(b.format_action(PadAction::ResetSlider), "X");
        assert_eq!(b.reset_position, pad_mask::BTN_Y);
        assert_eq!(b.format_action(PadAction::ResetPosition), "Y");

        let cleared = legacy.replace(
            "\"CloseOverlay\": 8192,",
            "\"CloseOverlay\": 8192,\n  \"ResetSlider\": 0,\n  \"ResetPosition\": 0,",
        );
        let b2: ControllerBindings = serde_json::from_str(&cleared).unwrap();
        assert_eq!(b2.format_action(PadAction::ResetSlider), "Unbound");
        assert_eq!(b2.format_action(PadAction::ResetPosition), "Unbound");

        let mut b3 = b2;
        b3.set_key(PadAction::ResetSlider, 0x08);
        assert_eq!(b3.format_action(PadAction::ResetSlider), "Backspace");
    }

    #[test]
    fn chord_cache_stays_in_sync_across_mutators_and_serde() {
        let mut b = ControllerBindings::default();
        assert!(b.chord_cache_valid);
        assert_eq!(
            b.get_key_chord_small(PadAction::ToggleOverlay).as_slice(),
            &[DEFAULT_TOGGLE_KEY]
        );
        assert!(b.get_key_chord_small(PadAction::ResetSlider).is_empty());

        b.set_key_chord(PadAction::ToggleOverlay, vec![0x75, 0x76]);
        assert_eq!(
            b.get_key_chord_small(PadAction::ToggleOverlay).as_slice(),
            &[0x75, 0x76]
        );
        b.set_key(PadAction::ResetSlider, 0x20);
        assert_eq!(b.get_key_chord_small(PadAction::ResetSlider).as_slice(), &[0x20]);
        b.set_key(PadAction::ResetSlider, 0);
        assert!(b.get_key_chord_small(PadAction::ResetSlider).is_empty());

        let json = serde_json::to_string(&b).unwrap();
        let mut de: ControllerBindings = serde_json::from_str(&json).unwrap();
        assert!(!de.chord_cache_valid);
        assert_eq!(
            de.get_key_chord_small(PadAction::ToggleOverlay).as_slice(),
            &[0x75, 0x76]
        );
        de.rebuild_chord_cache();
        assert!(de.chord_cache_valid);
        assert_eq!(
            de.get_key_chord_small(PadAction::ToggleOverlay).as_slice(),
            &[0x75, 0x76]
        );
        de.reset_defaults();
        assert!(de.chord_cache_valid);
        assert_eq!(
            de.get_key_chord_small(PadAction::ToggleOverlay).as_slice(),
            &[DEFAULT_TOGGLE_KEY]
        );
    }

    #[test]
    fn formats_playstation_labels_for_ps4_and_ps5() {
        let d = ControllerBindings::default();
        assert_eq!(d.format_action_styled(PadAction::SelectButton, PadStyle::PlayStation5), "✕");
        assert_eq!(d.format_action_styled(PadAction::CloseOverlay, PadStyle::PlayStation5), "○");
        assert_eq!(d.format_action_styled(PadAction::ResetSlider, PadStyle::PlayStation5), "☐");
        assert_eq!(d.format_action_styled(PadAction::ResetPosition, PadStyle::PlayStation5), "△");
        assert_eq!(d.format_action_styled(PadAction::JumpMinus, PadStyle::PlayStation5), "L1");
        assert_eq!(d.format_action_styled(PadAction::JumpPlus, PadStyle::PlayStation5), "R1");
        assert_eq!(d.format_action_styled(PadAction::FineMinus, PadStyle::PlayStation5), "L2");
        assert_eq!(d.format_action_styled(PadAction::FinePlus, PadStyle::PlayStation5), "R2");
        assert_eq!(pad_mask::format_styled(pad_mask::BACK, PadStyle::PlayStation4), "Share");
        assert_eq!(pad_mask::format_styled(pad_mask::BACK, PadStyle::PlayStation5), "Create");
        assert_eq!(pad_mask::format_styled(pad_mask::START, PadStyle::PlayStation5), "Options");
        assert_eq!(
            pad_mask::format_styled(pad_mask::GUIDE | pad_mask::SHARE, PadStyle::PlayStation5),
            "PS + Touchpad"
        );
    }
}
