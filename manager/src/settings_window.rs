//! Embedded Settings page state and painter (rendered directly inside the main window).
//! Startup, RHI sync, Auto-install, Auto-update toggles, current version badge,
//! in-app updater with live progress bar, and diagnostic log buttons.

use crate::core::APP_VERSION;
use crate::gfx::{theme, Canvas, HAlign, IconKind, RectF, Rgb};
use crate::updater::{format_bytes, UpdateTask};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SettingsAction {
    None,
    ToggleStartup,
    ToggleRhiSync,
    ToggleRhiAutoInstall,
    ToggleAutoUpdate,
    SetProfileOnRemove(u8), // 0 = Ask, 1 = Keep, 2 = Delete
    UpdateButton,
    CopyLog,
    OpenLogFolder,
}

#[derive(Clone, Copy)]
pub struct SettingsView {
    pub startup_mode: i8, // 0 off, 1 admin task, 2 run key
    pub rhi_sync: bool,
    pub rhi_connected: bool,
    pub rhi_auto_install: bool,
    pub auto_update: bool,
    pub profile_on_remove: u8, // 0 = Ask, 1 = Keep, 2 = Delete
}

pub struct SettingsState {
    pub hover_id: i32, // -1 none, 1 startup, 2 rhi_sync, 3 rhi_auto_install, 4 auto_update, 5 update btn, 7 copy log, 8 open log folder, 10 seg_ask, 11 seg_keep, 12 seg_delete
    pub focus_id: i32, // controller focus: 1..=5, 7, 8, 9 (profile-on-remove row)
    pub log_copied_at: Option<std::time::Instant>,
    pub scroll_offset: i32,
}

impl SettingsState {
    pub fn new() -> Self {
        Self {
            hover_id: -1,
            focus_id: -1,
            log_copied_at: None,
            scroll_offset: 0,
        }
    }

    pub fn enter(&mut self) {
        self.hover_id = -1;
        self.focus_id = -1;
        self.scroll_offset = 0;
    }

    pub fn sync_view(&mut self, v: &SettingsView) {
        if !Self::show_auto_install(v) {
            if self.focus_id == 3 {
                self.focus_id = -1;
            }
            if self.hover_id == 3 {
                self.hover_id = -1;
            }
        }
    }

    #[inline]
    fn p(scale: f32, v: i32) -> f32 {
        (v as f32 * scale).round()
    }

    #[inline]
    fn pi(scale: f32, v: i32) -> i32 {
        (v as f32 * scale).round() as i32
    }

    fn show_auto_install(v: &SettingsView) -> bool {
        v.rhi_sync && v.rhi_connected
    }

    fn show_progress(upd: &UpdateTask) -> bool {
        upd.phase() >= 2 && upd.progress().is_some()
    }

    fn row_ids(v: &SettingsView) -> Vec<i32> {
        let mut ids = Vec::with_capacity(8);
        ids.push(1); // Launch on startup
        ids.push(2); // Sync with RHI
        if Self::show_auto_install(v) {
            ids.push(3); // Auto-install in RHI games
        }
        ids.push(4); // Check for updates automatically
        ids.push(9); // Saved profile on remove (Ask / Keep / Delete)
        ids.push(5); // Check / Update button
        ids.push(7); // Copy log
        ids.push(8); // Open log folder
        ids
    }

    fn body_top(scale: f32) -> i32 {
        Self::pi(scale, 62)
    }

    fn row_h_px(id: i32) -> i32 {
        match id {
            3 => 54,
            9 => 48,
            _ => 46,
        }
    }

    fn general_card_h_px(v: &SettingsView) -> i32 {
        if Self::show_auto_install(v) { 240 } else { 186 }
    }

    fn general_header_y_px() -> i32 {
        8
    }

    fn updates_y_px(v: &SettingsView) -> i32 {
        34 + Self::general_card_h_px(v) + 24
    }

    fn content_height(scale: f32, v: &SettingsView, upd: &UpdateTask) -> i32 {
        let prog_extra = if Self::show_progress(upd) { 22 } else { 0 };
        Self::pi(scale, Self::updates_y_px(v) + 88 + prog_extra + 24 + 68 + 14)
    }

    fn max_scroll(h: i32, scale: f32, v: &SettingsView, upd: &UpdateTask) -> i32 {
        let view_h = (h - Self::body_top(scale)).max(60);
        (Self::content_height(scale, v, upd) - view_h).max(0)
    }

    fn scroll_gutter(h: i32, scale: f32, v: &SettingsView, upd: &UpdateTask) -> f32 {
        if Self::max_scroll(h, scale, v, upd) > 0 {
            Self::p(scale, 10)
        } else {
            0.0
        }
    }

    fn content_w(w: i32, h: i32, scale: f32, v: &SettingsView, upd: &UpdateTask) -> f32 {
        let pad = Self::p(scale, 24);
        let gutter = Self::scroll_gutter(h, scale, v, upd);
        (w as f32 - pad * 2.0 - gutter).max(Self::p(scale, 200))
    }

    fn toggle_row_y_and_h(&self, scale: f32, v: &SettingsView, id: i32) -> Option<(f32, f32)> {
        let mut y_px = 34i32;
        for &rid in &[1, 2, 3, 4, 9] {
            if rid == 3 && !Self::show_auto_install(v) {
                continue;
            }
            let h_px = Self::row_h_px(rid);
            if rid == id {
                return Some((
                    (Self::body_top(scale) + Self::pi(scale, y_px) - self.scroll_offset) as f32,
                    Self::p(scale, h_px),
                ));
            }
            y_px += h_px;
        }
        None
    }

    fn toggle_row_rect(
        &self,
        w: i32,
        h: i32,
        scale: f32,
        v: &SettingsView,
        upd: &UpdateTask,
        id: i32,
    ) -> Option<RectF> {
        let (y, rh) = self.toggle_row_y_and_h(scale, v, id)?;
        let pad = Self::p(scale, 24);
        Some(RectF::new(pad, y, Self::content_w(w, h, scale, v, upd), rh))
    }

    fn profile_seg_track_rect(
        &self,
        w: i32,
        h: i32,
        scale: f32,
        v: &SettingsView,
        upd: &UpdateTask,
    ) -> Option<RectF> {
        let rr = self.toggle_row_rect(w, h, scale, v, upd, 9)?;
        let tw = Self::p(scale, 186);
        let th = Self::p(scale, 30);
        Some(RectF::new(
            rr.x + rr.w - Self::p(scale, 14) - tw,
            rr.y + (rr.h - th) * 0.5,
            tw,
            th,
        ))
    }

    fn profile_seg_rect(
        &self,
        w: i32,
        h: i32,
        scale: f32,
        v: &SettingsView,
        upd: &UpdateTask,
        seg: u8,
    ) -> Option<RectF> {
        let track = self.profile_seg_track_rect(w, h, scale, v, upd)?;
        let inset = Self::p(scale, 2);
        let inner_w = (track.w - inset * 2.0).max(3.0);
        let seg_w = inner_w / 3.0;
        let idx = seg.min(2) as f32;
        Some(RectF::new(
            track.x + inset + seg_w * idx,
            track.y + inset,
            seg_w,
            (track.h - inset * 2.0).max(1.0),
        ))
    }

    fn updates_top_y(&self, scale: f32, v: &SettingsView) -> f32 {
        (Self::body_top(scale) + Self::pi(scale, Self::updates_y_px(v)) - self.scroll_offset) as f32
    }

    fn update_btn_rect(
        &self,
        w: i32,
        h: i32,
        scale: f32,
        v: &SettingsView,
        upd: &UpdateTask,
    ) -> RectF {
        let pad = Self::p(scale, 24);
        let cw = Self::content_w(w, h, scale, v, upd);
        let y = self.updates_top_y(scale, v) + Self::p(scale, 28);
        let bw = Self::p(scale, 152);
        RectF::new(pad + cw - bw, y, bw, Self::p(scale, 36))
    }

    fn progress_bar_rect(
        &self,
        w: i32,
        h: i32,
        scale: f32,
        v: &SettingsView,
        upd: &UpdateTask,
    ) -> RectF {
        let pad = Self::p(scale, 24);
        let y = self.updates_top_y(scale, v) + Self::p(scale, 74);
        RectF::new(
            pad,
            y,
            Self::content_w(w, h, scale, v, upd),
            Self::p(scale, 8),
        )
    }

    fn logs_top_y(&self, scale: f32, v: &SettingsView, upd: &UpdateTask) -> f32 {
        let prog_extra = if Self::show_progress(upd) { 22 } else { 0 };
        self.updates_top_y(scale, v) + Self::p(scale, 88 + prog_extra + 24)
    }

    fn copy_log_btn_rect(
        &self,
        w: i32,
        h: i32,
        scale: f32,
        v: &SettingsView,
        upd: &UpdateTask,
    ) -> RectF {
        let pad = Self::p(scale, 24);
        let gap = Self::p(scale, 10);
        let cw = Self::content_w(w, h, scale, v, upd);
        let bw = (cw - gap) * 0.5;
        let y = self.logs_top_y(scale, v, upd) + Self::p(scale, 28);
        RectF::new(pad, y, bw, Self::p(scale, 38))
    }

    fn open_log_btn_rect(
        &self,
        w: i32,
        h: i32,
        scale: f32,
        v: &SettingsView,
        upd: &UpdateTask,
    ) -> RectF {
        let r = self.copy_log_btn_rect(w, h, scale, v, upd);
        let gap = Self::p(scale, 10);
        RectF::new(r.x + r.w + gap, r.y, r.w, r.h)
    }

    fn hit(r: RectF, x: i32, y: i32) -> bool {
        let fx = x as f32;
        let fy = y as f32;
        fx >= r.x && fx <= r.x + r.w && fy >= r.y && fy <= r.y + r.h
    }

    pub fn clamp_scroll(&mut self, h: i32, scale: f32, v: &SettingsView, upd: &UpdateTask) {
        let max_s = Self::max_scroll(h, scale, v, upd);
        self.scroll_offset = self.scroll_offset.clamp(0, max_s);
    }

    pub fn scroll_by(
        &mut self,
        delta: i32,
        h: i32,
        scale: f32,
        v: &SettingsView,
        upd: &UpdateTask,
    ) -> bool {
        let max_s = Self::max_scroll(h, scale, v, upd);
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

    fn ensure_focus_visible(&mut self, h: i32, scale: f32, v: &SettingsView, upd: &UpdateTask) {
        let max_s = Self::max_scroll(h, scale, v, upd);
        if max_s <= 0 {
            self.scroll_offset = 0;
            return;
        }
        let top = Self::body_top(scale) as f32;
        let bot = h as f32;
        let item_bounds = match self.focus_id {
            1..=4 | 9 => self
                .toggle_row_y_and_h(scale, v, self.focus_id)
                .map(|(y, rh)| (y, y + rh)),
            5 => {
                let y = self.updates_top_y(scale, v);
                Some((y, y + Self::p(scale, 70)))
            }
            7 | 8 => {
                let y = self.logs_top_y(scale, v, upd);
                Some((y, y + Self::p(scale, 70)))
            }
            _ => None,
        };
        if let Some((iy, ib)) = item_bounds {
            if iy < top {
                self.scroll_offset = (self.scroll_offset - (top - iy).ceil() as i32).clamp(0, max_s);
            } else if ib > bot {
                self.scroll_offset = (self.scroll_offset + (ib - bot).ceil() as i32).clamp(0, max_s);
            }
        }
    }

    pub fn paint_body(
        &self,
        c: &Canvas,
        w: i32,
        h: i32,
        scale: f32,
        v: &SettingsView,
        upd: &UpdateTask,
    ) {
        let pad = Self::p(scale, 24);
        let top = Self::body_top(scale);
        let view_h = (h - top).max(1);
        let cw = Self::content_w(w, h, scale, v, upd);

        c.set_clip(0.0, top as f32, w as f32, view_h as f32);

        // Toggles
        let ai_sub = if v.rhi_auto_install {
            "Skips anti-cheat games"
        } else {
            "Paused · install games manually"
        };

        let draw_row_focus = |rr: RectF| {
            let fr = RectF::new(
                rr.x + Self::p(scale, 4),
                rr.y + Self::p(scale, 3),
                (rr.w - Self::p(scale, 8)).max(Self::p(scale, 60)),
                (rr.h - Self::p(scale, 6)).max(Self::p(scale, 18)),
            );
            c.fill_round_rect(fr, Self::p(scale, 6), theme::ROW_FOCUS_BG);
            c.draw_round_rect(fr, Self::p(scale, 6), theme::ROW_FOCUS_BORDER, 1.2);
            c.fill_rect(
                RectF::new(
                    fr.x + Self::p(scale, 4),
                    fr.y + Self::p(scale, 7),
                    (3.0 * scale).max(2.5),
                    (fr.h - Self::p(scale, 14)).max(4.0),
                ),
                theme::ROW_FOCUS_BAR,
            );
        };

        let draw_toggle_row = |id: i32, label: &str, sub: &str, checked: bool| {
            let Some(rr) = self.toggle_row_rect(w, h, scale, v, upd, id) else {
                return;
            };
            let ctrl_focused = self.focus_id == id;
            let hov = self.hover_id == id;
            if ctrl_focused {
                draw_row_focus(rr);
            }
            let th = Self::p(scale, 22);
            let tr = RectF::new(
                rr.x + Self::p(scale, 14),
                rr.y + (rr.h - th) * 0.5,
                Self::p(scale, 40),
                th,
            );
            c.draw_toggle(tr, checked, hov || ctrl_focused);
            let tx = rr.x + Self::p(scale, 66);
            let tw = (rr.w - Self::p(scale, 80)).max(80.0);
            let label_rect = if sub.is_empty() {
                RectF::new(tx, rr.y, tw, rr.h)
            } else {
                RectF::new(tx, rr.y + Self::p(scale, 8), tw, Self::p(scale, 19))
            };
            c.draw_text(
                label,
                label_rect,
                9.25,
                false,
                if hov || ctrl_focused {
                    theme::TEXT
                } else {
                    theme::TEXT_DIM
                },
                HAlign::Left,
                true,
            );
            if !sub.is_empty() {
                c.draw_text(
                    sub,
                    RectF::new(tx, rr.y + Self::p(scale, 27), tw, Self::p(scale, 16)),
                    7.9,
                    false,
                    theme::TEXT_MUTE,
                    HAlign::Left,
                    true,
                );
            }
            let ly = rr.y + rr.h;
            c.draw_line(
                rr.x + Self::p(scale, 14),
                ly,
                rr.x + rr.w - Self::p(scale, 14),
                ly,
                theme::DIVIDER,
                1.0,
            );
        };

        // Single General card
        let card_r = Self::p(scale, 8);
        let gen_hdr_y = (top + Self::pi(scale, Self::general_header_y_px()) - self.scroll_offset) as f32;
        c.draw_text(
            "General",
            RectF::new(pad, gen_hdr_y, Self::p(scale, 200), Self::p(scale, 20)),
            9.5,
            true,
            theme::TEXT,
            HAlign::Left,
            false,
        );
        let gen_card = RectF::new(
            pad,
            (top + Self::pi(scale, 34) - self.scroll_offset) as f32,
            cw,
            Self::p(scale, Self::general_card_h_px(v)),
        );
        c.fill_round_rect(gen_card, card_r, theme::SEARCH_BG);
        draw_toggle_row(1, "Launch on startup", "", v.startup_mode != 0);
        draw_toggle_row(2, "Sync with RHI", "", v.rhi_sync);
        if Self::show_auto_install(v) {
            draw_toggle_row(3, "Auto-install in RHI games", ai_sub, v.rhi_auto_install);
        }
        draw_toggle_row(4, "Check for updates automatically (every 12h)", "", v.auto_update);

        // Saved profile on remove — theme-native 3-way segmented control [ Ask | Keep | Delete ]
        if let (Some(rr), Some(track)) = (
            self.toggle_row_rect(w, h, scale, v, upd, 9),
            self.profile_seg_track_rect(w, h, scale, v, upd),
        ) {
            let row_focused = self.focus_id == 9;
            if row_focused {
                draw_row_focus(rr);
            }
            let lx = rr.x + Self::p(scale, 14);
            let lw = (track.x - lx - Self::p(scale, 10)).max(Self::p(scale, 60));
            c.draw_text(
                "Saved profile on remove",
                RectF::new(lx, rr.y, lw, rr.h),
                9.25,
                false,
                if row_focused || (10..=12).contains(&self.hover_id) {
                    theme::TEXT
                } else {
                    theme::TEXT_DIM
                },
                HAlign::Left,
                true,
            );
            c.fill_round_rect(track, Self::p(scale, 6), theme::SURFACE);
            c.draw_round_rect(track, Self::p(scale, 6), theme::BORDER, 1.0);
            for (seg, hid, label) in [(0u8, 10, "Ask"), (1, 11, "Keep"), (2, 12, "Delete")] {
                let Some(sr) = self.profile_seg_rect(w, h, scale, v, upd, seg) else {
                    continue;
                };
                let selected = v.profile_on_remove == seg;
                let hov = self.hover_id == hid;
                if selected {
                    let bg = if hov {
                        Rgb::rgb(46, 51, 64)
                    } else {
                        Rgb::rgb(38, 42, 53)
                    };
                    let bd = if row_focused {
                        theme::BTN_FOCUS_BORDER
                    } else {
                        Rgb::rgb(72, 78, 94)
                    };
                    let fg = if seg == 2 {
                        theme::REMOVE_TEXT
                    } else {
                        theme::TEXT
                    };
                    c.fill_round_rect(sr, Self::p(scale, 5), bg);
                    c.draw_round_rect(sr, Self::p(scale, 5), bd, 1.0);
                    c.draw_text(label, sr, 8.0, true, fg, HAlign::Center, false);
                } else {
                    if hov {
                        c.fill_round_rect(sr, Self::p(scale, 5), Rgb::rgb(26, 29, 36));
                    }
                    c.draw_text(
                        label,
                        sr,
                        8.0,
                        false,
                        if hov { theme::TEXT_DIM } else { theme::TEXT_MUTE },
                        HAlign::Center,
                        false,
                    );
                }
            }
        }
        c.draw_round_rect(gen_card, card_r, theme::BORDER, 1.0);

        // Updates header + current version
        let upd_y = self.updates_top_y(scale, v);
        c.draw_line(
            pad,
            upd_y - Self::p(scale, 12),
            pad + cw,
            upd_y - Self::p(scale, 12),
            theme::DIVIDER,
            1.0,
        );
        c.draw_text(
            "Updates",
            RectF::new(pad, upd_y, Self::p(scale, 120), Self::p(scale, 22)),
            9.75,
            true,
            theme::TEXT,
            HAlign::Left,
            false,
        );
        c.draw_text(
            &format!("Current version: v{APP_VERSION}"),
            RectF::new(
                pad + cw - Self::p(scale, 200),
                upd_y,
                Self::p(scale, 200),
                Self::p(scale, 22),
            ),
            8.25,
            false,
            theme::TEXT_MUTE,
            HAlign::Right,
            false,
        );

        let phase = upd.phase();
        let progress = upd.progress();
        let live_msg;
        let (status_str, status_col) = if phase >= 3 {
            ("Verifying & installing update…", theme::ACCENT)
        } else if let Some((done, total)) = progress {
            let pct = ((done as f64 / total.max(1) as f64) * 100.0).min(100.0);
            live_msg = format!(
                "Downloading… {:.0}% ({} / {})",
                pct,
                format_bytes(done),
                format_bytes(total)
            );
            (live_msg.as_str(), theme::TEXT)
        } else if phase == 1 && !upd.silent {
            ("Checking for updates…", theme::TEXT_DIM)
        } else if let Some(ref rel) = upd.available {
            live_msg = format!("Version v{} is ready to install", rel.version);
            (live_msg.as_str(), theme::SUCCESS)
        } else if !upd.status.is_empty() {
            let col = if upd.status.contains("latest") || upd.status.contains("Up to date") {
                theme::SUCCESS
            } else if upd.status.contains("fail")
                || upd.status.contains("Could not")
                || upd.status.contains("mismatch")
                || upd.status.contains("HTTP")
                || upd.status.contains("Invalid")
            {
                theme::WARNING
            } else {
                theme::TEXT_DIM
            };
            (upd.status.as_str(), col)
        } else {
            ("Updates download and install inside the app", theme::TEXT_MUTE)
        };

        let btn_r = self.update_btn_rect(w, h, scale, v, upd);
        c.draw_text(
            status_str,
            RectF::new(pad, btn_r.y, (btn_r.x - pad - Self::p(scale, 12)).max(60.0), btn_r.h),
            8.5,
            false,
            status_col,
            HAlign::Left,
            true,
        );

        let busy_manual = upd.busy() && !upd.silent;
        let ready = upd.available.is_some() && !upd.busy();
        let btn_lbl = if phase >= 3 {
            "Installing…"
        } else if busy_manual {
            "Cancel"
        } else if ready {
            "Update now"
        } else {
            "Check for updates"
        };
        let btn_focused = self.focus_id == 5;
        let btn_hov = self.hover_id == 5;
        let (bg, bd, fg) = if ready {
            (
                if btn_hov {
                    theme::PRIMARY_BTN_HOVER_BG
                } else if btn_focused {
                    theme::BTN_FOCUS_BG
                } else {
                    theme::PRIMARY_BTN_BG
                },
                Some(if btn_focused {
                    theme::BTN_FOCUS_BORDER
                } else if btn_hov {
                    theme::PRIMARY_BTN_HOVER_BORDER
                } else {
                    theme::PRIMARY_BTN_BORDER
                }),
                if btn_hov || btn_focused {
                    theme::PRIMARY_BTN_HOVER_FG
                } else {
                    theme::PRIMARY_BTN_FG
                },
            )
        } else {
            (
                if btn_focused {
                    theme::BTN_FOCUS_BG
                } else if btn_hov {
                    theme::HOVER
                } else {
                    theme::ELEVATED
                },
                Some(if btn_focused { theme::BTN_FOCUS_BORDER } else { theme::BORDER }),
                if phase >= 3 { theme::TEXT_MUTE } else { theme::TEXT },
            )
        };
        c.draw_button(
            btn_r,
            Self::p(scale, 7),
            btn_lbl,
            IconKind::None,
            bg,
            bd,
            fg,
            8.75,
            ready,
            scale,
        );

        if let Some((done, total)) = progress {
            let ratio = if phase >= 3 {
                1.0
            } else {
                (done as f32 / total.max(1) as f32).clamp(0.0, 1.0)
            };
            c.draw_progress_bar(self.progress_bar_rect(w, h, scale, v, upd), ratio);
        }

        // Diagnostic logs section
        let logs_y = self.logs_top_y(scale, v, upd);
        c.draw_line(
            pad,
            logs_y - Self::p(scale, 12),
            pad + cw,
            logs_y - Self::p(scale, 12),
            theme::DIVIDER,
            1.0,
        );
        c.draw_text(
            "Diagnostic logs",
            RectF::new(pad, logs_y, Self::p(scale, 180), Self::p(scale, 22)),
            9.75,
            true,
            theme::TEXT,
            HAlign::Left,
            false,
        );
        let copied = self
            .log_copied_at
            .is_some_and(|at| at.elapsed().as_secs() < 3);
        if copied {
            c.draw_text(
                "✓ Copied to clipboard",
                RectF::new(
                    pad + cw - Self::p(scale, 190),
                    logs_y,
                    Self::p(scale, 190),
                    Self::p(scale, 22),
                ),
                8.25,
                false,
                theme::SUCCESS,
                HAlign::Right,
                false,
            );
        }
        for (id, label, rect) in [
            (7, "Copy log", self.copy_log_btn_rect(w, h, scale, v, upd)),
            (8, "Open log folder", self.open_log_btn_rect(w, h, scale, v, upd)),
        ] {
            let focused = self.focus_id == id;
            let hov = self.hover_id == id;
            c.draw_button(
                rect,
                Self::p(scale, 7),
                label,
                IconKind::None,
                if focused {
                    theme::BTN_FOCUS_BG
                } else if hov {
                    theme::HOVER
                } else {
                    theme::ELEVATED
                },
                Some(if focused {
                    theme::BTN_FOCUS_BORDER
                } else {
                    theme::BORDER
                }),
                theme::TEXT,
                8.75,
                false,
                scale,
            );
        }

        c.reset_clip();

        // Thin scrollbar when window is resized smaller than content
        let max_s = Self::max_scroll(h, scale, v, upd);
        if max_s > 0 {
            let ch = Self::content_height(scale, v, upd).max(1) as f32;
            let th_track = (view_h - Self::pi(scale, 12)).max(Self::pi(scale, 20)) as f32;
            let thumb_h = (th_track * (view_h as f32 / ch)).max(Self::p(scale, 28));
            let thumb_y = (top + Self::pi(scale, 6)) as f32
                + (th_track - thumb_h) * (self.scroll_offset as f32 / max_s as f32);
            let bar_w = (4.0 * scale).max(4.0);
            let bar_x = (w - Self::pi(scale, 14)) as f32 + (Self::p(scale, 10) - bar_w) * 0.5;
            c.fill_round_rect(
                RectF::new(bar_x, thumb_y, bar_w, thumb_h),
                bar_w * 0.5,
                theme::SCROLL_THUMB,
            );
        }
    }

    pub fn move_focus_vertical(
        &mut self,
        h: i32,
        scale: f32,
        v: &SettingsView,
        upd: &UpdateTask,
        delta: i32,
    ) -> bool {
        let rows = Self::row_ids(v);
        if rows.is_empty() {
            return false;
        }
        self.hover_id = -1;
        self.focus_id = match rows.iter().position(|&id| id == self.focus_id) {
            Some(pos) => rows[(pos as i32 + delta).rem_euclid(rows.len() as i32) as usize],
            None => rows[0],
        };
        self.ensure_focus_visible(h, scale, v, upd);
        true
    }

    pub fn move_focus_horizontal(&mut self) -> bool {
        if self.focus_id == 7 {
            self.focus_id = 8;
            true
        } else if self.focus_id == 8 {
            self.focus_id = 7;
            true
        } else {
            false
        }
    }

    pub fn press_focused(&self, v: &SettingsView) -> SettingsAction {
        match self.focus_id {
            1 => SettingsAction::ToggleStartup,
            2 => SettingsAction::ToggleRhiSync,
            3 => SettingsAction::ToggleRhiAutoInstall,
            4 => SettingsAction::ToggleAutoUpdate,
            5 => SettingsAction::UpdateButton,
            7 => SettingsAction::CopyLog,
            8 => SettingsAction::OpenLogFolder,
            9 => SettingsAction::SetProfileOnRemove((v.profile_on_remove + 1) % 3),
            _ => SettingsAction::None,
        }
    }

    pub fn on_mouse_move(
        &mut self,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        scale: f32,
        v: &SettingsView,
        upd: &UpdateTask,
    ) -> bool {
        let mut hov = -1;
        if y >= Self::body_top(scale) && y <= h && x >= 0 && x <= w {
            if Self::hit(self.update_btn_rect(w, h, scale, v, upd), x, y) {
                hov = 5;
            } else if Self::hit(self.copy_log_btn_rect(w, h, scale, v, upd), x, y) {
                hov = 7;
            } else if Self::hit(self.open_log_btn_rect(w, h, scale, v, upd), x, y) {
                hov = 8;
            } else {
                for seg in 0u8..3 {
                    if let Some(sr) = self.profile_seg_rect(w, h, scale, v, upd, seg) {
                        if Self::hit(sr, x, y) {
                            hov = 10 + seg as i32;
                            break;
                        }
                    }
                }
                if hov < 0 {
                    for id in [1, 2, 3, 4] {
                        if let Some(rr) = self.toggle_row_rect(w, h, scale, v, upd, id) {
                            if Self::hit(rr, x, y) {
                                hov = id;
                                break;
                            }
                        }
                    }
                }
            }
        }
        let mut focus_changed = false;
        if hov >= 0 && self.focus_id >= 0 {
            self.focus_id = -1;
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
        if self.hover_id != -1 {
            self.hover_id = -1;
            true
        } else {
            false
        }
    }

    pub fn on_mouse_down(
        &self,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        scale: f32,
        v: &SettingsView,
        upd: &UpdateTask,
    ) -> SettingsAction {
        if y < Self::body_top(scale) || y > h || x < 0 || x > w {
            return SettingsAction::None;
        }
        if Self::hit(self.update_btn_rect(w, h, scale, v, upd), x, y) {
            return SettingsAction::UpdateButton;
        }
        if Self::hit(self.copy_log_btn_rect(w, h, scale, v, upd), x, y) {
            return SettingsAction::CopyLog;
        }
        if Self::hit(self.open_log_btn_rect(w, h, scale, v, upd), x, y) {
            return SettingsAction::OpenLogFolder;
        }
        for seg in 0u8..3 {
            if let Some(sr) = self.profile_seg_rect(w, h, scale, v, upd, seg) {
                if Self::hit(sr, x, y) {
                    return SettingsAction::SetProfileOnRemove(seg);
                }
            }
        }
        for (id, act) in [
            (1, SettingsAction::ToggleStartup),
            (2, SettingsAction::ToggleRhiSync),
            (3, SettingsAction::ToggleRhiAutoInstall),
            (4, SettingsAction::ToggleAutoUpdate),
        ] {
            if let Some(rr) = self.toggle_row_rect(w, h, scale, v, upd, id) {
                if Self::hit(rr, x, y) {
                    return act;
                }
            }
        }
        SettingsAction::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(connected: bool) -> SettingsView {
        SettingsView {
            startup_mode: 1,
            rhi_sync: true,
            rhi_connected: connected,
            rhi_auto_install: true,
            auto_update: true,
            profile_on_remove: 0,
        }
    }

    #[test]
    fn layout_fits_default_window_and_scrolls_when_compact() {
        let upd = UpdateTask::default();
        let v = view(true);
        assert_eq!(SettingsState::max_scroll(610, 1.0, &v, &upd), 0);
        assert!(SettingsState::max_scroll(380, 1.0, &v, &upd) > 0);
        let mut st = SettingsState::new();
        assert!(st.scroll_by(80, 380, 1.0, &v, &upd));
        assert!(st.scroll_offset > 0);
        st.clamp_scroll(610, 1.0, &v, &upd);
        assert_eq!(st.scroll_offset, 0);
    }

    #[test]
    fn focus_navigation_skips_hidden_auto_install() {
        let upd = UpdateTask::default();
        let v_off = view(false);
        let mut st = SettingsState::new();
        st.focus_id = 3;
        st.hover_id = 3;
        st.sync_view(&v_off);
        assert_eq!(st.focus_id, -1);
        assert_eq!(st.hover_id, -1);
        assert!(st.move_focus_vertical(610, 1.0, &v_off, &upd, 1));
        assert_eq!(st.focus_id, 1);
        assert!(st.move_focus_vertical(610, 1.0, &v_off, &upd, 1));
        assert_eq!(st.focus_id, 2);
        assert!(st.move_focus_vertical(610, 1.0, &v_off, &upd, 1));
        assert_eq!(st.focus_id, 4); // skips 3
        assert!(st.move_focus_vertical(610, 1.0, &v_off, &upd, 1));
        assert_eq!(st.focus_id, 9); // profile-on-remove segmented row
        assert_eq!(st.press_focused(&v_off), SettingsAction::SetProfileOnRemove(1));
    }

    #[test]
    fn profile_segmented_control_hit_testing_and_cycle() {
        let upd = UpdateTask::default();
        let mut v = view(true);
        let mut st = SettingsState::new();
        for seg in 0u8..3 {
            let sr = st.profile_seg_rect(540, 610, 1.0, &v, &upd, seg).unwrap();
            let cx = (sr.x + sr.w * 0.5) as i32;
            let cy = (sr.y + sr.h * 0.5) as i32;
            assert_eq!(
                st.on_mouse_down(cx, cy, 540, 610, 1.0, &v, &upd),
                SettingsAction::SetProfileOnRemove(seg)
            );
            assert!(st.on_mouse_move(cx, cy, 540, 610, 1.0, &v, &upd));
            assert_eq!(st.hover_id, 10 + seg as i32);
        }
        st.focus_id = 9;
        v.profile_on_remove = 0;
        assert_eq!(st.press_focused(&v), SettingsAction::SetProfileOnRemove(1));
        v.profile_on_remove = 1;
        assert_eq!(st.press_focused(&v), SettingsAction::SetProfileOnRemove(2));
        v.profile_on_remove = 2;
        assert_eq!(st.press_focused(&v), SettingsAction::SetProfileOnRemove(0));
    }
}
