#![cfg_attr(not(test), windows_subsystem = "windows")]

mod anticheat;
mod bindings;
mod controller;
mod core;
mod diagnostics;
mod dialog;
mod gfx;
mod hdr_overlay;
mod mapping_window;
mod overlay_window;
mod ps_pad;
mod search;
mod settings_window;
mod updater;

use bindings::ControllerBindings;
use controller::{ControllerEvent, ControllerNav};
use core::{
    add_excluded, add_manual_game_exe, current_unix_secs, delete_saved_profile,
    encode_ps_utf16_b64, find_active_game, find_installed_dll, game_for_pid,
    get_start_with_windows, get_startup_mode, has_saved_profile, hide_game, install_auto,
    is_auto_update_enabled, is_game_hidden,
    is_rhi_auto_install_enabled, is_rhi_connected, is_rhi_sync_enabled, last_update_check_unix,
    load_all_games, load_dxvk_blacklist, load_hidden_games, load_play_timestamps_for,
    load_profile_flags_for, load_rhi_blacklist, looks_like_game_exe, perform_full_uninstall,
    prime_startup_mode, profile_on_remove_mode,
    remove_excluded, remove_manual_game, resolve_rhi_library_from_picked, restore_all_hidden_games,
    save_manual_rhi_path, set_auto_update_enabled, set_last_update_check_unix,
    set_profile_on_remove_mode, set_rhi_auto_install_enabled, set_rhi_sync_enabled, set_sort_mode,
    set_start_with_windows_async, sort_mode, to_wide, unhide_game, uninstall,
    write_config_for_game, AntiDeadzoneSettings, GameEntry, InputBlockFlag, APP_VERSION,
};
use gfx::{theme, Canvas, GdiplusGuard, HAlign, IconKind, RectF, Rgb};
use mapping_window::MappingState;
use overlay_window::{OverlayAction, OverlayState};
use settings_window::{SettingsAction, SettingsState, SettingsView};
use updater::{UpdateEvent, UpdateTask};

use std::cell::RefCell;
use std::ffi::c_void;
use std::path::Path;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::{DwmFlush, DwmSetWindowAttribute};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateFontW, CreateSolidBrush, DeleteObject, EndPaint, FillRect, GdiFlush,
    GetMonitorInfoW, InvalidateRect, MonitorFromWindow, RedrawWindow, ScreenToClient, SetBkColor,
    SetTextColor, UpdateWindow, HDC, MONITORINFO, MONITOR_DEFAULTTONEAREST, PAINTSTRUCT,
    RDW_ALLCHILDREN, RDW_INVALIDATE, RDW_UPDATENOW, SRCCOPY,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows_sys::Win32::UI::HiDpi::{
    GetDpiForSystem, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetFocus, GetKeyState, RegisterHotKey, ReleaseCapture, SetCapture, SetFocus, TrackMouseEvent,
    UnregisterHotKey, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, TME_LEAVE, TRACKMOUSEEVENT, VK_ESCAPE,
    VK_RETURN,
    VK_SHIFT,
};
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, CallWindowProcW, CreateWindowExW, DefWindowProcW, DestroyWindow,
    DispatchMessageW, FindWindowW,
    GetClientRect, GetCursorPos, GetMessageW, GetWindowTextW, GetWindowThreadProcessId, HideCaret,
    IsIconic, IsWindowVisible, KillTimer, LoadCursorW, LoadIconW, PostMessageW, PostQuitMessage, RegisterClassExW,
    RegisterWindowMessageW, SendMessageW, SetForegroundWindow, SetTimer, SetWindowLongPtrW,
    SetWindowPos, ShowCaret, ShowWindow, TranslateMessage, CS_HREDRAW, CS_VREDRAW,
    CW_USEDEFAULT, ES_AUTOHSCROLL, ES_RIGHT, GWLP_WNDPROC, HICON, HTBOTTOM, HTBOTTOMLEFT,
    HTBOTTOMRIGHT, HTLEFT, HTRIGHT, IDC_ARROW, MSG, SWP_NOZORDER, SW_HIDE, SW_MAXIMIZE,
    SW_MINIMIZE, SW_RESTORE, SW_SHOW, WM_ACTIVATE, WM_APP, WM_CHAR, WM_CLOSE, WM_COMMAND,
    WM_CTLCOLOREDIT, WM_DESTROY, WM_HOTKEY, WM_KEYDOWN, WM_KILLFOCUS, WM_LBUTTONDBLCLK,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCHITTEST, WM_PAINT, WM_RBUTTONUP,
    WM_SETFONT, WM_SIZE, WM_TIMER, WNDCLASSEXW, WS_CHILD, WS_CLIPCHILDREN, WS_EX_LAYERED,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
};

static TASKBAR_CREATED_MSG: AtomicU32 = AtomicU32::new(0);
const MSGFLT_ALLOW: u32 = 1;

#[link(name = "user32")]
extern "system" {
    fn ChangeWindowMessageFilterEx(
        hwnd: HWND,
        message: u32,
        action: u32,
        p_change_filter_struct: *mut std::ffi::c_void,
    ) -> i32;
}

const DWMWA_CLOAK: u32 = 13;
const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
const DWMWA_BORDER_COLOR: u32 = 34;
const DWMWCP_ROUND: i32 = 2;

const HOTKEY_ID: i32 = 0xAD01;
const HOTKEY_USER_TOGGLE: i32 = 0xAD02;
const VK_D: u32 = 0x44;
const EVENT_SYSTEM_FOREGROUND: u32 = 0x0003;
const WINEVENT_OUTOFCONTEXT: u32 = 0x0000;

const WM_APP_TRAY: u32 = WM_APP + 1;
const WM_APP_RHI_CHANGED: u32 = WM_APP + 2;
const WM_APP_SYNC_DONE: u32 = WM_APP + 3;
const WM_APP_ANIM_STEP: u32 = WM_APP + 4;
const WM_APP_STARTUP_DONE: u32 = WM_APP + 5;
const WM_APP_RESTORE: u32 = WM_APP + 6;
const WM_APP_UPDATE_EVENT: u32 = WM_APP + 7;
const WM_APP_QUIT: u32 = WM_APP + 8;
const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_DISPLAYCHANGE: u32 = 0x007E;
const WM_CAPTURECHANGED: u32 = 0x0215;
const WM_ENDSESSION: u32 = 0x0016;

const TIMER_CONTROLLER: usize = 1;
const TIMER_PENDING: usize = 4;
const TIMER_SYNC_DEBOUNCE: usize = 5;
const TIMER_CONFIG_DEBOUNCE: usize = 6;
const TIMER_HDR_DEBOUNCE: usize = 7;
const TIMER_UPDATE_PROGRESS: usize = 8;
const TIMER_LOG_COPIED: usize = 9;
const TIMER_DRAG_SCROLL: usize = 10;
const TIMER_TRAY_RETRY: usize = 11;

const MENU_TOGGLE: usize = 1002;
const MENU_MAP: usize = 1003;
const MENU_QUIT: usize = 1005;
const MENU_SETTINGS: usize = 1008;
const MENU_BULK_UNINSTALL: usize = 1009;
const MENU_BULK_REMOVE: usize = 1010;
const MENU_CLEAR_SELECT: usize = 1011;
const MENU_BULK_INSTALL: usize = 1012;
const MENU_SORT_BASE: usize = 1100;

const SEARCH_CTRL_ID: isize = 2001;
const EDIT_VAL_CTRL_ID: isize = 2002;
const OVERLAY_MASK_BTNS: u32 = 0xFFFF | bindings::pad_mask::LT | bindings::pad_mask::RT;

struct SyncResult {
    games: Vec<GameEntry>,
    installed_flags: Vec<bool>,
    exists_flags: Vec<bool>,
    has_profile_flags: Vec<bool>,
    anticheat_flags: Vec<bool>,
    hidden_flags: Vec<bool>,
    last_played_ts: Vec<u64>,
    ac_cache: std::collections::HashMap<String, bool>,
    added: usize,
    upgraded: usize,
    pending: usize,
    rhi_connected: bool,
    gen: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ActivePage {
    Games,
    Settings,
    Mapping,
    HiddenRhi,
}

struct AppState {
    main_hwnd: HWND,
    app_icon: HICON,
    search_hwnd: HWND,
    search_brush: *mut c_void,
    search_font: *mut c_void,
    scale: f32,
    width: i32,
    height: i32,
    maximized: bool,
    active_page: ActivePage,

    all_games: Vec<GameEntry>,
    filtered_indices: Vec<usize>,
    hidden_rhi_indices: Vec<usize>,
    hidden_has_profile: Vec<bool>,
    installed_flags: Vec<bool>,
    exists_flags: Vec<bool>,
    has_profile_flags: Vec<bool>,
    anticheat_flags: Vec<bool>,
    hidden_flags: Vec<bool>,
    last_played_ts: Vec<u64>,
    sort_mode: u8,
    ac_cache: std::collections::HashMap<String, bool>,
    rhi_connected: bool,
    awacy_cache: Option<anticheat::AwacyCache>,
    dxvk_bl_cache: Option<std::collections::HashSet<String>>,
    vac_map_cache: Option<std::collections::HashMap<u32, bool>>,
    search_text: String,

    scroll_offset: i32,
    content_height: i32,
    hidden_scroll_offset: i32,
    hidden_selected_row: i32,
    hidden_bottom_focus: bool,
    dragging_scroll: bool,
    scroll_drag_start_y: i32,
    scroll_drag_start_off: i32,

    hover_id: i32, // -1 none, 1 min, 2 max, 3 close, 4 settings, 5 controller, 6 add, 7 status, 8 shortcut pill, 9 back, 10 hidden RHI btn, 11 restore all btn, 12 bulk uninstall, 13 bulk remove, 14 bulk clear, 15 bulk install, 16 sort btn, 1000+i row Install/Uninstall btn, 2000+i row body, 3000+i row remove-from-list btn, 4000+i hidden row Restore btn
    selected_row: i32, // -1 none, 0..filtered_indices.len() controller/hover selection
    row_btn_focus: u8, // 0 row body, 1 Install/Uninstall button, 2 remove-from-list (×) button
    bottom_focus: u8, // 0 none, 1 Controller, 2 Settings, 3 Hidden RHI
    multi_selected: std::collections::HashSet<usize>, // indices into all_games
    selection_anchor: Option<usize>, // last clicked vi in filtered_indices for Shift+Click
    drag_select_start: Option<(i32, i32, usize)>,
    drag_selecting: bool,
    drag_select_ctrl: bool,
    drag_select_base: Vec<usize>,
    drag_last_y: i32,
    drag_scroll_timer: bool,
    tracking_mouse: bool,
    selected_by_mouse: bool,
    last_mouse_pos: (i32, i32),
    shortcut_key_rect: std::cell::Cell<RectF>,
    shortcut_pad_rect: std::cell::Cell<RectF>,
    rhi_status_rect: std::cell::Cell<RectF>,
    capturing_toggle: Option<bool>, // None, Some(false)=keyboard, Some(true)=controller
    cap_combo: u32,
    cap_keys: Vec<u32>,
    cap_keys_mods: u32,

    overlay: OverlayState,
    overlay_from_manager: bool,
    overlay_session_game: Option<String>,
    overlay_session_pid: u32,
    anim_gen_atomic: Arc<AtomicU64>,
    mapping: MappingState,
    settings: SettingsState,
    updater: UpdateTask,
    bindings: ControllerBindings,
    controller: ControllerNav,
    ctrl_interval_ms: u32,
    input_block: InputBlockFlag,
    release_ab_guard: bool,
    last_game_hwnd: HWND,

    hotkey_ok: bool,
    user_hotkey_ok: bool,
    fg_hook: HWINEVENTHOOK,
    sync_busy: bool,
    sync_queued: bool,
    sync_gen: u64,
    sync_rx: Option<Receiver<SyncResult>>,
    pending_retries: u8,
    pending_cfg: Option<(GameEntry, AntiDeadzoneSettings)>,
    pending_hdr_nits: Option<f32>,
    pending_overlay_scale: Option<f32>,
    cached_canvas: RefCell<Option<Canvas>>,
    last_overlay_miss_rescan: Option<Instant>,
    really_exiting: bool,
    tray_added: bool,
    tray_retry_left: u8,
}

thread_local! {
    static APP: RefCell<Option<AppState>> = const { RefCell::new(None) };
    static ORIG_EDIT_PROC: RefCell<Option<unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT>> = const { RefCell::new(None) };
static ORIG_SEARCH_PROC: RefCell<Option<unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT>> = const { RefCell::new(None) };
}

fn pi(scale: f32, v: i32) -> i32 {
    ((v as f32) * scale).round() as i32
}

fn pf(scale: f32, v: i32) -> f32 {
    ((v as f32) * scale).round()
}

fn hit(r: RectF, x: i32, y: i32) -> bool {
    if r.w <= 0.0 || r.h <= 0.0 {
        return false;
    }
    let fx = x as f32;
    let fy = y as f32;
    fx >= r.x && fx <= r.x + r.w && fy >= r.y && fy <= r.y + r.h
}

fn loword(l: isize) -> i32 {
    (l as i16) as i32
}
fn hiword(l: isize) -> i32 {
    ((l >> 16) as i16) as i32
}

fn track_mouse_leave(hwnd: HWND) {
    unsafe {
        let mut tme = TRACKMOUSEEVENT {
            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
            dwFlags: TME_LEAVE,
            hwndTrack: hwnd,
            dwHoverTime: 0,
        };
        TrackMouseEvent(&mut tme);
    }
}

fn wants_default_hotkey(b: &ControllerBindings) -> bool {
    let packed = b.get_key(bindings::PadAction::ToggleOverlay);
    let chord = b.get_key_chord_small(bindings::PadAction::ToggleOverlay);
    packed == ((3 << 16) | VK_D) && chord.as_slice().len() == 1
}

fn cmp_game_order(
    a: usize,
    b: usize,
    mode: u8,
    names_lc: &[String],
    exists: &[bool],
    last_played: &[u64],
) -> std::cmp::Ordering {
    let na = names_lc[a].as_str();
    let nb = names_lc[b].as_str();
    match mode {
        1 => nb.cmp(na).then(a.cmp(&b)),
        2 => {
            let ea = exists.get(a).copied().unwrap_or(false);
            let eb = exists.get(b).copied().unwrap_or(false);
            (!ea).cmp(&(!eb)).then_with(|| na.cmp(nb)).then(a.cmp(&b))
        }
        3 => {
            let ea = exists.get(a).copied().unwrap_or(false);
            let eb = exists.get(b).copied().unwrap_or(false);
            ea.cmp(&eb).then_with(|| na.cmp(nb)).then(a.cmp(&b))
        }
        4 => {
            let ta = last_played.get(a).copied().unwrap_or(0);
            let tb = last_played.get(b).copied().unwrap_or(0);
            tb.cmp(&ta).then_with(|| na.cmp(nb)).then(a.cmp(&b))
        }
        5 => {
            let ta = last_played.get(a).copied().unwrap_or(0);
            let tb = last_played.get(b).copied().unwrap_or(0);
            ta.cmp(&tb).then_with(|| na.cmp(nb)).then(a.cmp(&b))
        }
        _ => na.cmp(nb).then(a.cmp(&b)),
    }
}

fn sort_indices_by_mode(
    idxs: &mut [usize],
    mode: u8,
    names_lc: &[String],
    exists: &[bool],
    last_played: &[u64],
) {
    idxs.sort_by(|&a, &b| cmp_game_order(a, b, mode, names_lc, exists, last_played));
}

fn show_notice(hwnd: HWND, title: &str, msg: &str) {
    dialog::show_dialog(
        hwnd,
        title,
        msg,
        dialog::DialogIcon::Warning,
        vec![dialog::DialogButton {
            label: "OK",
            value: 0,
            primary: true,
            danger_hover: false,
        }],
        0,
    );
}

enum ToggleOutcome {
    None,
    ConfirmAc(GameEntry),
    Error(String),
}

/// Runs the file picker in a short-lived child process so Explorer/Shell DLLs (~45 MB, 60+ modules)
/// never stay permanently loaded inside the background AntiDeadzone Manager process.
fn pick_file_dialog(owner: HWND, title: &str, filter_pairs: &[(&str, &str)]) -> Option<std::path::PathBuf> {
    use std::os::windows::process::CommandExt;
    let _ = owner;
    let filter_str = filter_pairs
        .iter()
        .map(|(l, p)| format!("{l}|{p}"))
        .collect::<Vec<_>>()
        .join("|")
        .replace('\'', "''");
    let title_esc = title.replace('\'', "''");
    let ps = format!(
        "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; \
         Add-Type -AssemblyName System.Windows.Forms; \
         $d = New-Object System.Windows.Forms.OpenFileDialog; \
         $d.Title = '{title_esc}'; \
         $d.Filter = '{filter_str}'; \
         $d.Multiselect = $false; \
         $d.CheckFileExists = $true; \
         $o = New-Object System.Windows.Forms.Form -Property @{{TopMost=$true}}; \
         if ($d.ShowDialog($o) -eq [System.Windows.Forms.DialogResult]::OK) {{ [Console]::Out.Write($d.FileName) }}; \
         $o.Dispose()"
    );
    let enc = encode_ps_utf16_b64(&ps);
    let out = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-STA", "-WindowStyle", "Hidden", "-EncodedCommand", &enc])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .creation_flags(0x0800_0000 /* CREATE_NO_WINDOW */)
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if text.is_empty() {
        return None;
    }
    Some(std::path::PathBuf::from(text))
}

unsafe fn apply_search_pos(args: Option<(HWND, i32, i32, i32, i32)>) {
    if let Some((sh, x, y, w, h)) = args {
        SetWindowPos(
            sh,
            std::ptr::null_mut(),
            x,
            y,
            w,
            h,
            SWP_NOZORDER | 0x0010 /* SWP_NOACTIVATE */ | 0x0100 /* SWP_NOCOPYBITS */,
        );
    }
}

impl AppState {
    fn p(&self, v: i32) -> f32 {
        pf(self.scale, v)
    }
    fn pi(&self, v: i32) -> i32 {
        pi(self.scale, v)
    }

    fn caption_rect(&self, which: i32) -> RectF {
        let w = self.pi(46);
        let h = self.p(32);
        match which {
            1 => RectF::new((self.width - w * 3) as f32, 0.0, w as f32, h), // min
            2 => RectF::new((self.width - w * 2) as f32, 0.0, w as f32, h), // max
            3 => RectF::new((self.width - w) as f32, 0.0, w as f32, h),     // close
            _ => RectF::new(0.0, 0.0, 0.0, 0.0),
        }
    }

    fn search_box_rect(&self) -> RectF {
        let pad = self.p(24);
        let btn_space = self.p(90); // sort (38) + gap (6) + add (38) + gap (8)
        RectF::new(
            pad,
            self.p(90),
            (self.width as f32 - pad * 2.0 - btn_space).max(self.p(120)),
            self.p(38),
        )
    }

    fn sort_btn_rect(&self) -> RectF {
        let ab = self.add_btn_rect();
        let sz = self.p(38);
        RectF::new(ab.x - self.p(6) - sz, self.p(90), sz, sz)
    }

    fn add_btn_rect(&self) -> RectF {
        let pad = self.p(24);
        let sz = self.p(38);
        RectF::new(self.width as f32 - pad - sz, self.p(90), sz, sz)
    }

    fn rhi_status(&self) -> Option<(&'static str, Rgb)> {
        if !is_rhi_sync_enabled() {
            None
        } else if self.rhi_connected {
            Some(("Synced with RHI", theme::SUCCESS))
        } else {
            Some(("Locate RHI", theme::WARNING))
        }
    }

    fn rhi_status_clickable(&self) -> bool {
        is_rhi_sync_enabled()
    }

    fn status_hit_rect(&self) -> RectF {
        self.rhi_status_rect.get()
    }

    fn settings_view(&self) -> SettingsView {
        SettingsView {
            startup_mode: get_startup_mode(),
            rhi_sync: is_rhi_sync_enabled(),
            rhi_connected: self.rhi_connected,
            rhi_auto_install: is_rhi_auto_install_enabled(),
            auto_update: is_auto_update_enabled(),
            profile_on_remove: profile_on_remove_mode(),
        }
    }

    fn refresh_settings_ui(&mut self) {
        let v = self.settings_view();
        self.settings.sync_view(&v);
        if self.active_page == ActivePage::Settings {
            self.settings.clamp_scroll(self.height, self.scale, &v, &self.updater);
            self.invalidate_main();
        }
    }

    fn back_btn_rect(&self) -> RectF {
        RectF::new(self.p(20), self.p(13), self.p(34), self.p(30))
    }

    /// Switches the in-window active page. Returns `Some(show_search)` when the caller
    /// must toggle `search_hwnd` visibility strictly outside `APP.with(...)`.
    fn set_page(&mut self, page: ActivePage) -> Option<bool> {
        let prev = self.active_page;
        if prev == page {
            return None;
        }
        if prev == ActivePage::Games {
            self.stop_toggle_capture();
            if self.overlay.visible && self.overlay_from_manager {
                self.close_overlay_and_restore();
            }
        }
        if prev == ActivePage::Mapping {
            let _ = self.mapping.cancel_capture();
            self.controller.is_capturing = self.capturing_toggle.is_some();
        }
        self.hover_id = -1;
        self.clear_drag_select();
        self.clear_multi_select();
        self.last_mouse_pos = (-99999, -99999);
        self.dragging_scroll = false;
        match page {
            ActivePage::Games => {}
            ActivePage::Settings => {
                self.settings.enter();
                let v = self.settings_view();
                self.settings.sync_view(&v);
            }
            ActivePage::Mapping => {
                self.mapping.enter();
            }
            ActivePage::HiddenRhi => {
                self.hidden_scroll_offset = 0;
                self.hidden_selected_row = -1;
                self.hidden_bottom_focus = false;
                self.refresh_hidden_profiles();
            }
        }
        if page != ActivePage::HiddenRhi {
            self.hidden_has_profile.clear();
        }
        self.active_page = page;
        self.update_controller_interval();
        self.invalidate_main();
        let was_games = prev == ActivePage::Games;
        let is_games = page == ActivePage::Games;
        if was_games != is_games {
            Some(is_games)
        } else {
            None
        }
    }

    fn maybe_auto_check_updates(&mut self) {
        if self.updater.busy() || self.updater.available.is_some() || !is_auto_update_enabled() {
            return;
        }
        unsafe {
            if windows_sys::Win32::UI::WindowsAndMessaging::IsWindowVisible(self.main_hwnd) == 0
                || IsIconic(self.main_hwnd) != 0
            {
                return;
            }
        }
        let now = current_unix_secs();
        if !updater::auto_check_due(last_update_check_unix(), now) {
            return;
        }
        set_last_update_check_unix(now);
        self.updater.start_check(self.main_hwnd, WM_APP_UPDATE_EVENT, true);
    }

    fn bottom_bar_h(&self) -> i32 {
        self.pi(72)
    }

    fn list_rect(&self) -> (i32, i32, i32, i32) {
        let pad = self.pi(24);
        let top = self.pi(140);
        let bot_h = self.bottom_bar_h();
        let w = (self.width - pad * 2).max(self.pi(200));
        let h = (self.height - bot_h - top + self.pi(4)).max(self.pi(60));
        (pad, top, w, h)
    }

    fn scroll_track_rect(&self) -> RectF {
        let (card_x, top, card_w, h) = self.list_rect();
        RectF::new(
            (card_x + card_w - self.pi(12)) as f32,
            (top + self.pi(6)) as f32,
            self.p(10),
            (h - self.pi(12)).max(self.pi(20)) as f32,
        )
    }

    fn settings_btn_rect(&self) -> RectF {
        let bot_y = (self.height - self.bottom_bar_h()) as f32;
        let pad = self.p(24);
        let sz = self.p(36);
        RectF::new(self.width as f32 - pad - sz, bot_y + self.p(18), sz, sz)
    }

    fn controller_btn_rect(&self) -> RectF {
        let sr = self.settings_btn_rect();
        RectF::new(sr.x - self.p(8) - sr.w, sr.y, sr.w, sr.h)
    }

    fn show_hidden_btn(&self) -> bool {
        is_rhi_sync_enabled() && !self.hidden_rhi_indices.is_empty()
    }

    fn hidden_btn_rect(&self) -> RectF {
        let cr = self.controller_btn_rect();
        RectF::new(cr.x - self.p(8) - cr.w, cr.y, cr.w, cr.h)
    }

    fn is_multi_select(&self) -> bool {
        self.multi_selected.len() >= 2
    }

    fn clear_multi_select(&mut self) {
        self.multi_selected.clear();
        self.selection_anchor = None;
        if (12..=15).contains(&self.hover_id) {
            self.hover_id = -1;
        }
    }

    fn clear_drag_select(&mut self) {
        self.drag_select_start = None;
        self.drag_selecting = false;
        self.drag_select_ctrl = false;
        self.drag_select_base.clear();
        self.drag_select_base.shrink_to_fit();
        if self.drag_scroll_timer {
            self.drag_scroll_timer = false;
            if !self.main_hwnd.is_null() {
                unsafe {
                    KillTimer(self.main_hwnd, TIMER_DRAG_SCROLL);
                }
            }
        }
    }

    fn update_drag_select(&mut self, y: i32) -> bool {
        let Some((_, _, start_vi)) = self.drag_select_start else {
            return false;
        };
        let len = self.filtered_indices.len();
        if len == 0 {
            return false;
        }
        let (_, list_top, _, list_h) = self.list_rect();
        let row_h = self.pi(48);
        let clamped_y = y.clamp(list_top, list_top + list_h - 1);
        let cur_vi = ((clamped_y - list_top + self.scroll_offset) / row_h)
            .clamp(0, (len - 1) as i32) as usize;
        if !self.drag_selecting {
            if cur_vi == start_vi {
                return false;
            }
            self.drag_selecting = true;
        }
        if self.overlay.visible && self.overlay_from_manager {
            self.close_overlay_and_restore();
        }
        let start_clamped = start_vi.min(len - 1);
        let (lo, hi) = if start_clamped <= cur_vi {
            (start_clamped, cur_vi)
        } else {
            (cur_vi, start_clamped)
        };
        self.multi_selected.clear();
        if self.drag_select_ctrl {
            for &gi in &self.drag_select_base {
                self.multi_selected.insert(gi);
            }
        }
        for idx in lo..=hi {
            if let Some(&gi) = self.filtered_indices.get(idx) {
                self.multi_selected.insert(gi);
            }
        }
        self.selection_anchor = Some(start_clamped);
        self.hover_id = 2000 + cur_vi as i32;

        let max_scroll = (self.content_height - list_h).max(0);
        let want_timer = (y < list_top && self.scroll_offset > 0)
            || (y > list_top + list_h && self.scroll_offset < max_scroll);
        if want_timer && !self.drag_scroll_timer {
            self.drag_scroll_timer = true;
            unsafe {
                SetTimer(self.main_hwnd, TIMER_DRAG_SCROLL, 30, None);
            }
        } else if !want_timer && self.drag_scroll_timer {
            self.drag_scroll_timer = false;
            unsafe {
                KillTimer(self.main_hwnd, TIMER_DRAG_SCROLL);
            }
        }
        true
    }

    fn bulk_installed_count(&self) -> usize {
        self.multi_selected
            .iter()
            .filter(|&&gi| self.installed_flags.get(gi).copied().unwrap_or(false))
            .count()
    }

    fn bulk_uninstalled_count(&self) -> usize {
        self.multi_selected
            .iter()
            .filter(|&&gi| {
                !self.installed_flags.get(gi).copied().unwrap_or(false)
                    && self.exists_flags.get(gi).copied().unwrap_or(false)
            })
            .count()
    }

    fn collect_selected_games(&self) -> Vec<(GameEntry, bool)> {
        self.filtered_indices
            .iter()
            .copied()
            .filter(|gi| self.multi_selected.contains(gi))
            .filter_map(|gi| {
                let g = self.all_games.get(gi)?.clone();
                let inst = self.installed_flags.get(gi).copied().unwrap_or(false);
                Some((g, inst))
            })
            .collect()
    }

    /// Returns `(install_rect, uninstall_rect, remove_rect, clear_rect)` sized to fit cleanly
    /// down to the 440 px minimum window width.
    fn bulk_btn_rects(&self) -> (Option<RectF>, Option<RectF>, RectF, RectF) {
        let sr = self.settings_btn_rect();
        let has_inst = self.bulk_installed_count() > 0;
        let has_uninst = self.bulk_uninstalled_count() > 0;
        let mixed = has_inst && has_uninst;
        let h = self.p(32);
        let y = sr.y + (sr.h - h) * 0.5;
        let gap = if mixed { self.p(5) } else { self.p(6) };
        let clr_w = if mixed { self.p(54) } else { self.p(58) };
        let rem_w = if mixed { self.p(86) } else { self.p(92) };
        let uninst_w = if mixed { self.p(94) } else { self.p(100) };
        let inst_w = if mixed { self.p(80) } else { self.p(88) };

        let clr_r = RectF::new(sr.x + sr.w - clr_w, y, clr_w, h);
        let rem_r = RectF::new(clr_r.x - gap - rem_w, y, rem_w, h);
        let mut cursor_x = rem_r.x;
        let uninst_r = has_inst.then(|| {
            let r = RectF::new(cursor_x - gap - uninst_w, y, uninst_w, h);
            cursor_x = r.x;
            r
        });
        let inst_r = has_uninst.then(|| RectF::new(cursor_x - gap - inst_w, y, inst_w, h));
        (inst_r, uninst_r, rem_r, clr_r)
    }

    fn bulk_install_selected(&mut self) -> Option<String> {
        let targets: Vec<(usize, GameEntry)> = self
            .filtered_indices
            .iter()
            .copied()
            .filter(|gi| {
                self.multi_selected.contains(gi)
                    && !self.installed_flags.get(*gi).copied().unwrap_or(false)
                    && self.exists_flags.get(*gi).copied().unwrap_or(false)
            })
            .filter_map(|gi| Some((gi, self.all_games.get(gi)?.clone())))
            .collect();
        let mut done = 0usize;
        let mut skipped_ac = 0usize;
        let mut failed = 0usize;
        for (gi, g) in targets {
            if self.anticheat_flags.get(gi).copied().unwrap_or(false) {
                skipped_ac += 1;
                continue;
            }
            remove_excluded(&g.exclusion_key());
            remove_excluded(&g.install_path);
            let cur = g.settings();
            match install_auto(&g, &cur) {
                Ok(_) => {
                    done += 1;
                    if let Some(slot) = self.installed_flags.get_mut(gi) {
                        *slot = find_installed_dll(&g.install_path).is_some();
                    }
                }
                Err(_) => failed += 1,
            }
        }
        self.clear_multi_select();
        self.apply_search_filter();
        diagnostics::record(
            "game",
            &format!("bulk_install done={done} skipped_ac={skipped_ac} failed={failed}"),
        );
        self.invalidate_main();
        if failed > 0 {
            Some(format!(
                "Could not install into {} game{}.",
                failed,
                if failed == 1 { "" } else { "s" }
            ))
        } else if done == 0 && skipped_ac > 0 {
            Some(format!(
                "Skipped {} anti-cheat game{}. Install individually to confirm.",
                skipped_ac,
                if skipped_ac == 1 { "" } else { "s" }
            ))
        } else {
            None
        }
    }

    fn bulk_uninstall_selected(&mut self) -> Option<String> {
        let items = self.collect_selected_games();
        let mut done = 0usize;
        let mut locked = 0usize;
        let mut close_ov = false;
        for (g, installed) in items {
            if !installed {
                continue;
            }
            if !uninstall(&g.install_path) {
                locked += 1;
                continue;
            }
            add_excluded(&g.exclusion_key());
            if self.overlay.visible
                && self.overlay_from_manager
                && self.overlay.game.as_ref().is_some_and(|og| og == &g)
            {
                close_ov = true;
            }
            if let Some(gi) = self.all_games.iter().position(|x| x == &g) {
                if let Some(slot) = self.installed_flags.get_mut(gi) {
                    *slot = find_installed_dll(&g.install_path).is_some();
                }
            }
            done += 1;
        }
        if close_ov {
            self.close_overlay_and_restore();
        }
        self.clear_multi_select();
        self.apply_search_filter();
        diagnostics::record("game", &format!("bulk_uninstall done={done} locked={locked}"));
        self.invalidate_main();
        (locked > 0).then(|| {
            format!(
                "Close running game{} first to uninstall {}.",
                if locked == 1 { "" } else { "s" },
                locked
            )
        })
    }

    fn bulk_remove_entries(&mut self, items: &[(GameEntry, bool)], delete_profile: bool) -> Option<String> {
        let mut removed = 0usize;
        let mut locked = 0usize;
        let mut close_ov = false;
        for (g, installed) in items {
            if *installed && !uninstall(&g.install_path) {
                locked += 1;
                continue;
            }
            if delete_profile {
                delete_saved_profile(g);
            }
            if g.from_rhi {
                hide_game(g, *installed);
            }
            remove_manual_game(g);
            if self.overlay.visible
                && self.overlay_from_manager
                && self.overlay.game.as_ref().is_some_and(|og| og == g)
            {
                close_ov = true;
            }
            removed += 1;
        }
        if close_ov {
            self.close_overlay_and_restore();
        }
        diagnostics::record(
            "game",
            &format!("bulk_removed removed={removed} locked={locked} profile_deleted={delete_profile}"),
        );
        self.clear_multi_select();
        self.reload_games();
        self.refresh_settings_ui();
        self.row_btn_focus = 0;
        self.hover_id = -1;
        if self.selected_by_mouse && self.last_mouse_pos.0 >= 0 {
            let _ = self.update_main_hover(self.last_mouse_pos.0, self.last_mouse_pos.1);
        }
        self.invalidate_main();
        (locked > 0).then(|| {
            format!(
                "Close running game{} first to remove {}.",
                if locked == 1 { "" } else { "s" },
                locked
            )
        })
    }

    fn hidden_row_h(&self) -> i32 {
        self.pi(62)
    }

    fn refresh_hidden_profiles(&mut self) {
        self.hidden_has_profile = self
            .hidden_rhi_indices
            .iter()
            .map(|&gi| has_saved_profile(&self.all_games[gi]))
            .collect();
    }

    fn hidden_max_scroll(&self) -> i32 {
        let (_, _, _, list_h) = self.hidden_list_rect();
        ((self.hidden_rhi_indices.len() as i32) * self.hidden_row_h() - list_h).max(0)
    }

    fn hidden_list_rect(&self) -> (i32, i32, i32, i32) {
        let pad = self.pi(24);
        let top = self.pi(126);
        let w = (self.width - pad * 2).max(self.pi(200));
        let row_h = self.hidden_row_h();
        let avail_h = (self.height - top - self.pi(24)).max(row_h);
        let content_h = (self.hidden_rhi_indices.len() as i32) * row_h;
        let h = content_h.min(avail_h).max(row_h);
        (pad, top, w, h)
    }

    fn hidden_restore_btn_rect(&self, visible_idx: usize) -> RectF {
        let (card_x, list_top, card_w, list_h) = self.hidden_list_rect();
        let row_h = self.hidden_row_h();
        let btn_w = self.pi(92);
        let btn_h = self.pi(30);
        let inner_pad = self.pi(14);
        let gutter = if (self.hidden_rhi_indices.len() as i32) * row_h > list_h {
            self.pi(10)
        } else {
            0
        };
        let y = list_top + (visible_idx as i32) * row_h - self.hidden_scroll_offset
            + (row_h - btn_h) / 2;
        RectF::new(
            (card_x + card_w - inner_pad - gutter - btn_w) as f32,
            y as f32,
            btn_w as f32,
            btn_h as f32,
        )
    }

    fn restore_all_btn_rect(&self) -> RectF {
        let pad = self.p(24);
        let bw = self.p(104);
        let bh = self.p(30);
        RectF::new(self.width as f32 - pad - bw, self.p(87), bw, bh)
    }

    fn row_remove_btn_rect(&self, visible_idx: usize) -> RectF {
        let (card_x, list_top, card_w, list_h) = self.list_rect();
        let row_h = self.pi(48);
        let btn_sz = self.pi(32);
        let inner_pad = self.pi(12);
        let gutter = if self.content_height > list_h { self.pi(12) } else { 0 };
        let y = list_top + (visible_idx as i32) * row_h - self.scroll_offset + (row_h - btn_sz) / 2;
        RectF::new(
            (card_x + card_w - inner_pad - gutter - btn_sz) as f32,
            y as f32,
            btn_sz as f32,
            btn_sz as f32,
        )
    }

    fn row_btn_rect(&self, visible_idx: usize) -> RectF {
        let (card_x, list_top, card_w, list_h) = self.list_rect();
        let row_h = self.pi(48);
        let btn_w = self.pi(108);
        let btn_h = self.pi(32);
        let rem_sz = self.pi(32);
        let gap = self.pi(6);
        let inner_pad = self.pi(12);
        let gutter = if self.content_height > list_h { self.pi(12) } else { 0 };
        let y = list_top + (visible_idx as i32) * row_h - self.scroll_offset + (row_h - btn_h) / 2;
        RectF::new(
            (card_x + card_w - inner_pad - gutter - rem_sz - gap - btn_w) as f32,
            y as f32,
            btn_w as f32,
            btn_h as f32,
        )
    }

    /// Pure in-memory Steam-style search + sort filter (zero disk I/O).
    fn apply_search_filter(&mut self) {
        let q = self.search_text.trim();
        let is_visible = |i: usize| -> bool {
            let ex = self.exists_flags.get(i).copied().unwrap_or(false);
            let prof = self.has_profile_flags.get(i).copied().unwrap_or(false);
            let hidden = self.hidden_flags.get(i).copied().unwrap_or(false);
            (ex || prof) && !hidden
        };
        let names_lc: Vec<String> = self
            .all_games
            .iter()
            .map(|g| g.name.to_lowercase())
            .collect();
        let mode = self.sort_mode;
        let mut idxs: Vec<usize>;
        if q.is_empty() {
            idxs = (0..self.all_games.len()).filter(|&i| is_visible(i)).collect();
            sort_indices_by_mode(
                &mut idxs,
                mode,
                &names_lc,
                &self.exists_flags,
                &self.last_played_ts,
            );
        } else {
            let pq = search::PreparedQuery::new(q);
            let mut scored: Vec<(usize, i64)> = self
                .all_games
                .iter()
                .enumerate()
                .filter_map(|(i, g)| {
                    if !is_visible(i) {
                        return None;
                    }
                    let s = pq.score_game(&g.name, g.steam_app_id);
                    (s > 0.0).then_some((i, (s * 1_000_000.0).round() as i64))
                })
                .collect();
            scored.sort_by(|&(a, sa), &(b, sb)| {
                sb.cmp(&sa).then_with(|| {
                    cmp_game_order(
                        a,
                        b,
                        mode,
                        &names_lc,
                        &self.exists_flags,
                        &self.last_played_ts,
                    )
                })
            });
            idxs = scored.into_iter().map(|(i, _)| i).collect();
        }
        if self.selected_row >= idxs.len() as i32 {
            self.selected_row = -1;
            self.row_btn_focus = 0;
        }
        self.filtered_indices = idxs;
        self.content_height = (self.filtered_indices.len() as i32) * self.pi(48);
        let (_, _, _, list_h) = self.list_rect();
        let max_scroll = (self.content_height - list_h).max(0);
        self.scroll_offset = self.scroll_offset.clamp(0, max_scroll);

        let mut hidxs: Vec<usize> = (0..self.all_games.len())
            .filter(|&i| {
                self.all_games[i].from_rhi
                    && (self.exists_flags.get(i).copied().unwrap_or(false)
                        || self.has_profile_flags.get(i).copied().unwrap_or(false))
                    && self.hidden_flags.get(i).copied().unwrap_or(false)
            })
            .collect();
        hidxs.sort_by_cached_key(|&i| (self.all_games[i].name.to_lowercase(), i));
        self.hidden_rhi_indices = hidxs;
        if self.hidden_selected_row >= self.hidden_rhi_indices.len() as i32 {
            self.hidden_selected_row = if self.hidden_rhi_indices.is_empty() { -1 } else { 0 };
        }
        if self.active_page == ActivePage::HiddenRhi {
            self.refresh_hidden_profiles();
        }
        self.hidden_scroll_offset = self.hidden_scroll_offset.clamp(0, self.hidden_max_scroll());
        if !self.show_hidden_btn() && self.bottom_focus == 3 {
            self.bottom_focus = 0;
        }
    }

    fn rebuild_filter(&mut self) {
        let awacy = self
            .awacy_cache
            .get_or_insert_with(crate::anticheat::load_awacy_cache);
        let dxvk_bl = self.dxvk_bl_cache.get_or_insert_with(load_dxvk_blacklist);
        let vac_map = self.vac_map_cache.get_or_insert_with(|| {
            let vac_ids: std::collections::HashSet<u32> = self
                .all_games
                .iter()
                .filter_map(|g| g.steam_app_id)
                .collect();
            if !vac_ids.is_empty() {
                crate::anticheat::steam_appinfo_path()
                    .map(|p| crate::anticheat::read_steam_vac_map(&p, &vac_ids))
                    .unwrap_or_default()
            } else {
                std::collections::HashMap::new()
            }
        });

        let hidden = load_hidden_games();
        self.installed_flags.clear();
        self.exists_flags.clear();
        self.anticheat_flags.clear();
        self.hidden_flags.clear();
        for g in &self.all_games {
            let ex = g.has_executable();
            let mut inst = find_installed_dll(&g.install_path).is_some();
            if !ex && inst {
                uninstall(&g.install_path);
                inst = find_installed_dll(&g.install_path).is_some();
                diagnostics::record("sync", &format!("cleaned_orphaned_dlls game={}", g.name));
            }
            let ac = dxvk_bl.contains(&g.name.to_lowercase())
                || crate::anticheat::awacy_matches(awacy, &g.name, g.steam_app_id)
                || g.steam_app_id
                    .and_then(|id| vac_map.get(&id))
                    .copied()
                    .unwrap_or(false)
                || (ex && *self
                    .ac_cache
                    .entry(g.install_path.to_lowercase())
                    .or_insert_with(|| g.has_anticheat()));
            let ac = !crate::anticheat::is_discontinued_anticheat(&g.name, g.steam_app_id) && ac;
            let hid = g.from_rhi && is_game_hidden(&hidden, g);
            self.installed_flags.push(inst);
            self.exists_flags.push(ex);
            self.anticheat_flags.push(ac);
            self.hidden_flags.push(hid);
        }
        self.has_profile_flags = load_profile_flags_for(&self.all_games, &self.exists_flags);
        if self.sort_mode >= 4 {
            self.last_played_ts = load_play_timestamps_for(&self.all_games);
        } else {
            self.last_played_ts.clear();
        }
        self.apply_search_filter();
    }

    fn release_idle_memory(&mut self) {
        self.awacy_cache = None;
        self.dxvk_bl_cache = None;
        self.vac_map_cache = None;
        anticheat::clear_vac_map_cache();
        self.clear_drag_select();
        *self.cached_canvas.borrow_mut() = None;
        if self.sort_mode < 4 {
            self.last_played_ts.clear();
        }
        self.last_played_ts.shrink_to_fit();
        self.hidden_has_profile.clear();
        self.hidden_has_profile.shrink_to_fit();
        self.multi_selected.clear();
        self.multi_selected.shrink_to_fit();
        self.selection_anchor = None;
        if self.ac_cache.len() > self.all_games.len() + 16 {
            let valid_paths: std::collections::HashSet<String> = self
                .all_games
                .iter()
                .map(|g| g.install_path.to_lowercase())
                .collect();
            self.ac_cache.retain(|k, _| valid_paths.contains(k));
        }
        self.ac_cache.shrink_to_fit();
        if !self.overlay.visible {
            self.overlay.release_hdr();
            self.overlay.release_canvas();
        }
        if !self.overlay.visible
            && !self.main_hwnd.is_null()
            && unsafe { IsWindowVisible(self.main_hwnd) == 0 }
        {
            gfx::clear_gdip_cache();
            #[link(name = "kernel32")]
            extern "system" {
                fn GetCurrentProcess() -> isize;
                fn SetProcessWorkingSetSize(
                    h_process: isize,
                    dw_min: usize,
                    dw_max: usize,
                ) -> i32;
            }
            unsafe {
                let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
            }
        }
    }

    fn reload_games(&mut self) {
        self.clear_drag_select();
        self.clear_multi_select();
        self.all_games = load_all_games();
        self.awacy_cache = None;
        self.dxvk_bl_cache = None;
        self.vac_map_cache = None;
        self.rebuild_filter();
        self.invalidate_main();
    }

    fn search_pos_args(&self) -> Option<(HWND, i32, i32, i32, i32)> {
        if self.search_hwnd.is_null() {
            return None;
        }
        let sr = self.search_box_rect();
        Some((
            self.search_hwnd,
            (sr.x + self.p(38)) as i32,
            (sr.y + self.p(10)) as i32,
            (sr.w - self.p(52)).max(self.p(60)) as i32,
            self.pi(20),
        ))
    }

    fn layout_search(&self) {
        unsafe {
            apply_search_pos(self.search_pos_args());
        }
    }

    fn invalidate_main(&self) {
        if !self.main_hwnd.is_null() {
            unsafe {
                InvalidateRect(self.main_hwnd, std::ptr::null(), 0);
            }
        }
    }

    fn start_sync(&mut self) {
        if self.sync_busy {
            self.sync_queued = true;
            return;
        }
        self.sync_busy = true;
        let gen = self.sync_gen;
        let need_ts = self.sort_mode >= 4;
        let hwnd_val = self.main_hwnd as usize;
        let mut ac_cache = self.ac_cache.clone();
        let (tx, rx) = mpsc::channel();
        self.sync_rx = Some(rx);
        std::thread::spawn(move || {
            prime_startup_mode();
            let games = load_all_games();
            let rhi_connected = is_rhi_sync_enabled() && is_rhi_connected();
            crate::anticheat::maybe_refresh_awacy_async();
            let awacy = crate::anticheat::load_awacy_cache();
            let bl = load_rhi_blacklist();
            let vac_ids: std::collections::HashSet<u32> = games
                .iter()
                .filter_map(|g| g.steam_app_id)
                .collect();
            let vac_map = if !vac_ids.is_empty() {
                crate::anticheat::steam_appinfo_path()
                    .map(|p| crate::anticheat::read_steam_vac_map(&p, &vac_ids))
                    .unwrap_or_default()
            } else {
                std::collections::HashMap::new()
            };
            let hidden = load_hidden_games();
            let exists_flags: Vec<bool> = games.iter().map(|g| g.has_executable()).collect();
            let has_profile_flags = load_profile_flags_for(&games, &exists_flags);
            let (added, upgraded, pending, sync_installed) = core::auto_install_missing_with_status(
                &games,
                &mut ac_cache,
                &awacy,
                &bl,
                &vac_map,
                &hidden,
                &exists_flags,
            );
            let valid_paths: std::collections::HashSet<String> = games
                .iter()
                .map(|g| g.install_path.to_lowercase())
                .collect();
            ac_cache.retain(|k, _| valid_paths.contains(k));
            let dxvk_bl = &bl.0;
            let mut installed_flags = Vec::with_capacity(games.len());
            let mut anticheat_flags = Vec::with_capacity(games.len());
            let mut hidden_flags = Vec::with_capacity(games.len());
            for (i, g) in games.iter().enumerate() {
                let ex = exists_flags[i];
                let mut inst = if ex {
                    sync_installed.get(i).copied().unwrap_or(false)
                } else {
                    find_installed_dll(&g.install_path).is_some()
                };
                if !ex && inst {
                    uninstall(&g.install_path);
                    inst = find_installed_dll(&g.install_path).is_some();
                    diagnostics::record("sync", &format!("cleaned_orphaned_dlls game={}", g.name));
                }
                let ac = dxvk_bl.contains(&g.name.to_lowercase())
                    || crate::anticheat::awacy_matches(&awacy, &g.name, g.steam_app_id)
                    || g.steam_app_id
                        .and_then(|id| vac_map.get(&id))
                        .copied()
                        .unwrap_or(false)
                    || (ex && *ac_cache
                        .entry(g.install_path.to_lowercase())
                        .or_insert_with(|| g.has_anticheat()));
                let ac = !crate::anticheat::is_discontinued_anticheat(&g.name, g.steam_app_id) && ac;
                let hid = g.from_rhi && is_game_hidden(&hidden, g);
                installed_flags.push(inst);
                anticheat_flags.push(ac);
                hidden_flags.push(hid);
            }
            let last_played_ts = if need_ts {
                load_play_timestamps_for(&games)
            } else {
                Vec::new()
            };
            let _ = tx.send(SyncResult {
                games,
                installed_flags,
                exists_flags,
                has_profile_flags,
                anticheat_flags,
                hidden_flags,
                last_played_ts,
                ac_cache,
                added,
                upgraded,
                pending,
                rhi_connected,
                gen,
            });
            unsafe {
                PostMessageW(hwnd_val as HWND, WM_APP_SYNC_DONE, 0, 0);
            }
        });
    }

    fn finish_sync(&mut self) {
        self.sync_busy = false;
        let Some(rx) = self.sync_rx.take() else {
            return;
        };
        let Ok(res) = rx.try_recv() else {
            return;
        };
        let run_queued = std::mem::take(&mut self.sync_queued);
        if res.gen != self.sync_gen {
            if run_queued {
                self.start_sync();
            }
            return;
        }
        let changed = self.all_games != res.games;
        let rhi_conn_changed = self.rhi_connected != res.rhi_connected;
        self.rhi_connected = res.rhi_connected;
        let mut sort_reset = false;
        if (!is_rhi_sync_enabled() || !self.rhi_connected) && self.sort_mode >= 4 {
            self.sort_mode = 0;
            set_sort_mode(0);
            self.last_played_ts.clear();
            sort_reset = true;
        }
        if rhi_conn_changed {
            self.refresh_settings_ui();
        }
        let flags_changed = self.installed_flags != res.installed_flags
            || self.exists_flags != res.exists_flags
            || self.has_profile_flags != res.has_profile_flags
            || self.anticheat_flags != res.anticheat_flags
            || self.hidden_flags != res.hidden_flags
            || self.last_played_ts != res.last_played_ts;
        self.all_games = res.games;
        self.installed_flags = res.installed_flags;
        self.exists_flags = res.exists_flags;
        self.has_profile_flags = res.has_profile_flags;
        self.anticheat_flags = res.anticheat_flags;
        self.hidden_flags = res.hidden_flags;
        self.last_played_ts = res.last_played_ts;
        self.ac_cache = res.ac_cache;
        if changed {
            self.clear_drag_select();
            self.clear_multi_select();
        }
        let inst_count = self.installed_flags.iter().filter(|&&v| v).count();
        let vis_count = (0..self.all_games.len())
            .filter(|&i| self.exists_flags[i] && !self.hidden_flags[i])
            .count();
        diagnostics::record(
            "sync",
            &format!(
                "games={} visible={} installed={} added={} upgraded={} pending={} rhi={}",
                self.all_games.len(),
                vis_count,
                inst_count,
                res.added,
                res.upgraded,
                res.pending,
                res.rhi_connected
            ),
        );
        if changed
            && self.overlay.visible
            && self
                .overlay
                .game
                .as_ref()
                .is_some_and(|g| !self.all_games.contains(g))
        {
            self.close_overlay_and_restore();
        }
        let visible = unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::IsWindowVisible(self.main_hwnd) != 0
        };
        if res.added > 0
            || res.upgraded > 0
            || changed
            || flags_changed
            || rhi_conn_changed
            || sort_reset
        {
            // Pure in-memory filter update (flags were already computed off-thread).
            self.apply_search_filter();
            if visible {
                self.invalidate_main();
            }
        }
        unsafe {
            if res.pending > 0 && self.pending_retries < 3 {
                self.pending_retries += 1;
                SetTimer(self.main_hwnd, TIMER_PENDING, 15000, None);
            } else {
                KillTimer(self.main_hwnd, TIMER_PENDING);
            }
        }
        if rhi_conn_changed && visible {
            self.invalidate_main();
        }
        if run_queued {
            self.start_sync();
        } else if !visible {
            self.release_idle_memory();
        }
    }

    fn sync_user_hotkey(&mut self) {
        unsafe {
            let want_default = wants_default_hotkey(&self.bindings);
            if want_default {
                if !self.hotkey_ok {
                    self.hotkey_ok = RegisterHotKey(
                        self.main_hwnd,
                        HOTKEY_ID,
                        MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
                        VK_D,
                    ) != 0;
                }
            } else if self.hotkey_ok {
                UnregisterHotKey(self.main_hwnd, HOTKEY_ID);
                self.hotkey_ok = false;
            }
            if self.user_hotkey_ok {
                UnregisterHotKey(self.main_hwnd, HOTKEY_USER_TOGGLE);
                self.user_hotkey_ok = false;
            }
            let packed = self.bindings.get_key(bindings::PadAction::ToggleOverlay);
            if packed != 0 && !want_default {
                let bmods = packed >> 16;
                let vk = packed & 0xFFFF;
                let mut wmods = MOD_NOREPEAT;
                if (bmods & 1) != 0 {
                    wmods |= MOD_CONTROL;
                }
                if (bmods & 2) != 0 {
                    wmods |= MOD_ALT;
                }
                if (bmods & 4) != 0 {
                    wmods |= 0x0004; // MOD_SHIFT
                }
                self.user_hotkey_ok =
                    RegisterHotKey(self.main_hwnd, HOTKEY_USER_TOGGLE, wmods, vk) != 0;
            }
            self.controller.use_os_toggle_hotkey =
                self.user_hotkey_ok || (want_default && self.hotkey_ok);
        }
        self.update_tray_tooltip();
        self.update_controller_interval();
    }

    fn tray_tooltip_for(bindings: &ControllerBindings) -> String {
        Self::tray_tooltip_for_style(bindings, bindings::PadStyle::Xbox)
    }

    fn tray_tooltip_for_style(
        bindings: &ControllerBindings,
        style: bindings::PadStyle,
    ) -> String {
        let hotkey = bindings.format_action_styled(bindings::PadAction::ToggleOverlay, style);
        if hotkey.is_empty() || hotkey == "Unbound" {
            "Anti-Deadzone Manager".to_string()
        } else {
            format!("Anti-Deadzone Manager ({})", hotkey)
        }
    }

    fn current_tray_tooltip(&self) -> String {
        Self::tray_tooltip_for_style(&self.bindings, self.controller.active_style())
    }

    fn update_tray_tooltip(&self) {
        if !self.tray_added || self.main_hwnd.is_null() {
            return;
        }
        let tip_str = self.current_tray_tooltip();
        unsafe {
            let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
            nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
            nid.hWnd = self.main_hwnd;
            nid.uID = 1;
            nid.uFlags = NIF_TIP;
            let tip = to_wide(&tip_str);
            let tip_len = tip.len().min(nid.szTip.len().saturating_sub(1));
            nid.szTip[..tip_len].copy_from_slice(&tip[..tip_len]);
            nid.szTip[nid.szTip.len() - 1] = 0;
            Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    fn readd_tray_icon(&mut self) {
        if self.main_hwnd.is_null() {
            return;
        }
        let tip_str = self.current_tray_tooltip();
        unsafe {
            let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
            nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
            nid.hWnd = self.main_hwnd;
            nid.uID = 1;
            nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
            nid.uCallbackMessage = WM_APP_TRAY;
            nid.hIcon = self.app_icon;
            let tip = to_wide(&tip_str);
            let tip_len = tip.len().min(nid.szTip.len().saturating_sub(1));
            nid.szTip[..tip_len].copy_from_slice(&tip[..tip_len]);
            nid.szTip[nid.szTip.len() - 1] = 0;
            self.tray_added =
                Shell_NotifyIconW(NIM_ADD, &nid) != 0 || Shell_NotifyIconW(NIM_MODIFY, &nid) != 0;
        }
    }

    fn reset_main_hover_state(&mut self) {
        self.selected_row = -1;
        self.row_btn_focus = 0;
        self.selected_by_mouse = false;
        self.hover_id = -1;
        self.tracking_mouse = false;
        self.bottom_focus = 0;
        self.clear_drag_select();
        self.clear_multi_select();
        self.last_mouse_pos = (-99999, -99999);
    }

    fn update_main_hover(&mut self, x: i32, y: i32) -> bool {
        let mut hov = -1;
        let mut row_hovered = false;
        let mut changed = false;
        let in_client = x >= 0 && y >= 0 && x <= self.width && y <= self.height;
        if in_client {
            for id in [1, 2, 3] {
                if hit(self.caption_rect(id), x, y) {
                    hov = id;
                    break;
                }
            }
        }
        if self.active_page == ActivePage::Settings {
            if hov < 0 && in_client && hit(self.back_btn_rect(), x, y) {
                hov = 9;
            }
            let sub_changed = if hov < 0 {
                let v = self.settings_view();
                self.settings
                    .on_mouse_move(x, y, self.width, self.height, self.scale, &v, &self.updater)
            } else {
                self.settings.on_mouse_leave()
            };
            let hov_changed = hov != self.hover_id;
            self.hover_id = hov;
            return hov_changed || sub_changed;
        }
        if self.active_page == ActivePage::Mapping {
            if hov < 0 && in_client && hit(self.back_btn_rect(), x, y) {
                hov = 9;
            }
            let sub_changed = if hov < 0 {
                self.mapping
                    .on_mouse_move(x, y, self.width, self.height, self.scale)
            } else {
                self.mapping.on_mouse_leave()
            };
            let hov_changed = hov != self.hover_id;
            self.hover_id = hov;
            return hov_changed || sub_changed;
        }
        if self.active_page == ActivePage::HiddenRhi {
            if hov < 0 && in_client && hit(self.back_btn_rect(), x, y) {
                hov = 9;
            }
            if hov < 0 && in_client && !self.hidden_rhi_indices.is_empty() && hit(self.restore_all_btn_rect(), x, y) {
                hov = 11;
            }
            if hov < 0 && in_client {
                let (card_x, list_top, card_w, list_h) = self.hidden_list_rect();
                if x >= card_x && x <= card_x + card_w && y >= list_top && y <= list_top + list_h {
                    let row_h = self.hidden_row_h();
                    let vi = ((y - list_top + self.hidden_scroll_offset) / row_h).max(0) as usize;
                    if vi < self.hidden_rhi_indices.len() && hit(self.hidden_restore_btn_rect(vi), x, y) {
                        hov = 4000 + vi as i32;
                    }
                }
            }
            let mut focus_changed = false;
            if hov >= 0 && (self.hidden_selected_row >= 0 || self.hidden_bottom_focus) {
                self.hidden_selected_row = -1;
                self.hidden_bottom_focus = false;
                focus_changed = true;
            }
            let hov_changed = hov != self.hover_id;
            self.hover_id = hov;
            return hov_changed || focus_changed;
        }
        if in_client {
            if self.is_multi_select() {
                let (inst_r, uninst_r, rem_r, clr_r) = self.bulk_btn_rects();
                if hov < 0 && hit(clr_r, x, y) {
                    hov = 14;
                }
                if hov < 0 && hit(rem_r, x, y) {
                    hov = 13;
                }
                if hov < 0 && uninst_r.is_some_and(|r| hit(r, x, y)) {
                    hov = 12;
                }
                if hov < 0 && inst_r.is_some_and(|r| hit(r, x, y)) {
                    hov = 15;
                }
            } else {
                if hov < 0 && hit(self.settings_btn_rect(), x, y) {
                    hov = 4;
                }
                if hov < 0 && hit(self.controller_btn_rect(), x, y) {
                    hov = 5;
                }
                if hov < 0 && self.show_hidden_btn() && hit(self.hidden_btn_rect(), x, y) {
                    hov = 10;
                }
            }
            if hov < 0 && hit(self.add_btn_rect(), x, y) {
                hov = 6;
            }
            if hov < 0 && hit(self.sort_btn_rect(), x, y) {
                hov = 16;
            }
            if hov < 0 && hit(self.shortcut_key_rect.get(), x, y) {
                hov = 8;
            }
            if hov < 0 && hit(self.shortcut_pad_rect.get(), x, y) {
                hov = 17;
            }
            if hov < 0 && self.rhi_status_clickable() && hit(self.status_hit_rect(), x, y) {
                hov = 7;
            }
            if hov < 0 {
                let (card_x, list_top, card_w, list_h) = self.list_rect();
                if x >= card_x
                    && x <= card_x + card_w
                    && y >= list_top
                    && y <= list_top + list_h
                    && !(self.content_height > list_h && hit(self.scroll_track_rect(), x, y))
                {
                    let row_h = self.pi(48);
                    let vi = ((y - list_top + self.scroll_offset) / row_h).max(0) as usize;
                    if vi < self.filtered_indices.len() {
                        let gi = self.filtered_indices[vi];
                        let row_exists = self.exists_flags.get(gi).copied().unwrap_or(false);
                        if row_exists && hit(self.row_btn_rect(vi), x, y) {
                            hov = 1000 + vi as i32;
                            row_hovered = true;
                            if !self.overlay.visible {
                                if self.selected_row != vi as i32
                                    || self.row_btn_focus != 1
                                    || self.bottom_focus != 0
                                {
                                    changed = true;
                                }
                                self.selected_row = vi as i32;
                                self.row_btn_focus = 1;
                                self.selected_by_mouse = true;
                                self.bottom_focus = 0;
                            }
                        } else if hit(self.row_remove_btn_rect(vi), x, y) {
                            hov = 3000 + vi as i32;
                            row_hovered = true;
                            if !self.overlay.visible {
                                if self.selected_row != vi as i32
                                    || self.row_btn_focus != 2
                                    || self.bottom_focus != 0
                                {
                                    changed = true;
                                }
                                self.selected_row = vi as i32;
                                self.row_btn_focus = 2;
                                self.selected_by_mouse = true;
                                self.bottom_focus = 0;
                            }
                        } else {
                            row_hovered = true;
                            hov = 2000 + vi as i32;
                            if !self.overlay.visible {
                                if self.selected_row != vi as i32
                                    || self.row_btn_focus != 0
                                    || self.bottom_focus != 0
                                {
                                    changed = true;
                                }
                                self.selected_row = vi as i32;
                                self.row_btn_focus = 0;
                                self.selected_by_mouse = true;
                                self.bottom_focus = 0;
                            }
                        }
                    }
                }
            }
        }
        if !row_hovered && !self.overlay.visible && self.selected_by_mouse && self.selected_row >= 0 {
            self.selected_row = -1;
            self.row_btn_focus = 0;
            self.selected_by_mouse = false;
            changed = true;
        }
        if hov != self.hover_id {
            self.hover_id = hov;
            changed = true;
        }
        changed
    }

    fn flush_pending_cfg(&mut self) {
        unsafe {
            KillTimer(self.main_hwnd, TIMER_CONFIG_DEBOUNCE);
        }
        if let Some((g, s)) = self.pending_cfg.take() {
            if g.tracked || find_installed_dll(&g.install_path).is_some() {
                write_config_for_game(&g, &s);
                self.input_block.bump_config_gen();
            }
            self.input_block.clear_live_preview();
        }
    }

    fn flush_pending_hdr(&mut self) {
        unsafe {
            KillTimer(self.main_hwnd, TIMER_HDR_DEBOUNCE);
        }
        if let Some(nits) = self.pending_hdr_nits.take() {
            core::save_hdr_nits(nits);
        }
        if let Some(sc) = self.pending_overlay_scale.take() {
            core::save_overlay_scale(sc);
            if self.overlay.has_saved_pos {
                self.overlay.save_position();
            }
        }
    }

    fn flush_pending_writes(&mut self) {
        self.flush_pending_cfg();
        self.flush_pending_hdr();
    }

    fn sync_block_flag(&self) {
        let mut mode = self.overlay.block_mode();
        if mode == 0 && self.release_ab_guard {
            mode = 2; // Keep all buttons & triggers masked until physically released (sticks stay live!)
        }
        self.input_block.set_mode(mode);
    }

    fn handle_overlay_actions(&mut self, actions: Vec<OverlayAction>) {
        for act in actions {
            match act {
                OverlayAction::None => {}
                OverlayAction::SettingsChanged(s) => {
                    if let Some(g) = self.overlay.game.clone() {
                        self.input_block.set_live_preview(&g.install_path, &s);
                        self.pending_cfg = Some((g, s));
                        unsafe {
                            SetTimer(self.main_hwnd, TIMER_CONFIG_DEBOUNCE, 100, None);
                        }
                    }
                }
                OverlayAction::MoveModeChanged(on) => {
                    self.controller.is_move_mode = on;
                }
                OverlayAction::HdrNitsChanged(nits) => {
                    self.pending_hdr_nits = Some(nits);
                    unsafe {
                        SetTimer(self.main_hwnd, TIMER_HDR_DEBOUNCE, 250, None);
                    }
                }
                OverlayAction::ScaleChanged(sc) => {
                    self.pending_overlay_scale = Some(sc);
                    self.overlay.paint_now(&self.bindings);
                    unsafe {
                        SetTimer(self.main_hwnd, TIMER_HDR_DEBOUNCE, 250, None);
                    }
                }
            }
        }
        self.controller.is_on_slider = (0..4).contains(&self.overlay.focus_index);
        self.sync_block_flag();
        if self.overlay.anim_active {
            let (opening, gen, _tx, target_y, slide_px) = self.overlay.anim_params();
            if self.anim_gen_atomic.load(Ordering::Relaxed) != gen {
                // Paint frame 0 synchronously while still at alpha=0 so the VSync clock
                // never loses its first 30-60ms to GDI+/HDR initialization.
                if opening {
                    self.overlay.paint_now(&self.bindings);
                }
                self.anim_gen_atomic.store(gen, Ordering::Relaxed);
                let flag = self.anim_gen_atomic.clone();
                let hwnd_val = self.main_hwnd as usize;
                // One-shot DwmFlush() VSync thread: hits exact monitor refresh (60/120/144/240 Hz),
                // uses ~0.0% CPU, and exits completely the instant the animation finishes!
                std::thread::spawn(move || {
                    let dur_ms = if opening { 210.0f64 } else { 140.0f64 };
                    let start = Instant::now();
                    loop {
                        // Sleep in kernel until next compositor VSync (0 CPU spinning!)
                        unsafe {
                            let hr = windows_sys::Win32::Graphics::Dwm::DwmFlush();
                            if hr != 0 {
                                std::thread::sleep(Duration::from_millis(4));
                            }
                        }
                        if flag.load(Ordering::Relaxed) != gen {
                            return;
                        }
                        let t = (start.elapsed().as_secs_f64() * 1000.0 / dur_ms).clamp(0.0, 1.0);
                        let (slide_ease, fade_ease) = if opening {
                            // Snappy cubic slide + smoother quadratic fade across the full open
                            (1.0 - (1.0 - t).powi(3), 1.0 - (1.0 - t).powi(2))
                        } else {
                            // Smooth ease-in slide + smoothstep fade-out across the full close
                            (1.0 - t * t, 1.0 - (t * t * (3.0 - 2.0 * t)))
                        };
                        let alpha = (255.0 * fade_ease).round().clamp(0.0, 255.0) as u32;
                        let y = target_y + (slide_px as f64 * (1.0 - slide_ease)).round() as i32;
                        let done = t >= 1.0;
                        let wp: u64 = (((alpha as u64) & 0xFF) << 1)
                            | (if done { 1u64 } else { 0u64 })
                            | ((gen & 0xFFFF_FFFF) << 16);
                        let lp = y as isize;
                        unsafe {
                            PostMessageW(hwnd_val as HWND, WM_APP_ANIM_STEP, wp as WPARAM, lp as LPARAM);
                        }
                        if done {
                            return;
                        }
                    }
                });
            }
        }
        self.update_controller_interval();
    }

    fn start_toggle_capture(&mut self, for_pad: bool) {
        self.capturing_toggle = Some(for_pad);
        self.cap_combo = 0;
        self.cap_keys.clear();
        self.cap_keys_mods = 0;
        unsafe {
            if !for_pad {
                if self.hotkey_ok {
                    UnregisterHotKey(self.main_hwnd, HOTKEY_ID);
                    self.hotkey_ok = false;
                }
                if self.user_hotkey_ok {
                    UnregisterHotKey(self.main_hwnd, HOTKEY_USER_TOGGLE);
                    self.user_hotkey_ok = false;
                }
            }
            SetFocus(self.main_hwnd);
        }
        self.controller.is_capturing = true;
        self.update_controller_interval();
        self.invalidate_main();
    }

    fn stop_toggle_capture(&mut self) {
        if self.capturing_toggle.is_none() {
            return;
        }
        self.capturing_toggle = None;
        self.cap_combo = 0;
        self.cap_keys.clear();
        self.cap_keys_mods = 0;
        self.sync_user_hotkey();
        self.controller.is_capturing = self.mapping.capturing.is_some();
        self.update_controller_interval();
        self.invalidate_main();
    }

    fn on_toggle_key_down(&mut self, vk: u32, mods: u32) {
        if self.capturing_toggle != Some(false) {
            return;
        }
        if matches!(vk, 0x10 | 0x11 | 0x12 | 0x5B | 0x5C | 0xA0..=0xA5) {
            return;
        }
        let raw_vk = vk & 0xFFFF;
        if self.cap_keys.is_empty() {
            self.cap_keys_mods = mods;
        } else {
            self.cap_keys_mods |= mods;
        }
        if !self.cap_keys.contains(&raw_vk) && self.cap_keys.len() < 4 {
            self.cap_keys.push(raw_vk);
            self.invalidate_main();
        }
    }

    fn on_toggle_key_up(&mut self, released_vk: u32) {
        if self.capturing_toggle != Some(false) {
            return;
        }
        let rel = released_vk & 0xFFFF;
        if rel == 0x2C && !self.cap_keys.contains(&0x2C) && self.cap_keys.len() < 4 {
            self.cap_keys.push(0x2C);
        }
        if self.cap_keys.is_empty() {
            return;
        }
        let still_held = self.cap_keys.iter().any(|&vk| {
            vk != rel
                && unsafe {
                    (windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(vk as i32)
                        as u16
                        & 0x8000)
                        != 0
                }
        });
        if still_held {
            return;
        }
        let final_keys: Vec<u32> = if self.cap_keys.len() == 1 {
            vec![(self.cap_keys_mods << 16) | self.cap_keys[0]]
        } else {
            self.cap_keys.clone()
        };
        self.bindings
            .set_key_chord(bindings::PadAction::ToggleOverlay, final_keys);
        self.bindings.save();
        self.stop_toggle_capture();
        self.overlay.invalidate();
    }

    fn on_toggle_raw_mask(&mut self, mask: u32) {
        if self.capturing_toggle != Some(true) {
            return;
        }
        if mask != 0 {
            self.cap_combo |= mask;
            self.invalidate_main();
            return;
        }
        if self.cap_combo != 0 {
            self.bindings.double_tap_down_toggle = false;
            self.bindings.set(bindings::PadAction::ToggleOverlay, self.cap_combo);
            self.bindings.save();
            self.stop_toggle_capture();
            self.overlay.invalidate();
        }
    }

    fn main_is_focused(&self) -> bool {
        !self.overlay.visible
            && self.capturing_toggle.is_none()
            && self.mapping.capturing.is_none()
            && unsafe {
                windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow() == self.main_hwnd
                    && (self.active_page != ActivePage::Games || GetFocus() != self.search_hwnd)
            }
    }

    fn remove_game_entry(
        &mut self,
        g: &GameEntry,
        installed: bool,
        delete_profile: bool,
    ) -> Option<String> {
        if installed && !uninstall(&g.install_path) {
            return Some(format!("Close {} first to uninstall.", g.name));
        }
        if delete_profile {
            delete_saved_profile(g);
        }
        if g.from_rhi {
            hide_game(g, installed);
        }
        remove_manual_game(g);
        if self.overlay.visible
            && self.overlay_from_manager
            && self.overlay.game.as_ref().is_some_and(|og| og == g)
        {
            self.close_overlay_and_restore();
        }
        diagnostics::record(
            "game",
            &format!(
                "removed_from_list name={} rhi={} profile_deleted={delete_profile}",
                g.name, g.from_rhi
            ),
        );
        self.reload_games();
        self.refresh_settings_ui();
        self.row_btn_focus = 0;
        self.hover_id = -1;
        if self.selected_by_mouse && self.last_mouse_pos.0 >= 0 {
            let _ = self.update_main_hover(self.last_mouse_pos.0, self.last_mouse_pos.1);
        }
        self.invalidate_main();
        None
    }

    fn restore_hidden_at(&mut self, vi: usize) -> Option<bool> {
        let &gi = self.hidden_rhi_indices.get(vi)?;
        let g = self.all_games.get(gi)?.clone();
        let was_installed = unhide_game(&g);
        if was_installed && self.exists_flags.get(gi).copied().unwrap_or(false) {
            remove_excluded(&g.exclusion_key());
            remove_excluded(&g.install_path);
            let cur = g.settings();
            let _ = install_auto(&g, &cur);
            if let Some(slot) = self.installed_flags.get_mut(gi) {
                *slot = find_installed_dll(&g.install_path).is_some();
            }
        }
        if let Some(slot) = self.hidden_flags.get_mut(gi) {
            *slot = false;
        }
        diagnostics::record("game", &format!("restored_from_hidden name={}", g.name));
        self.apply_search_filter();
        if self.hidden_rhi_indices.is_empty() {
            self.set_page(ActivePage::Games)
        } else {
            self.hover_id = -1;
            if self.last_mouse_pos.0 >= 0 {
                let _ = self.update_main_hover(self.last_mouse_pos.0, self.last_mouse_pos.1);
            }
            self.invalidate_main();
            None
        }
    }

    fn restore_all_hidden(&mut self) -> Option<bool> {
        let hidden_gis = self.hidden_rhi_indices.clone();
        let count = hidden_gis.len();
        let (_saved_count, was_inst_set) = restore_all_hidden_games();
        for gi in hidden_gis {
            if let Some(g) = self.all_games.get(gi).cloned() {
                if is_game_hidden(&was_inst_set, &g)
                    && self.exists_flags.get(gi).copied().unwrap_or(false)
                {
                    remove_excluded(&g.exclusion_key());
                    remove_excluded(&g.install_path);
                    let cur = g.settings();
                    let _ = install_auto(&g, &cur);
                    if let Some(slot) = self.installed_flags.get_mut(gi) {
                        *slot = find_installed_dll(&g.install_path).is_some();
                    }
                }
            }
        }
        self.hidden_flags.fill(false);
        diagnostics::record("settings", &format!("restored_hidden_games={count}"));
        self.apply_search_filter();
        self.set_page(ActivePage::Games)
    }

    fn toggle_install_for_index(&mut self, gi: usize) -> ToggleOutcome {
        let g = self.all_games[gi].clone();
        let installed = self.installed_flags[gi];
        let mut outcome = ToggleOutcome::None;
        if installed {
            if !uninstall(&g.install_path) {
                return ToggleOutcome::Error(format!("Close {} first to uninstall.", g.name));
            }
            add_excluded(&g.exclusion_key());
            if self.overlay.visible
                && self.overlay_from_manager
                && self.overlay.game.as_ref().is_some_and(|og| og == &g)
            {
                self.close_overlay_and_restore();
            }
            diagnostics::record("game", &format!("uninstalled name={}", g.name));
        } else {
            let is_ac = self.anticheat_flags.get(gi).copied().unwrap_or(false);
            if is_ac {
                return ToggleOutcome::ConfirmAc(g);
            }
            remove_excluded(&g.exclusion_key());
            remove_excluded(&g.install_path);
            let cur = g.settings();
            match install_auto(&g, &cur) {
                Ok(_) => {
                    diagnostics::record("game", &format!("installed name={}", g.name));
                }
                Err(e) => {
                    diagnostics::record("game", &format!("install_err name={} err={}", g.name, e));
                    outcome = ToggleOutcome::Error(e);
                }
            }
        }
        if let Some(slot) = self.installed_flags.get_mut(gi) {
            *slot = find_installed_dll(&g.install_path).is_some();
        }
        if let Some(slot) = self.exists_flags.get_mut(gi) {
            *slot = g.has_executable();
        }
        self.apply_search_filter();
        if self.selected_by_mouse && self.last_mouse_pos.0 >= 0 {
            let _ = self.update_main_hover(self.last_mouse_pos.0, self.last_mouse_pos.1);
        }
        self.invalidate_main();
        outcome
    }

    fn move_main_selection(&mut self, delta: i32) {
        let len = self.filtered_indices.len() as i32;
        if len <= 0 {
            self.selected_row = -1;
            self.row_btn_focus = 0;
            return;
        }
        self.row_btn_focus = 0;
        self.bottom_focus = 0;
        self.selected_by_mouse = false;
        self.hover_id = -1;
        self.selected_row = if self.selected_row < 0 {
            0
        } else {
            (self.selected_row + delta).rem_euclid(len)
        };
        let row_h = self.pi(48);
        let (_, _, _, list_h) = self.list_rect();
        let row_top = self.selected_row * row_h;
        let row_bot = row_top + row_h;
        if row_top < self.scroll_offset {
            self.scroll_offset = row_top;
        } else if row_bot > self.scroll_offset + list_h {
            self.scroll_offset = (row_bot - list_h).max(0);
        }
        let max_scroll = (self.content_height - list_h).max(0);
        self.scroll_offset = self.scroll_offset.clamp(0, max_scroll);
        self.invalidate_main();
    }

    fn update_controller_interval(&mut self) {
        let need_key_poll = !self.controller.use_os_toggle_hotkey
            && !self
                .bindings
                .get_key_chord_small(bindings::PadAction::ToggleOverlay)
                .is_empty();
        let need_pad_poll =
            self.bindings.toggle_overlay != 0 || self.bindings.double_tap_down_toggle;
        let want = if self.overlay.visible
            || self.controller.is_capturing
            || self.capturing_toggle.is_some()
            || self.release_ab_guard
            || self.main_is_focused()
        {
            20
        } else if !need_key_poll && !need_pad_poll {
            0
        } else {
            60
        };
        let want_hid = dialog::is_modal_open()
            || (want != 0
                && (self.overlay.visible
                    || self.controller.is_capturing
                    || self.capturing_toggle.is_some()
                    || self.release_ab_guard
                    || self.main_is_focused()
                    || need_pad_poll));
        self.controller.set_hid_active(want_hid);
        if want != self.ctrl_interval_ms {
            self.ctrl_interval_ms = want;
            unsafe {
                if want == 0 {
                    KillTimer(self.main_hwnd, TIMER_CONTROLLER);
                } else {
                    SetTimer(self.main_hwnd, TIMER_CONTROLLER, want, None);
                }
            }
        }
    }

    fn restore_game_focus(&self) {
        if !self.last_game_hwnd.is_null() {
            unsafe {
                SetForegroundWindow(self.last_game_hwnd);
            }
        }
    }

    fn close_overlay_and_restore(&mut self) {
        self.flush_pending_writes();
        if (self.controller.last_mask() & OVERLAY_MASK_BTNS) != 0 {
            self.release_ab_guard = true;
        }
        let from_mgr = self.overlay_from_manager;
        self.overlay_from_manager = false;
        let acts = self.overlay.hide_animated();
        self.handle_overlay_actions(acts);
        if from_mgr {
            self.overlay.focus_index = -1;
            self.invalidate_main();
        } else {
            self.restore_game_focus();
        }
        self.update_controller_interval();
    }

    fn open_overlay_for_game(&mut self, g: GameEntry) {
        let same_game = self
            .overlay
            .game
            .as_ref()
            .is_some_and(|cur| cur == &g);
        if self.overlay.is_open() && self.overlay_from_manager && same_game {
            self.close_overlay_and_restore();
            return;
        }
        self.flush_pending_cfg();
        let cfg = g.settings();
        if !same_game {
            self.overlay.clear_undo();
        }
        self.overlay.game = Some(g);
        self.overlay.settings = cfg;
        self.overlay.focus_index = -1;
        self.overlay.mouse_enabled = true;
        self.overlay_from_manager = true;
        self.overlay_session_game = None;
        self.overlay_session_pid = 0;
        let acts = self.overlay.show_animated();
        self.handle_overlay_actions(acts);
        diagnostics::record(
            "overlay",
            &format!(
                "open_mgr hdr={} nits={} scale={:.0}%",
                self.overlay.is_hdr(),
                self.overlay.hdr_nits.round() as i32,
                self.overlay.user_scale * 100.0
            ),
        );
        self.controller.is_on_slider = false;
        self.update_controller_interval();
        self.invalidate_main();
    }

    fn toggle_overlay(&mut self) {
        if self.overlay.is_open() {
            self.close_overlay_and_restore();
            return;
        }
        self.flush_pending_cfg();
        // Use cached RHI game list (kept fresh by background watcher) — zero disk scan spike on open!
        let active = find_active_game(&self.all_games).or_else(|| {
            let allow_rescan = self
                .last_overlay_miss_rescan
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(20));
            if !allow_rescan {
                return None;
            }
            self.last_overlay_miss_rescan = Some(Instant::now());
            let fresh = load_all_games();
            if fresh == self.all_games {
                return None;
            }
            self.all_games = fresh;
            self.rebuild_filter();
            find_active_game(&self.all_games)
        });
        let Some(active) = active else {
            return;
        };
        let mut fg_pid = 0u32;
        unsafe {
            let fg = windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow();
            if !fg.is_null()
                && fg != self.main_hwnd
                && fg != self.overlay.hwnd
            {
                windows_sys::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(fg, &mut fg_pid);
                if fg_pid != 0 && game_for_pid(&self.all_games, fg_pid).is_some_and(|g| g == &active) {
                    self.last_game_hwnd = fg;
                }
            }
        }
        let installed = find_installed_dll(&active.install_path).is_some();
        if !installed {
            return;
        }
        let cfg = active.settings();
        let session_key = active.install_path.to_lowercase();
        let is_new_session = self.overlay_from_manager
            || self.overlay_session_game.as_deref() != Some(session_key.as_str())
            || (fg_pid != 0 && self.overlay_session_pid != fg_pid);
        if is_new_session {
            self.overlay.clear_undo();
            self.overlay.focus_index = -1;
            self.overlay_session_game = Some(session_key);
            self.overlay_session_pid = fg_pid;
        }
        self.overlay.game = Some(active);
        self.overlay.settings = cfg;
        self.overlay.mouse_enabled = false;
        self.overlay_from_manager = false;
        let acts = self.overlay.show_animated();
        self.handle_overlay_actions(acts);
        diagnostics::record(
            "overlay",
            &format!(
                "open_game hdr={} nits={} scale={:.0}%",
                self.overlay.is_hdr(),
                self.overlay.hdr_nits.round() as i32,
                self.overlay.user_scale * 100.0
            ),
        );
        self.controller.is_on_slider = (0..4).contains(&self.overlay.focus_index);
    }

    fn paint_main(&self, target_dc: HDC) -> bool {
        let mut canvas_slot = self.cached_canvas.borrow_mut();
        let Some(c) = Canvas::ensure_cached(&mut canvas_slot, target_dc, self.width, self.height) else {
            return false;
        };
        c.clear(theme::SURFACE);

        let pad = self.p(24);

        // Shared caption buttons (−, □, ×) — native Windows 11 edge-to-edge style
        for (id, kind) in [(1, 0), (2, 1), (3, 2)] {
            let r = self.caption_rect(id);
            let hov = self.hover_id == id;
            if hov {
                c.fill_rect(
                    r,
                    if kind == 2 {
                        Rgb::rgb(232, 17, 35)
                    } else {
                        theme::HOVER
                    },
                );
            }
            let fg = if hov {
                Rgb::rgb(255, 255, 255)
            } else {
                theme::TEXT_DIM
            };
            let cx = r.x + r.w / 2.0;
            let cy = r.y + r.h / 2.0;
            let arm = 4.5 * self.scale;
            let lw = (1.15 * self.scale).max(1.0);
            match kind {
                0 => c.draw_line(cx - arm, cy, cx + arm, cy, fg, lw),
                1 if self.maximized => {
                    let s = arm * 1.65;
                    let off = 2.0 * self.scale;
                    c.draw_line(cx - arm + off, cy - arm, cx - arm + off + s, cy - arm, fg, lw);
                    c.draw_line(cx - arm + off + s, cy - arm, cx - arm + off + s, cy - arm + s, fg, lw);
                    c.draw_rect(RectF::new(cx - arm, cy - arm + off, s, s), fg, lw);
                }
                1 => c.draw_rect(RectF::new(cx - arm, cy - arm, arm * 2.0, arm * 2.0), fg, lw),
                _ => {
                    c.draw_line(cx - arm, cy - arm, cx + arm, cy + arm, fg, lw);
                    c.draw_line(cx + arm, cy - arm, cx - arm, cy + arm, fg, lw);
                }
            }
        }

        if self.active_page != ActivePage::Games {
            let br = self.back_btn_rect();
            let bhov = self.hover_id == 9;
            if bhov {
                c.fill_round_rect(br, self.p(6), theme::HOVER);
            }
            c.draw_icon(
                IconKind::Back,
                br.x + br.w * 0.5,
                br.y + br.h * 0.5,
                self.scale,
                if bhov { Rgb::rgb(255, 255, 255) } else { theme::TEXT_DIM },
            );
            let title_x = br.x + br.w + self.p(8);
            if self.active_page == ActivePage::Settings {
                c.draw_text(
                    "Settings",
                    RectF::new(title_x, self.p(12), self.p(120), self.p(32)),
                    13.25,
                    true,
                    theme::TEXT,
                    HAlign::Left,
                    false,
                );
                let title_w = c.measure_text_width("Settings", 13.25, true);
                let ver_badge = format!("v{APP_VERSION}");
                c.draw_text(
                    &ver_badge,
                    RectF::new(title_x + title_w + self.p(8), self.p(14), self.p(80), self.p(28)),
                    8.75,
                    false,
                    theme::TEXT_MUTE,
                    HAlign::Left,
                    false,
                );
                let v = self.settings_view();
                self.settings
                    .paint_body(c, self.width, self.height, self.scale, &v, &self.updater);
            } else if self.active_page == ActivePage::HiddenRhi {
                c.draw_text(
                    "Hidden RHI Games",
                    RectF::new(title_x, self.p(12), (self.width - self.pi(220)) as f32, self.p(32)),
                    13.25,
                    true,
                    theme::TEXT,
                    HAlign::Left,
                    false,
                );
                c.draw_text(
                    "Removed from your list and skipped by auto-install. RHI is untouched.",
                    RectF::new(
                        pad,
                        self.p(54),
                        (self.width as f32 - pad * 2.0).max(120.0),
                        self.p(22),
                    ),
                    8.25,
                    false,
                    theme::TEXT_DIM,
                    HAlign::Left,
                    true,
                );

                let total_rows = self.hidden_rhi_indices.len();
                let ra = self.restore_all_btn_rect();
                let count_txt = format!("Hidden games ({total_rows})");
                c.draw_text(
                    &count_txt,
                    RectF::new(pad, ra.y, (ra.x - pad - self.p(12)).max(self.p(80)), ra.h),
                    9.5,
                    true,
                    theme::TEXT,
                    HAlign::Left,
                    true,
                );
                let ra_hov = self.hover_id == 11;
                let ra_focused = self.hidden_bottom_focus;
                if total_rows > 0 {
                    c.draw_button(
                        ra,
                        self.p(6),
                        "Restore all",
                        IconKind::None,
                        if ra_hov {
                            theme::PRIMARY_BTN_HOVER_BG
                        } else if ra_focused {
                            theme::BTN_FOCUS_BG
                        } else {
                            theme::PRIMARY_BTN_BG
                        },
                        Some(if ra_focused {
                            theme::BTN_FOCUS_BORDER
                        } else if ra_hov {
                            theme::PRIMARY_BTN_HOVER_BORDER
                        } else {
                            theme::PRIMARY_BTN_BORDER
                        }),
                        if ra_hov || ra_focused {
                            theme::PRIMARY_BTN_HOVER_FG
                        } else {
                            theme::PRIMARY_BTN_FG
                        },
                        8.5,
                        true,
                        self.scale,
                    );
                }

                let (card_x, list_top, card_w, list_h) = self.hidden_list_rect();
                let card_rect = RectF::new(card_x as f32, list_top as f32, card_w as f32, list_h as f32);
                let card_r = self.p(8);
                c.fill_round_rect(card_rect, card_r, theme::SEARCH_BG);
                c.set_clip(
                    card_x as f32 + 1.0,
                    list_top as f32 + 1.0,
                    (card_w - 2).max(1) as f32,
                    (list_h - 2).max(1) as f32,
                );

                let row_h = self.hidden_row_h();
                let max_s = self.hidden_max_scroll();
                let gutter = if max_s > 0 { self.p(10) } else { 0.0 };
                let text_x = card_x as f32 + self.p(14);
                let first = (self.hidden_scroll_offset / row_h).max(0) as usize;
                let last = (((self.hidden_scroll_offset + list_h) / row_h) + 2).min(total_rows as i32) as usize;
                for vi in first..last {
                    let gi = self.hidden_rhi_indices[vi];
                    let g = &self.all_games[gi];
                    let y = list_top + (vi as i32) * row_h - self.hidden_scroll_offset;
                    let row_selected = !self.hidden_bottom_focus && self.hidden_selected_row == vi as i32;
                    if row_selected {
                        let rr = RectF::new(
                            card_x as f32 + self.p(4),
                            y as f32 + self.p(4),
                            (card_w as f32 - self.p(8) - gutter).max(self.p(60)),
                            (row_h - 1) as f32 - self.p(8),
                        );
                        c.fill_round_rect(rr, self.p(6), theme::ROW_FOCUS_BG);
                        c.draw_round_rect(rr, self.p(6), theme::ROW_FOCUS_BORDER, 1.25);
                        c.fill_rect(
                            RectF::new(
                                rr.x + self.p(4),
                                rr.y + self.p(8),
                                (3.0 * self.scale).max(2.5),
                                rr.h - self.p(16),
                            ),
                            theme::ROW_FOCUS_BAR,
                        );
                    }
                    let br = self.hidden_restore_btn_rect(vi);
                    let exists = self.exists_flags.get(gi).copied().unwrap_or(false);
                    let has_profile = self.hidden_has_profile.get(vi).copied().unwrap_or(false);
                    let pill_w = self.p(82);
                    let pill_h = self.p(18);
                    let pill_gap = self.p(8);
                    let max_name_w = if has_profile {
                        (br.x - text_x - self.p(12) - pill_w - pill_gap).max(self.p(80))
                    } else {
                        (br.x - text_x - self.p(12)).max(self.p(80))
                    };
                    c.draw_text(
                        &g.name,
                        RectF::new(text_x, y as f32 + self.p(11), max_name_w, self.p(20)),
                        9.5,
                        true,
                        if exists { theme::TEXT } else { theme::TEXT_DIM },
                        HAlign::Left,
                        true,
                    );
                    if has_profile {
                        let measured_w = c.measure_text_width(&g.name, 9.5, true).min(max_name_w);
                        let pill_r = RectF::new(
                            text_x + measured_w + pill_gap,
                            y as f32 + self.p(12),
                            pill_w,
                            pill_h,
                        );
                        c.fill_round_rect(pill_r, self.p(4), theme::ROW_FOCUS_BG);
                        c.draw_round_rect(pill_r, self.p(4), Rgb::rgb(36, 94, 158), 1.0);
                        c.draw_text(
                            "Saved profile",
                            pill_r,
                            7.4,
                            true,
                            Rgb::rgb(138, 198, 255),
                            HAlign::Center,
                            false,
                        );
                    }
                    let src = g.source.trim();
                    let meta = if !src.is_empty() && !g.install_path.is_empty() {
                        format!("{src}  ·  {}", g.install_path)
                    } else if !g.install_path.is_empty() {
                        g.install_path.clone()
                    } else if !src.is_empty() {
                        src.to_string()
                    } else {
                        "RHI library".to_string()
                    };
                    c.draw_text(
                        &meta,
                        RectF::new(
                            text_x,
                            y as f32 + self.p(33),
                            (br.x - text_x - self.p(12)).max(self.p(80)),
                            self.p(18),
                        ),
                        8.0,
                        false,
                        theme::TEXT_MUTE,
                        HAlign::Left,
                        true,
                    );
                    let hov = self.hover_id == 4000 + vi as i32;
                    c.draw_button(
                        br,
                        self.p(6),
                        "Restore",
                        IconKind::Undo,
                        if row_selected {
                            theme::BTN_FOCUS_BG
                        } else if hov {
                            theme::HOVER
                        } else {
                            theme::ELEVATED
                        },
                        Some(if row_selected {
                            theme::BTN_FOCUS_BORDER
                        } else {
                            theme::BORDER
                        }),
                        theme::TEXT,
                        8.5,
                        false,
                        self.scale,
                    );
                    if vi + 1 < total_rows {
                        let ly = (y + row_h - 1) as f32;
                        c.draw_line(
                            text_x,
                            ly,
                            card_x as f32 + card_w as f32 - self.p(14) - gutter,
                            ly,
                            theme::DIVIDER,
                            1.0,
                        );
                    }
                }
                if max_s > 0 {
                    let h_content = (total_rows as i32) * row_h;
                    let ratio = (list_h as f32 / h_content.max(1) as f32).clamp(0.08, 1.0);
                    let thumb_h = ((list_h - self.pi(8)) as f32 * ratio).max(self.p(28));
                    let thumb_y = (list_top + self.pi(4)) as f32
                        + ((list_h - self.pi(8)) as f32 - thumb_h)
                            * (self.hidden_scroll_offset as f32 / max_s as f32);
                    let bar_w = (4.0 * self.scale).max(4.0);
                    let bar_x = (card_x + card_w - self.pi(10)) as f32 + (self.p(10) - bar_w) * 0.5;
                    c.fill_round_rect(RectF::new(bar_x, thumb_y, bar_w, thumb_h), bar_w * 0.5, theme::SCROLL_THUMB);
                }
                c.reset_clip();
                c.draw_round_rect(card_rect, card_r, theme::BORDER, 1.0);
            } else {
                c.draw_text(
                    "Controller Mapping",
                    RectF::new(title_x, self.p(12), (self.width - self.pi(220)) as f32, self.p(32)),
                    13.25,
                    true,
                    theme::TEXT,
                    HAlign::Left,
                    false,
                );
                self.mapping
                    .paint_body(
                        c,
                        self.width,
                        self.height,
                        self.scale,
                        &self.bindings,
                        self.controller.active_style(),
                    );
            }
            unsafe {
                BitBlt(target_dc, 0, 0, self.width, self.height, c.mem_dc, 0, 0, SRCCOPY);
            }
            return true;
        }

        // Title bar (Games page)
        c.draw_logo(self.p(36), self.p(28), self.p(13));
        c.draw_text(
            "Anti-Deadzone Manager",
            RectF::new(self.p(58), self.p(12), (self.width - self.pi(200)) as f32, self.p(32)),
            13.75,
            true,
            theme::TEXT,
            HAlign::Left,
            false,
        );

        let ov_txt = "In-game overlay";
        let ov_w = c.measure_text_width(ov_txt, 8.75, false);
        let ov_x = self.width as f32 - pad - ov_w;

        let cap_key = self.capturing_toggle == Some(false);
        let cap_pad = self.capturing_toggle == Some(true);

        let key_txt = if cap_key {
            if !self.cap_keys.is_empty() {
                if self.cap_keys.len() == 1 && self.cap_keys_mods != 0 {
                    ControllerBindings::format_vk((self.cap_keys_mods << 16) | self.cap_keys[0])
                } else {
                    ControllerBindings::format_key_chord(&self.cap_keys)
                }
            } else {
                "Press key...".to_string()
            }
        } else {
            let k = self.bindings.format_toggle_key();
            if k == "Unbound" { "—".to_string() } else { k }
        };
        let pad_style = self.controller.active_style();
        let pad_txt = if cap_pad {
            if self.cap_combo != 0 {
                bindings::pad_mask::format_styled(self.cap_combo, pad_style)
            } else {
                "Hold btn...".to_string()
            }
        } else {
            let p = self.bindings.format_toggle_pad_styled(pad_style);
            if p == "Unbound" { "—".to_string() } else { p }
        };

        let show_pad =
            cap_pad || self.bindings.toggle_overlay != 0 || self.bindings.double_tap_down_toggle;
        let kh = self.p(26);
        let ky = self.p(54) + (self.p(28) - kh) / 2.0;
        let kw = (c.measure_text_width(&key_txt, 8.25, cap_key) + self.p(34)).max(self.p(44));
        let (pad_r, kx) = if show_pad {
            let pw = (c.measure_text_width(&pad_txt, 8.25, cap_pad) + self.p(34)).max(self.p(44));
            let px = ov_x - self.p(8) - pw;
            (Some(RectF::new(px, ky, pw, kh)), px - self.p(6) - kw)
        } else {
            (None, ov_x - self.p(8) - kw)
        };
        let key_r = RectF::new(kx, ky, kw, kh);

        self.shortcut_key_rect.set(key_r);
        self.shortcut_pad_rect
            .set(pad_r.unwrap_or_else(|| RectF::new(0.0, 0.0, 0.0, 0.0)));

        // RHI sync status indicator (strictly RHI only — hidden when RHI sync is off)
        if let Some((rhi_text, rhi_dot)) = self.rhi_status() {
            let st_hov = self.hover_id == 7;
            let st_max_w = (kx - (pad + self.p(18)) - self.p(10)).max(self.p(40));
            if self.rhi_connected {
                c.fill_ellipse(pad + self.p(5), self.p(54) + self.p(14), self.p(5), self.p(5), rhi_dot);
                c.draw_text(
                    rhi_text,
                    RectF::new(pad + self.p(18), self.p(54), st_max_w, self.p(28)),
                    9.0,
                    false,
                    if st_hov { theme::TEXT } else { theme::TEXT_DIM },
                    HAlign::Left,
                    true,
                );
                let hit_w = (c.measure_text_width(rhi_text, 9.0, false) + self.p(20))
                    .min(st_max_w + self.p(18));
                self.rhi_status_rect.set(RectF::new(pad, self.p(54), hit_w, self.p(28)));
            } else {
                let bw = (c.measure_text_width(rhi_text, 8.25, false) + self.p(30))
                    .min((kx - pad - self.p(10)).max(self.p(68)));
                let br = RectF::new(pad, ky, bw, kh);
                c.draw_button(
                    br,
                    self.p(5),
                    "",
                    IconKind::None,
                    if st_hov { theme::HOVER } else { theme::ELEVATED },
                    Some(if st_hov { theme::TEXT_MUTE } else { theme::BORDER }),
                    theme::TEXT,
                    8.25,
                    false,
                    self.scale,
                );
                let dot_r = 3.5 * self.scale;
                c.fill_ellipse(br.x + self.p(11), br.y + br.h * 0.5, dot_r, dot_r, rhi_dot);
                c.draw_text(
                    rhi_text,
                    RectF::new(br.x + self.p(20), br.y + 1.0, (br.w - self.p(26)).max(12.0), br.h - 2.0),
                    8.25,
                    false,
                    if st_hov { Rgb::rgb(255, 255, 255) } else { theme::TEXT },
                    HAlign::Left,
                    true,
                );
                self.rhi_status_rect.set(br);
            }
        } else {
            self.rhi_status_rect.set(RectF::new(0.0, 0.0, 0.0, 0.0));
        }

        c.draw_text(
            ov_txt,
            RectF::new(ov_x, self.p(54), ov_w + 4.0, self.p(28)),
            8.75,
            false,
            theme::TEXT_DIM,
            HAlign::Left,
            false,
        );
        let draw_shortcut_pill = |rect: RectF, txt: &str, icon: IconKind, is_cap: bool, is_hov: bool, unbound: bool| {
            c.draw_button(
                rect,
                self.p(5),
                txt,
                icon,
                if is_cap {
                    theme::ACCENT
                } else if is_hov {
                    theme::HOVER
                } else {
                    theme::ELEVATED
                },
                if is_cap {
                    None
                } else {
                    Some(if is_hov { theme::TEXT_MUTE } else { theme::BORDER })
                },
                if is_cap || is_hov {
                    Rgb::rgb(255, 255, 255)
                } else if unbound {
                    theme::TEXT_MUTE
                } else {
                    theme::TEXT
                },
                8.25,
                is_cap,
                self.scale,
            );
        };
        draw_shortcut_pill(
            key_r,
            &key_txt,
            IconKind::Keyboard,
            cap_key,
            self.hover_id == 8,
            !cap_key && key_txt == "—",
        );
        if let Some(pad_r) = pad_r {
            draw_shortcut_pill(
                pad_r,
                &pad_txt,
                IconKind::Gamepad,
                cap_pad,
                self.hover_id == 17,
                !cap_pad && pad_txt == "—",
            );
        }

        // Search box + Sort button + manual Add (+) button
        let sr = self.search_box_rect();
        let sin = RectF::new(sr.x + 1.0, sr.y + 1.0, sr.w - 2.0, sr.h - 2.0);
        c.fill_round_rect(sin, self.p(7), theme::SEARCH_BG);
        c.draw_round_rect(sin, self.p(7), theme::BORDER, 1.0);
        c.draw_icon(IconKind::Search, sr.x + self.p(19), sr.y + sr.h / 2.0, self.scale, theme::TEXT_DIM);

        let sb = self.sort_btn_rect();
        let sb_hov = self.hover_id == 16;
        c.draw_button(
            sb,
            self.p(7),
            "",
            IconKind::Sort,
            if sb_hov { theme::HOVER } else { theme::ELEVATED },
            Some(theme::BORDER),
            if sb_hov { Rgb::rgb(255, 255, 255) } else { theme::TEXT },
            9.0,
            false,
            self.scale,
        );

        let ab = self.add_btn_rect();
        let ab_hov = self.hover_id == 6;
        c.draw_button(
            ab,
            self.p(7),
            "",
            IconKind::Plus,
            if ab_hov { theme::HOVER } else { theme::ELEVATED },
            Some(theme::BORDER),
            if ab_hov { Rgb::rgb(255, 255, 255) } else { theme::TEXT },
            9.0,
            false,
            self.scale,
        );

        // Framed scrollable game list card (matches Settings / Hidden RHI / Controller Mapping)
        let (card_x, list_top, card_w, list_h) = self.list_rect();
        let card_rect = RectF::new(card_x as f32, list_top as f32, card_w as f32, list_h as f32);
        let card_r = self.p(8);
        c.fill_round_rect(card_rect, card_r, theme::SEARCH_BG);
        c.set_clip(
            card_x as f32 + 1.0,
            list_top as f32 + 1.0,
            (card_w - 2).max(1) as f32,
            (list_h - 2).max(1) as f32,
        );
        let row_h = self.pi(48);
        let total_rows = self.filtered_indices.len();
        let max_scroll = (self.content_height - list_h).max(0);
        let gutter = if max_scroll > 0 { self.p(12) } else { 0.0 };
        let text_x = card_x as f32 + self.p(14);
        if total_rows == 0 {
            c.draw_text(
                "No games found",
                card_rect,
                9.0,
                false,
                theme::TEXT_MUTE,
                HAlign::Center,
                false,
            );
        }
        let first = (self.scroll_offset / row_h).max(0) as usize;
        let last = (((self.scroll_offset + list_h) / row_h) + 2).min(total_rows as i32) as usize;

        for vi in first..last {
            let gi = self.filtered_indices[vi];
            let g = &self.all_games[gi];
            let installed = self.installed_flags[gi];
            let exists = self.exists_flags[gi];
            let y = list_top + (vi as i32) * row_h - self.scroll_offset;

            let row_ctrl_selected = !self.overlay.visible
                && self.bottom_focus == 0
                && !self.selected_by_mouse
                && self.selected_row == vi as i32;
            let row_clicked_active = self.overlay.is_open()
                && self.overlay_from_manager
                && self.overlay.game.as_ref().is_some_and(|og| og == g);
            let row_blue =
                row_ctrl_selected || row_clicked_active || self.multi_selected.contains(&gi);
            let row_mouse_hov = self.hover_id == 1000 + vi as i32
                || self.hover_id == 2000 + vi as i32
                || self.hover_id == 3000 + vi as i32;
            if row_blue || row_mouse_hov {
                let rr = RectF::new(
                    card_x as f32 + self.p(4),
                    y as f32 + self.p(3),
                    (card_w as f32 - self.p(8) - gutter).max(self.p(60)),
                    (row_h - 1) as f32 - self.p(6),
                );
                if row_blue {
                    c.fill_round_rect(rr, self.p(6), theme::ROW_FOCUS_BG);
                    c.draw_round_rect(rr, self.p(6), theme::ROW_FOCUS_BORDER, 1.25);
                    c.fill_rect(
                        RectF::new(
                            rr.x + self.p(4),
                            rr.y + self.p(7),
                            (3.0 * self.scale).max(2.5),
                            rr.h - self.p(14),
                        ),
                        theme::ROW_FOCUS_BAR,
                    );
                } else {
                    c.fill_round_rect(rr, self.p(6), Rgb::rgb(26, 30, 38));
                }
            }

            let br = self.row_btn_rect(vi);
            let rr_btn = self.row_remove_btn_rect(vi);
            let is_ac = exists && self.anticheat_flags.get(gi).copied().unwrap_or(false);
            let ac_w = self.p(82);
            let ac_h = self.p(20);
            let ac_gap = self.p(8);
            let right_anchor = if exists { br.x } else { rr_btn.x };
            let ac_space = if is_ac { ac_gap + ac_w } else { 0.0 };
            let max_name_w = (right_anchor - text_x - self.p(10) - ac_space).max(self.p(40));
            let name_h = (row_h - 1) as f32;
            c.draw_text(
                &g.name,
                RectF::new(text_x, y as f32, max_name_w, name_h),
                9.75,
                false,
                if exists {
                    theme::TEXT
                } else {
                    theme::TEXT_DIM
                },
                HAlign::Left,
                true,
            );
            if is_ac {
                let measured_name_w = c.measure_text_width(&g.name, 9.75, false).min(max_name_w);
                let bx = text_x + measured_name_w + ac_gap;
                let by = y as f32 + ((row_h - 1) as f32 - ac_h) * 0.5;
                let badge_r = RectF::new(bx, by, ac_w, ac_h);
                let bg = Rgb::rgb(42, 31, 14);
                let border = Rgb::rgb(122, 84, 24);
                let fg = Rgb::rgb(245, 183, 75);
                c.fill_round_rect(badge_r, self.p(5), bg);
                c.draw_round_rect(badge_r, self.p(5), border, 1.0);
                c.draw_icon(
                    IconKind::Warning,
                    bx + self.p(12),
                    by + ac_h * 0.5,
                    0.82 * self.scale,
                    fg,
                );
                c.draw_text(
                    "Anti-Cheat",
                    RectF::new(bx + self.p(21), by, ac_w - self.p(24), ac_h),
                    7.4,
                    true,
                    fg,
                    HAlign::Left,
                    false,
                );
            }

            if exists {
                let hov = self.hover_id == 1000 + vi as i32;
                let btn_focused = row_ctrl_selected && self.row_btn_focus == 1;
                let btn_bg = if btn_focused {
                    theme::BTN_FOCUS_BG
                } else if hov {
                    theme::HOVER
                } else {
                    theme::ELEVATED
                };
                let btn_bd = Some(if btn_focused {
                    theme::BTN_FOCUS_BORDER
                } else {
                    theme::BORDER
                });
                let btn_fg = if installed {
                    theme::REMOVE_TEXT
                } else {
                    theme::TEXT
                };
                c.draw_button(
                    br,
                    self.p(6),
                    if installed { "Uninstall" } else { "Install" },
                    if installed {
                        IconKind::Trash
                    } else {
                        IconKind::Download
                    },
                    btn_bg,
                    btn_bd,
                    btn_fg,
                    8.75,
                    false,
                    self.scale,
                );
            }

            let rem_hov = self.hover_id == 3000 + vi as i32;
            let rem_focused = row_ctrl_selected && self.row_btn_focus == 2;
            let rem_active = rem_hov || rem_focused;
            c.draw_button(
                rr_btn,
                self.p(6),
                "",
                IconKind::Close,
                if rem_active {
                    theme::REMOVE_BTN_HOVER_BG
                } else {
                    theme::ELEVATED
                },
                Some(if rem_active {
                    theme::REMOVE_BTN_HOVER_BORDER
                } else {
                    theme::BORDER
                }),
                if rem_active {
                    theme::REMOVE_BTN_HOVER_FG
                } else {
                    theme::TEXT_MUTE
                },
                8.75,
                false,
                self.scale,
            );

            if vi + 1 < total_rows {
                let ly = (y + row_h - 1) as f32;
                c.draw_line(
                    text_x,
                    ly,
                    card_x as f32 + card_w as f32 - self.p(14) - gutter,
                    ly,
                    theme::DIVIDER,
                    1.0,
                );
            }
        }

        // Thin custom dark scrollbar tucked inside the card
        if max_scroll > 0 {
            let tr = self.scroll_track_rect();
            let ratio = (list_h as f32 / self.content_height.max(1) as f32).clamp(0.08, 1.0);
            let thumb_h = (tr.h * ratio).max(self.p(28));
            let thumb_y = tr.y + (tr.h - thumb_h) * (self.scroll_offset as f32 / max_scroll as f32);
            let bar_w = (4.0 * self.scale).max(4.0);
            let bar_x = tr.x + (tr.w - bar_w) / 2.0;
            c.fill_round_rect(
                RectF::new(bar_x, thumb_y, bar_w, thumb_h),
                bar_w / 2.0,
                if self.dragging_scroll {
                    theme::SCROLL_THUMB_DRAG
                } else {
                    theme::SCROLL_THUMB
                },
            );
        }
        c.reset_clip();
        c.draw_round_rect(card_rect, card_r, theme::BORDER, 1.0);

        // Bottom bar (clean single row: Borderless hint on left, Hidden/Controller/Settings icons on right)

        // Bottom bar (switches cleanly to bulk actions when 2+ games are selected)
        if self.is_multi_select() {
            let (inst_r, uninst_r, rem_r, clr_r) = self.bulk_btn_rects();
            let left_edge = inst_r.or(uninst_r).unwrap_or(rem_r).x;
            let label = format!("{} selected", self.multi_selected.len());
            let label_w = (left_edge - pad - self.p(8)).max(self.p(40));
            c.draw_text(
                &label,
                RectF::new(pad, clr_r.y, label_w, clr_r.h),
                8.75,
                true,
                theme::TEXT,
                HAlign::Left,
                true,
            );
            if let Some(ir) = inst_r {
                let hov = self.hover_id == 15;
                c.draw_button(
                    ir,
                    self.p(6),
                    "Install",
                    IconKind::Download,
                    if hov { theme::HOVER } else { theme::ELEVATED },
                    Some(theme::BORDER),
                    theme::TEXT,
                    8.5,
                    false,
                    self.scale,
                );
            }
            if let Some(ur) = uninst_r {
                let hov = self.hover_id == 12;
                c.draw_button(
                    ur,
                    self.p(6),
                    "Uninstall",
                    IconKind::Trash,
                    if hov { theme::HOVER } else { theme::ELEVATED },
                    Some(theme::BORDER),
                    theme::REMOVE_TEXT,
                    8.5,
                    false,
                    self.scale,
                );
            }
            let rem_hov = self.hover_id == 13;
            c.draw_button(
                rem_r,
                self.p(6),
                "Remove",
                IconKind::Close,
                if rem_hov { theme::REMOVE_BTN_HOVER_BG } else { theme::ELEVATED },
                Some(if rem_hov { theme::REMOVE_BTN_HOVER_BORDER } else { theme::BORDER }),
                if rem_hov { theme::REMOVE_BTN_HOVER_FG } else { theme::TEXT },
                8.5,
                false,
                self.scale,
            );
            let clr_hov = self.hover_id == 14;
            c.draw_button(
                clr_r,
                self.p(6),
                "Clear",
                IconKind::None,
                if clr_hov { theme::HOVER } else { theme::ELEVATED },
                Some(theme::BORDER),
                if clr_hov { Rgb::rgb(255, 255, 255) } else { theme::TEXT_DIM },
                8.5,
                false,
                self.scale,
            );
        } else {
        let show_hidden = self.show_hidden_btn();
        let left_btn = if show_hidden {
            self.hidden_btn_rect()
        } else {
            self.controller_btn_rect()
        };
        let hint_w = (left_btn.x - pad - self.p(12)).max(self.p(80));
        c.draw_text(
            "Use Borderless for in-game overlay",
            RectF::new(pad, left_btn.y, hint_w, left_btn.h),
            8.0,
            false,
            theme::TEXT_MUTE,
            HAlign::Left,
            true,
        );

        if show_hidden {
            let hid_focused = !self.overlay.visible && self.bottom_focus == 3;
            c.draw_button(
                left_btn,
                self.p(7),
                "",
                IconKind::EyeOff,
                if hid_focused {
                    theme::BTN_FOCUS_BG
                } else if self.hover_id == 10 {
                    theme::HOVER
                } else {
                    theme::ELEVATED
                },
                Some(if hid_focused {
                    theme::BTN_FOCUS_BORDER
                } else {
                    theme::BORDER
                }),
                if self.hover_id == 10 || hid_focused {
                    Rgb::rgb(255, 255, 255)
                } else {
                    theme::TEXT
                },
                9.25,
                false,
                self.scale,
            );
        }

        let cr = self.controller_btn_rect();
        let ctrl_focused = !self.overlay.visible && self.bottom_focus == 1;
        c.draw_button(
            cr,
            self.p(7),
            "",
            IconKind::Gamepad,
            if ctrl_focused {
                theme::BTN_FOCUS_BG
            } else if self.hover_id == 5 {
                theme::HOVER
            } else {
                theme::ELEVATED
            },
            Some(if ctrl_focused {
                theme::BTN_FOCUS_BORDER
            } else {
                theme::BORDER
            }),
            if self.hover_id == 5 || ctrl_focused {
                Rgb::rgb(255, 255, 255)
            } else {
                theme::TEXT
            },
            9.25,
            false,
            self.scale,
        );

        let set_focused = !self.overlay.visible && self.bottom_focus == 2;
        let sr_btn = self.settings_btn_rect();
        c.draw_button(
            sr_btn,
            self.p(7),
            "",
            IconKind::Gear,
            if set_focused {
                theme::BTN_FOCUS_BG
            } else if self.hover_id == 4 {
                theme::HOVER
            } else {
                theme::ELEVATED
            },
            Some(if set_focused {
                theme::BTN_FOCUS_BORDER
            } else {
                theme::BORDER
            }),
            if self.hover_id == 4 || set_focused {
                Rgb::rgb(255, 255, 255)
            } else {
                theme::TEXT
            },
            9.25,
            false,
            self.scale,
        );
        if self.updater.available.is_some() {
            c.fill_ellipse(
                sr_btn.x + sr_btn.w - self.p(6),
                sr_btn.y + self.p(6),
                self.p(3),
                self.p(3),
                theme::ACCENT,
            );
        }
        }

        unsafe {
            BitBlt(target_dc, 0, 0, self.width, self.height, c.mem_dc, 0, 0, SRCCOPY);
        }
        true
    }

    fn show_tray_menu(main_hwnd: HWND) {
        let hotkey = APP
            .with(|cell| {
                cell.try_borrow()
                    .ok()
                    .and_then(|opt| {
                        opt.as_ref().map(|app| {
                            app.bindings.format_action_styled(
                                bindings::PadAction::ToggleOverlay,
                                app.controller.active_style(),
                            )
                        })
                    })
            })
            .unwrap_or_default();
        let toggle_label = if hotkey.is_empty() || hotkey == "Unbound" {
            "Toggle Overlay".to_string()
        } else {
            format!("Toggle Overlay ({})", hotkey)
        };
        let cmd = dialog::show_popup_menu(
            vec![
                dialog::MenuItem {
                    label: toggle_label,
                    id: MENU_TOGGLE,
                    checked: false,
                    danger_hover: false,
                },
                dialog::MenuItem {
                    label: "Settings...".to_string(),
                    id: MENU_SETTINGS,
                    checked: false,
                    danger_hover: false,
                },
                dialog::MenuItem {
                    label: "Controller Mapping...".to_string(),
                    id: MENU_MAP,
                    checked: false,
                    danger_hover: false,
                },
                dialog::MenuItem::separator(),
                dialog::MenuItem {
                    label: "Quit".to_string(),
                    id: MENU_QUIT,
                    checked: false,
                    danger_hover: false,
                },
            ],
            true,
        );
        if cmd != 0 {
            unsafe {
                PostMessageW(main_hwnd, WM_COMMAND, cmd, 0);
            }
        }
    }
}

unsafe extern "system" fn fg_event_proc(
    _hook: HWINEVENTHOOK,
    _event: u32,
    hwnd: HWND,
    _id_obj: i32,
    _id_child: i32,
    _thread: u32,
    _time: u32,
) {
    if hwnd.is_null() {
        return;
    }
    APP.with(|cell| {
        let Ok(mut opt) = cell.try_borrow_mut() else { return };
        let Some(app) = opt.as_mut() else { return };
        if hwnd == app.overlay.hwnd || hwnd == app.main_hwnd {
            app.update_controller_interval();
            return;
        }
        if !app.overlay.visible {
            app.update_controller_interval();
            return;
        }
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        let is_game = pid != 0 && game_for_pid(&app.all_games, pid).is_some();
        if !is_game {
            app.flush_pending_writes();
            let was_mgr = app.overlay_from_manager;
            if app.overlay_from_manager {
                app.overlay_from_manager = false;
                app.overlay.focus_index = -1;
            }
            let acts = app.overlay.hide_animated();
            app.handle_overlay_actions(acts);
            if was_mgr {
                app.invalidate_main();
            }
        } else {
            app.last_game_hwnd = hwnd;
        }
        app.update_controller_interval();
    });
}

static RHI_WATCHER_GEN: AtomicU64 = AtomicU64::new(0);
static RHI_STOP_LOCK: std::sync::Mutex<usize> = std::sync::Mutex::new(0);

fn signal_rhi_watcher_stop() {
    #[link(name = "kernel32")]
    extern "system" {
        fn SetEvent(h_event: *mut std::ffi::c_void) -> i32;
    }
    let guard = RHI_STOP_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let ev = *guard;
    if ev != 0 {
        unsafe {
            SetEvent(ev as *mut std::ffi::c_void);
        }
    }
}

fn apply_rhi_sync_toggle(hwnd: HWND, enable: bool) {
    set_rhi_sync_enabled(enable);
    if enable {
        spawn_rhi_watcher(hwnd);
    } else {
        RHI_WATCHER_GEN.fetch_add(1, Ordering::SeqCst);
        signal_rhi_watcher_stop();
    }
    let mut search_vis: Option<(HWND, bool)> = None;
    APP.with(|cell| {
        if let Ok(mut opt) = cell.try_borrow_mut() {
            if let Some(app) = opt.as_mut() {
                app.sync_gen = app.sync_gen.wrapping_add(1);
                app.rhi_connected = enable && is_rhi_connected();
                if (!enable || !app.rhi_connected) && app.sort_mode >= 4 {
                    app.sort_mode = 0;
                    set_sort_mode(0);
                    app.last_played_ts.clear();
                }
                app.pending_retries = 0;
                if !enable && app.hover_id == 7 {
                    app.hover_id = -1;
                }
                if !enable && app.active_page == ActivePage::HiddenRhi {
                    search_vis = app.set_page(ActivePage::Games).map(|vis| (app.search_hwnd, vis));
                }
                app.refresh_settings_ui();
                if enable {
                    app.apply_search_filter();
                    app.start_sync();
                } else {
                    app.sync_queued = false;
                    app.reload_games();
                    if app.overlay.visible
                        && app
                            .overlay
                            .game
                            .as_ref()
                            .is_some_and(|g| !app.all_games.contains(g))
                    {
                        app.close_overlay_and_restore();
                    }
                    let visible = unsafe {
                        windows_sys::Win32::UI::WindowsAndMessaging::IsWindowVisible(app.main_hwnd)
                            != 0
                    };
                    if !visible {
                        app.release_idle_memory();
                    }
                }
                app.invalidate_main();
            }
        }
    });
    if let Some((sh, vis)) = search_vis {
        unsafe {
            sync_search_visibility(hwnd, sh, vis);
        }
    }
}

fn spawn_rhi_watcher(main_hwnd: HWND) {
    let hwnd_val = main_hwnd as usize;
    let my_gen = RHI_WATCHER_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    signal_rhi_watcher_stop();
    std::thread::spawn(move || {
        #[link(name = "kernel32")]
        extern "system" {
            fn GetCurrentThread() -> isize;
            fn SetThreadPriority(h_thread: isize, n_priority: i32) -> i32;
            fn CreateEventW(
                attrs: *const std::ffi::c_void,
                manual_reset: i32,
                initial_state: i32,
                name: *const u16,
            ) -> *mut std::ffi::c_void;
            fn WaitForSingleObject(h: isize, ms: u32) -> u32;
            fn WaitForMultipleObjects(
                n_count: u32,
                handles: *const *mut std::ffi::c_void,
                wait_all: i32,
                ms: u32,
            ) -> u32;
            fn FindFirstChangeNotificationW(
                path: *const u16,
                watch_subtree: i32,
                filter: u32,
            ) -> *mut std::ffi::c_void;
            fn FindNextChangeNotification(h: *mut std::ffi::c_void) -> i32;
            fn FindCloseChangeNotification(h: *mut std::ffi::c_void) -> i32;
            fn CloseHandle(h: *mut std::ffi::c_void) -> i32;
        }
        const INVALID_HANDLE: *mut std::ffi::c_void = -1isize as *mut std::ffi::c_void;
        const WAIT_OBJECT_0: u32 = 0;
        const FILE_NOTIFY_CHANGE_FILE_NAME: u32 = 0x0000_0001;
        const FILE_NOTIFY_CHANGE_SIZE: u32 = 0x0000_0008;
        const FILE_NOTIFY_CHANGE_LAST_WRITE: u32 = 0x0000_0010;
        const NOTIFY_MASK: u32 =
            FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_SIZE | FILE_NOTIFY_CHANGE_LAST_WRITE;

        unsafe {
            SetThreadPriority(GetCurrentThread(), -15 /* THREAD_PRIORITY_IDLE */);
        }
        let stop_ev = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        if stop_ev.is_null() {
            return;
        }
        // Only register as the active stop handle if we are still the latest generation.
        {
            let mut stop_slot = RHI_STOP_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            if RHI_WATCHER_GEN.load(Ordering::Acquire) != my_gen {
                unsafe { CloseHandle(stop_ev); }
                return;
            }
            *stop_slot = stop_ev as usize;
        }
        struct StopGuard {
            ev: *mut std::ffi::c_void,
            notif: *mut std::ffi::c_void,
            close_fn: unsafe extern "system" fn(*mut std::ffi::c_void) -> i32,
            close_notif_fn: unsafe extern "system" fn(*mut std::ffi::c_void) -> i32,
        }
        impl Drop for StopGuard {
            fn drop(&mut self) {
                if !self.notif.is_null() && self.notif != (-1isize as *mut std::ffi::c_void) {
                    unsafe { (self.close_notif_fn)(self.notif); }
                }
                let mut stop_slot = RHI_STOP_LOCK.lock().unwrap_or_else(|e| e.into_inner());
                if *stop_slot == self.ev as usize {
                    *stop_slot = 0;
                }
                unsafe { (self.close_fn)(self.ev); }
            }
        }
        let mut guard = StopGuard {
            ev: stop_ev,
            notif: std::ptr::null_mut(),
            close_fn: CloseHandle,
            close_notif_fn: FindCloseChangeNotification,
        };
        let mut watched_dir: Option<std::path::PathBuf> = None;

        let fast_files = || {
            let library = core::rhi_library_path_fast();
            let dir = library
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| std::path::PathBuf::from("."));
            let current = dir.join("manifest-v2.json");
            let manifest = if current.is_file() { current } else { dir.join("manifest.json") };
            [library, dir.join("settings.json"), manifest]
        };
        let snapshot = |files: &[std::path::PathBuf; 3]| {
            [0, 1, 2].map(|i| {
                let m = std::fs::metadata(&files[i]).ok()?;
                Some((m.len(), m.modified().ok()?))
            })
        };
        let fg_pid = || -> u32 {
            unsafe {
                let fg = windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow();
                if fg.is_null() {
                    return 0;
                }
                let mut pid: u32 = 0;
                GetWindowThreadProcessId(fg, &mut pid);
                pid
            }
        };
        let mut path_gen = core::rhi_path_generation();
        let mut files = fast_files();
        let mut last_meta = snapshot(&files);
        let mut last_discover = Instant::now();
        if last_meta[0].is_none() && core::discover_running_rhi().is_some() {
            path_gen = core::rhi_path_generation();
            files = fast_files();
            last_meta = snapshot(&files);
        }
        let mut tracker = core::tracking::Tracker::new();
        let mut last_choices = core::overrides(&files[1]);
        let mut last_fg = fg_pid();
        let mut poll_burst: u8 = if tracker.is_empty() { 0 } else { 4 };
        loop {
            if !core::is_rhi_sync_enabled() || RHI_WATCHER_GEN.load(Ordering::Relaxed) != my_gen {
                return;
            }
            if tracker.is_empty() && last_meta[0].is_some() {
                // Event-driven idle wait via FindFirstChangeNotificationW: 0 wakeups & 0 disk checks until RHI writes.
                let cur_dir = files[0].parent().map(Path::to_path_buf);
                if cur_dir != watched_dir || guard.notif.is_null() || guard.notif == INVALID_HANDLE {
                    if !guard.notif.is_null() && guard.notif != INVALID_HANDLE {
                        unsafe { FindCloseChangeNotification(guard.notif); }
                        guard.notif = std::ptr::null_mut();
                    }
                    watched_dir = cur_dir.clone();
                    if let Some(d) = cur_dir.as_ref().filter(|p| p.is_dir()) {
                        let wdir = core::to_wide(&d.to_string_lossy());
                        guard.notif = unsafe {
                            FindFirstChangeNotificationW(wdir.as_ptr(), 0, NOTIFY_MASK)
                        };
                    }
                }
                if !guard.notif.is_null() && guard.notif != INVALID_HANDLE {
                    let wait_handles = [guard.notif, stop_ev];
                    let res = unsafe {
                        WaitForMultipleObjects(2, wait_handles.as_ptr(), 0, u32::MAX)
                    };
                    if res != WAIT_OBJECT_0 {
                        return;
                    }
                    let _ = unsafe { FindNextChangeNotification(guard.notif) };
                    // Brief coalesce delay so back-to-back file writes trigger a single diff check.
                    if unsafe { WaitForSingleObject(stop_ev as isize, 50) } == WAIT_OBJECT_0 {
                        return;
                    }
                } else if unsafe { WaitForSingleObject(stop_ev as isize, 5000) } == WAIT_OBJECT_0 {
                    return;
                }
            } else {
                let sleep_ms = if poll_burst > 0 {
                    1000
                } else if !tracker.is_empty() {
                    2000
                } else {
                    5000
                };
                if unsafe { WaitForSingleObject(stop_ev as isize, sleep_ms) } == WAIT_OBJECT_0 {
                    return;
                }
            }
            if !core::is_rhi_sync_enabled() || RHI_WATCHER_GEN.load(Ordering::Relaxed) != my_gen {
                return;
            }
            let cur_fg = fg_pid();
            if cur_fg != last_fg {
                last_fg = cur_fg;
                if !tracker.is_empty() {
                    poll_burst = 6;
                }
                if last_meta[0].is_none() && last_discover.elapsed() >= Duration::from_secs(30) {
                    last_discover = Instant::now();
                    if core::discover_running_rhi().is_some() {
                        path_gen = core::rhi_path_generation();
                        files = fast_files();
                    }
                }
            }
            if poll_burst > 0 {
                poll_burst -= 1;
                if !tracker.is_empty() && tracker.poll() {
                    unsafe { PostMessageW(hwnd_val as HWND, WM_APP_RHI_CHANGED, 0, 0); }
                }
            }
            let cur_gen = core::rhi_path_generation();
            if cur_gen != path_gen || (last_meta[0].is_some() && last_meta[2].is_none()) {
                path_gen = cur_gen;
                files = fast_files();
            }
            let cur = snapshot(&files);
            if cur != last_meta {
                // RHI saves other preferences and launch history here too.
                let mut refresh = cur[0] != last_meta[0] || cur[2] != last_meta[2];
                if cur[1] != last_meta[1] {
                    let choices = core::overrides(&files[1]);
                    refresh |= choices != last_choices;
                    last_choices = choices;
                }
                last_meta = cur;
                if !refresh { continue; }
                tracker.refresh();
                poll_burst = if tracker.is_empty() { 0 } else { 6 };
                unsafe {
                    PostMessageW(hwnd_val as HWND, WM_APP_RHI_CHANGED, 0, 0);
                }
            }
        }
    });
}

unsafe extern "system" fn search_edit_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == 0x0014 /* WM_ERASEBKGND */ {
        return 1;
    }
    if msg == WM_CHAR && wparam == 1 {
        return 0; // Suppress Ctrl+A beep
    }
    if msg == WM_KEYDOWN {
        if wparam == 0x41 && (GetKeyState(0x11) as u16 & 0x8000) != 0 {
            SendMessageW(hwnd, 0x00B1 /* EM_SETSEL */, 0, -1isize);
            return 0;
        }
        if wparam == VK_ESCAPE as usize {
            let mut closed = false;
            APP.with(|cell| {
                if let Ok(mut opt) = cell.try_borrow_mut() {
                    if let Some(app) = opt.as_mut() {
                        if app.overlay.visible && app.overlay_from_manager {
                            app.close_overlay_and_restore();
                            closed = true;
                        }
                    }
                }
            });
            if closed {
                return 0;
            }
        }
    }
    let orig = ORIG_SEARCH_PROC.with(|c| *c.borrow());
    let res = if let Some(f) = orig {
        CallWindowProcW(Some(f), hwnd, msg, wparam, lparam)
    } else {
        DefWindowProcW(hwnd, msg, wparam, lparam)
    };
    if msg == WM_PAINT {
        let len = windows_sys::Win32::UI::WindowsAndMessaging::GetWindowTextLengthW(hwnd);
        if len == 0 {
            let focused = GetFocus() == hwnd;
            if focused {
                HideCaret(hwnd);
            }
            let hdc = windows_sys::Win32::Graphics::Gdi::GetDC(hwnd);
            if !hdc.is_null() {
                let mut rc = RECT { left: 0, top: 0, right: 0, bottom: 0 };
                GetClientRect(hwnd, &mut rc);
                if let Some(c) = Canvas::new(hdc, rc.right - rc.left, rc.bottom - rc.top) {
                    c.clear(theme::SEARCH_BG);
                    c.draw_text(
                        "Search games",
                        RectF::new(0.0, 0.0, (rc.right - rc.left) as f32, (rc.bottom - rc.top) as f32),
                        9.5,
                        false,
                        theme::TEXT_MUTE,
                        HAlign::Left,
                        false,
                    );
                    BitBlt(hdc, 0, 0, rc.right - rc.left, rc.bottom - rc.top, c.mem_dc, 0, 0, SRCCOPY);
                }
                windows_sys::Win32::Graphics::Gdi::ReleaseDC(hwnd, hdc);
            }
            if focused {
                ShowCaret(hwnd);
            }
        }
    }
    res
}

unsafe extern "system" fn inline_edit_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_CHAR && wparam == 1 {
        return 0;
    }
    if msg == WM_KEYDOWN {
        if wparam == 0x41 && (GetKeyState(0x11) as u16 & 0x8000) != 0 {
            SendMessageW(hwnd, 0x00B1 /* EM_SETSEL */, 0, -1isize);
            return 0;
        }
        if wparam == VK_RETURN as usize {
            APP.with(|cell| {
                if let Ok(mut opt) = cell.try_borrow_mut() {
                    if let Some(app) = opt.as_mut() {
                        let act = app.overlay.commit_inline_edit();
                        app.handle_overlay_actions(vec![act]);
                        app.flush_pending_cfg();
                    }
                }
            });
            return 0;
        }
        if wparam == VK_ESCAPE as usize {
            APP.with(|cell| {
                if let Ok(mut opt) = cell.try_borrow_mut() {
                    if let Some(app) = opt.as_mut() {
                        app.overlay.hide_inline_edit();
                    }
                }
            });
            return 0;
        }
    } else if msg == WM_KILLFOCUS {
        APP.with(|cell| {
            if let Ok(mut opt) = cell.try_borrow_mut() {
                if let Some(app) = opt.as_mut() {
                    let act = app.overlay.commit_inline_edit();
                    app.handle_overlay_actions(vec![act]);
                    app.flush_pending_cfg();
                }
            }
        });
    }
    let orig = ORIG_EDIT_PROC.with(|c| *c.borrow());
    if let Some(f) = orig {
        CallWindowProcW(Some(f), hwnd, msg, wparam, lparam)
    } else {
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

fn confirm_disable_startup(hwnd: HWND) -> bool {
    let body = if is_rhi_sync_enabled() && is_rhi_auto_install_enabled() {
        "After restarting Windows, the in-game overlay and automatic installs for new RHI games won't work until you open Anti-Deadzone Manager manually.\n\nAlready-installed games will keep their anti-deadzone settings."
    } else {
        "After restarting Windows, the in-game overlay won't work until you open Anti-Deadzone Manager manually.\n\nAlready-installed games will keep their anti-deadzone settings."
    };
    dialog::show_dialog(
        hwnd,
        "Turn off Launch on startup?",
        body,
        dialog::DialogIcon::Warning,
        vec![
            dialog::DialogButton { label: "Turn Off", value: 1, primary: false, danger_hover: true },
            dialog::DialogButton { label: "Keep On", value: 0, primary: true, danger_hover: false },
        ],
        0,
    ) == 1
}

unsafe fn set_dwm_cloak(hwnd: HWND, cloak: bool) -> bool {
    let val: i32 = if cloak { 1 } else { 0 };
    DwmSetWindowAttribute(
        hwnd,
        DWMWA_CLOAK,
        &val as *const _ as *const _,
        std::mem::size_of::<i32>() as u32,
    ) == 0
}

unsafe fn fill_surface_fallback(hwnd: HWND, hdc: HDC) {
    let mut rc = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    GetClientRect(hwnd, &mut rc);
    let br = CreateSolidBrush(theme::SURFACE.to_colorref());
    if !br.is_null() {
        FillRect(hdc, &rc, br);
        DeleteObject(br);
    }
}

unsafe fn reveal_main_window(hwnd: HWND) {
    let t0 = Instant::now();
    let was_hidden = IsWindowVisible(hwnd) == 0;
    let was_iconic = IsIconic(hwnd) != 0;
    if was_hidden {
        let cloaked = set_dwm_cloak(hwnd, true);
        ShowWindow(hwnd, if was_iconic { SW_RESTORE } else { SW_SHOW });
        RedrawWindow(
            hwnd,
            std::ptr::null(),
            std::ptr::null_mut(),
            RDW_INVALIDATE | RDW_UPDATENOW | RDW_ALLCHILDREN,
        );
        GdiFlush();
        if cloaked {
            let _ = DwmFlush();
            set_dwm_cloak(hwnd, false);
        }
    } else if was_iconic {
        ShowWindow(hwnd, SW_RESTORE);
        RedrawWindow(
            hwnd,
            std::ptr::null(),
            std::ptr::null_mut(),
            RDW_INVALIDATE | RDW_UPDATENOW | RDW_ALLCHILDREN,
        );
    }
    SetForegroundWindow(hwnd);
    let elapsed_ms = t0.elapsed().as_millis();
    if elapsed_ms >= 250 {
        diagnostics::record("ui", &format!("slow_show ms={elapsed_ms} hidden={was_hidden}"));
    }
}

unsafe fn sync_search_visibility(main_hwnd: HWND, search_hwnd: HWND, visible: bool) {
    if search_hwnd.is_null() {
        return;
    }
    if !visible && GetFocus() == search_hwnd {
        SetFocus(main_hwnd);
    }
    ShowWindow(search_hwnd, if visible { SW_SHOW } else { SW_HIDE });
}

unsafe fn show_main_window(hwnd: HWND) {
    let mut kill_tray_retry = false;
    APP.with(|cell| {
        if let Ok(mut opt) = cell.try_borrow_mut() {
            if let Some(app) = opt.as_mut() {
                if !app.tray_added {
                    app.readd_tray_icon();
                    if app.tray_added {
                        app.tray_retry_left = 0;
                        kill_tray_retry = true;
                        diagnostics::record("tray", "added_on_show");
                    }
                }
            }
        }
    });
    if kill_tray_retry {
        KillTimer(hwnd, TIMER_TRAY_RETRY);
    }
    reveal_main_window(hwnd);
    APP.with(|cell| {
        if let Ok(mut opt) = cell.try_borrow_mut() {
            if let Some(app) = opt.as_mut() {
                if app.all_games.is_empty() {
                    app.start_sync();
                } else if app.sort_mode >= 4 {
                    let fresh = load_play_timestamps_for(&app.all_games);
                    if fresh != app.last_played_ts {
                        app.last_played_ts = fresh;
                        app.apply_search_filter();
                        app.invalidate_main();
                    }
                }
                app.maybe_auto_check_updates();
            }
        }
    });
}

fn confirm_and_remove_from_list(hwnd: HWND, g: GameEntry, installed: bool) {
    let had_profile = has_saved_profile(&g);
    let mode = profile_on_remove_mode();
    let delete_profile = if !had_profile || mode == 1 {
        false
    } else if mode == 2 {
        true
    } else {
        let (ans, remember) = dialog::show_dialog_with_checkbox(
            hwnd,
            "Remove Game from List",
            &format!(
                "Remove \"{}\" from the list?\n\nYou also have a saved anti-deadzone profile for this game.",
                g.name
            ),
            dialog::DialogIcon::Logo,
            vec![
                dialog::DialogButton {
                    label: "Delete profile",
                    value: 2,
                    primary: false,
                    danger_hover: true,
                },
                dialog::DialogButton {
                    label: "Cancel",
                    value: 0,
                    primary: false,
                    danger_hover: false,
                },
                dialog::DialogButton {
                    label: "Keep profile",
                    value: 1,
                    primary: true,
                    danger_hover: false,
                },
            ],
            0,
            Some("Remember my choice"),
        );
        if ans == 0 {
            return;
        }
        let del = ans == 2;
        if remember {
            set_profile_on_remove_mode(if del { 2 } else { 1 });
            APP.with(|cell| {
                if let Ok(mut opt) = cell.try_borrow_mut() {
                    if let Some(app) = opt.as_mut() {
                        app.refresh_settings_ui();
                    }
                }
            });
        }
        del
    };
    let err = APP.with(|cell| {
        if let Ok(mut opt) = cell.try_borrow_mut() {
            if let Some(app) = opt.as_mut() {
                return app.remove_game_entry(&g, installed, delete_profile);
            }
        }
        None
    });
    if let Some(msg) = err {
        show_notice(hwnd, "Cannot Uninstall", &msg);
    }
}

fn confirm_and_bulk_remove_from_list(hwnd: HWND, items: Vec<(GameEntry, bool)>) {
    if items.is_empty() {
        return;
    }
    let profiles_count = items.iter().filter(|(g, _)| has_saved_profile(g)).count();
    let mode = profile_on_remove_mode();
    let delete_profile = if profiles_count == 0 || mode == 1 {
        false
    } else if mode == 2 {
        true
    } else {
        let body = format!(
            "Remove {} selected games from the list?\n\n{} of them have saved anti-deadzone profiles.",
            items.len(),
            profiles_count
        );
        let (ans, remember) = dialog::show_dialog_with_checkbox(
            hwnd,
            "Remove Selected Games",
            &body,
            dialog::DialogIcon::Logo,
            vec![
                dialog::DialogButton {
                    label: "Delete profiles",
                    value: 2,
                    primary: false,
                    danger_hover: true,
                },
                dialog::DialogButton {
                    label: "Cancel",
                    value: 0,
                    primary: false,
                    danger_hover: false,
                },
                dialog::DialogButton {
                    label: "Keep profiles",
                    value: 1,
                    primary: true,
                    danger_hover: false,
                },
            ],
            0,
            Some("Remember my choice"),
        );
        if ans == 0 {
            return;
        }
        let del = ans == 2;
        if remember {
            set_profile_on_remove_mode(if del { 2 } else { 1 });
            APP.with(|cell| {
                if let Ok(mut opt) = cell.try_borrow_mut() {
                    if let Some(app) = opt.as_mut() {
                        app.refresh_settings_ui();
                    }
                }
            });
        }
        del
    };
    let err = APP.with(|cell| {
        if let Ok(mut opt) = cell.try_borrow_mut() {
            if let Some(app) = opt.as_mut() {
                return app.bulk_remove_entries(&items, delete_profile);
            }
        }
        None
    });
    if let Some(msg) = err {
        show_notice(hwnd, "Cannot Remove", &msg);
    }
}

fn confirm_and_install_ac(hwnd: HWND, g: GameEntry) {
    let ans = dialog::show_dialog(
        hwnd,
        "Anti-Cheat Warning",
        &format!(
            "{} uses anti-cheat.\n\nInstalling a proxy DLL may block the game from launching or risk a ban.",
            g.name
        ),
        dialog::DialogIcon::Warning,
        vec![
            dialog::DialogButton { label: "Install Anyway", value: 1, primary: false, danger_hover: true },
            dialog::DialogButton { label: "Cancel", value: 0, primary: false, danger_hover: false },
        ],
        0,
    );
    if ans != 1 {
        return;
    }
    remove_excluded(&g.exclusion_key());
    remove_excluded(&g.install_path);
    let cur = g.settings();
    let err = APP.with(|cell| {
        if let Ok(mut opt) = cell.try_borrow_mut() {
            if let Some(app) = opt.as_mut() {
                let res = install_auto(&g, &cur).err();
                if let Some(idx) = app.all_games.iter().position(|x| x == &g) {
                    if let Some(slot) = app.installed_flags.get_mut(idx) {
                        *slot = find_installed_dll(&g.install_path).is_some();
                    }
                    app.apply_search_filter();
                } else {
                    app.rebuild_filter();
                }
                app.invalidate_main();
                return res;
            }
        }
        None
    });
    if let Some(msg) = err {
        show_notice(hwnd, "Install Failed", &msg);
    }
}

unsafe extern "system" fn main_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let tb_msg = TASKBAR_CREATED_MSG.load(Ordering::Relaxed);
    if tb_msg != 0 && msg == tb_msg {
        let mut retry_action = 0i8; // -1 kill, 1 arm
        APP.with(|cell| {
            if let Ok(mut opt) = cell.try_borrow_mut() {
                if let Some(app) = opt.as_mut() {
                    app.readd_tray_icon();
                    if app.tray_added {
                        app.tray_retry_left = 0;
                        retry_action = -1;
                        diagnostics::record("tray", "readded_taskbar_created");
                    } else {
                        app.tray_retry_left = 10;
                        retry_action = 1;
                    }
                }
            }
        });
        if retry_action < 0 {
            KillTimer(hwnd, TIMER_TRAY_RETRY);
        } else if retry_action > 0 {
            SetTimer(hwnd, TIMER_TRAY_RETRY, 1500, None);
        }
        return 0;
    }
    match msg {
        0x0014 /* WM_ERASEBKGND */ => return 1,
        0x0083 /* WM_NCCALCSIZE */ => {
            if wparam != 0 && lparam != 0 {
                if windows_sys::Win32::UI::WindowsAndMessaging::IsZoomed(hwnd) != 0 {
                    let rc = lparam as *mut RECT;
                    let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
                    let mut mi: MONITORINFO = std::mem::zeroed();
                    mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
                    if GetMonitorInfoW(mon, &mut mi) != 0 {
                        *rc = mi.rcWork;
                    }
                }
                return 0;
            }
        }
        0x0024 /* WM_GETMINMAXINFO */ => {
            let scale = APP.with(|cell| cell.try_borrow().ok().and_then(|o| o.as_ref().map(|a| a.scale)).unwrap_or(1.0));
            let mmi = lparam as *mut [POINT; 5];
            if !mmi.is_null() {
                (*mmi)[3].x = pi(scale, 440); // ptMinTrackSize.x
                (*mmi)[3].y = pi(scale, 380); // ptMinTrackSize.y
            }
            return 0;
        }
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut painted = false;
            APP.with(|cell| {
                if let Ok(opt) = cell.try_borrow() {
                    if let Some(app) = opt.as_ref() {
                        painted = app.paint_main(hdc);
                    }
                }
            });
            if !painted {
                fill_surface_fallback(hwnd, hdc);
            }
            EndPaint(hwnd, &ps);
            if !painted {
                InvalidateRect(hwnd, std::ptr::null(), 0);
            }
            return 0;
        }
        WM_SIZE => {
            let mut changed = false;
            let mut search_pos = None;
            APP.with(|cell| {
                if let Ok(mut opt) = cell.try_borrow_mut() {
                    if let Some(app) = opt.as_mut() {
                        if wparam != 1 /* SIZE_MINIMIZED */ {
                            app.maximized = wparam == 2 /* SIZE_MAXIMIZED */
                                || windows_sys::Win32::UI::WindowsAndMessaging::IsZoomed(hwnd) != 0;
                        }
                        let mut rc = RECT { left: 0, top: 0, right: 0, bottom: 0 };
                        GetClientRect(hwnd, &mut rc);
                        let nw = rc.right - rc.left;
                        let nh = rc.bottom - rc.top;
                        if nw > 0 && nh > 0 {
                            app.width = nw;
                            app.height = nh;
                            search_pos = app.search_pos_args();
                            let (_, _, _, list_h) = app.list_rect();
                            let max_scroll = (app.content_height - list_h).max(0);
                            app.scroll_offset = app.scroll_offset.clamp(0, max_scroll);
                            app.hidden_scroll_offset = app.hidden_scroll_offset.clamp(0, app.hidden_max_scroll());
                            let v = app.settings_view();
                            app.settings.clamp_scroll(nh, app.scale, &v, &app.updater);
                            app.mapping.clamp_scroll(nh, app.scale);
                            changed = true;
                        }
                    }
                }
            });
            if changed {
                apply_search_pos(search_pos);
                InvalidateRect(hwnd, std::ptr::null(), 0);
                UpdateWindow(hwnd);
            }
            return 0;
        }
        WM_NCHITTEST => {
            let res = APP.with(|cell| {
                let opt = cell.try_borrow().ok()?;
                let app = opt.as_ref()?;
                let mut pt = POINT {
                    x: loword(lparam),
                    y: hiword(lparam),
                };
                ScreenToClient(hwnd, &mut pt);
                if hit(app.caption_rect(1), pt.x, pt.y)
                    || hit(app.caption_rect(2), pt.x, pt.y)
                    || hit(app.caption_rect(3), pt.x, pt.y)
                {
                    return Some(1 as LRESULT); // HTCLIENT
                }
                let zoomed = windows_sys::Win32::UI::WindowsAndMessaging::IsZoomed(hwnd) != 0;
                if !zoomed {
                    let g = app.pi(6);
                    let l = pt.x <= g;
                    let r = pt.x >= app.width - g;
                    let t = pt.y <= g;
                    let b = pt.y >= app.height - g;
                    if t && l { return Some(13 as LRESULT); } // HTTOPLEFT
                    if t && r { return Some(14 as LRESULT); } // HTTOPRIGHT
                    if b && l { return Some(HTBOTTOMLEFT as LRESULT); }
                    if b && r { return Some(HTBOTTOMRIGHT as LRESULT); }
                    if t { return Some(12 as LRESULT); } // HTTOP
                    if b { return Some(HTBOTTOM as LRESULT); }
                    if l { return Some(HTLEFT as LRESULT); }
                    if r { return Some(HTRIGHT as LRESULT); }
                }
                if pt.y >= 0
                    && pt.y < app.pi(54)
                    && (app.active_page == ActivePage::Games || !hit(app.back_btn_rect(), pt.x, pt.y))
                {
                    return Some(2 as LRESULT); // HTCAPTION (native drag, drag-from-max, Aero Snap)
                }
                Some(1 as LRESULT) // HTCLIENT
            });
            if let Some(r) = res {
                return r;
            }
        }
        0x00A1 /* WM_NCLBUTTONDOWN */ => {
            if wparam == 2 /* HTCAPTION */ {
                APP.with(|cell| {
                    if let Ok(mut opt) = cell.try_borrow_mut() {
                        if let Some(app) = opt.as_mut() {
                            app.stop_toggle_capture();
                            if app.overlay.visible && app.overlay_from_manager {
                                app.close_overlay_and_restore();
                            }
                        }
                    }
                });
            }
        }
        WM_CTLCOLOREDIT => {
            let br = APP.with(|cell| {
                let opt = cell.try_borrow().ok()?;
                let app = opt.as_ref()?;
                let hdc = wparam as HDC;
                SetTextColor(hdc, theme::TEXT.to_colorref());
                SetBkColor(hdc, theme::SEARCH_BG.to_colorref());
                Some(app.search_brush as LRESULT)
            });
            if let Some(b) = br {
                return b;
            }
        }
        WM_COMMAND => {
            let id = (wparam & 0xFFFF) as isize;
            let code = (wparam >> 16) as u32;
            if id == SEARCH_CTRL_ID && code == 0x0100 /* EN_SETFOCUS */ {
                APP.with(|cell| {
                    if let Ok(mut opt) = cell.try_borrow_mut() {
                        if let Some(app) = opt.as_mut() {
                            app.stop_toggle_capture();
                        }
                    }
                });
                return 0;
            }
            if id == SEARCH_CTRL_ID && code == 0x0300 /* EN_CHANGE */ {
                APP.with(|cell| {
                    if let Ok(mut opt) = cell.try_borrow_mut() {
                        if let Some(app) = opt.as_mut() {
                            let mut buf = [0u16; 256];
                            let len = GetWindowTextW(app.search_hwnd, buf.as_mut_ptr(), 256);
                            app.search_text = String::from_utf16_lossy(&buf[..len.max(0) as usize]);
                            app.scroll_offset = 0;
                            app.selected_row = -1;
                            app.row_btn_focus = 0;
                            app.selected_by_mouse = false;
                            app.clear_drag_select();
                            app.clear_multi_select();
                            app.apply_search_filter();
                            app.invalidate_main();
                        }
                    }
                });
                return 0;
            }
            match wparam & 0xFFFF {
                MENU_TOGGLE => {
                    let mut ov_hwnd = std::ptr::null_mut();
                    APP.with(|cell| {
                        if let Ok(mut opt) = cell.try_borrow_mut() {
                            if let Some(app) = opt.as_mut() {
                                app.toggle_overlay();
                                if app.overlay.is_open() {
                                    ov_hwnd = app.overlay.hwnd;
                                }
                            }
                        }
                    });
                    if !ov_hwnd.is_null() {
                        UpdateWindow(ov_hwnd);
                    }
                }
                MENU_SETTINGS => {
                    let mut search_vis: Option<(HWND, bool)> = None;
                    APP.with(|cell| {
                        if let Ok(mut opt) = cell.try_borrow_mut() {
                            if let Some(app) = opt.as_mut() {
                                if let Some(vis) = app.set_page(ActivePage::Settings) {
                                    search_vis = Some((app.search_hwnd, vis));
                                }
                            }
                        }
                    });
                    if let Some((sh, vis)) = search_vis {
                        sync_search_visibility(hwnd, sh, vis);
                    }
                    reveal_main_window(hwnd);
                }
                MENU_MAP => {
                    let mut search_vis: Option<(HWND, bool)> = None;
                    APP.with(|cell| {
                        if let Ok(mut opt) = cell.try_borrow_mut() {
                            if let Some(app) = opt.as_mut() {
                                if let Some(vis) = app.set_page(ActivePage::Mapping) {
                                    search_vis = Some((app.search_hwnd, vis));
                                }
                            }
                        }
                    });
                    if let Some((sh, vis)) = search_vis {
                        sync_search_visibility(hwnd, sh, vis);
                    }
                    reveal_main_window(hwnd);
                }
                MENU_QUIT => {
                    APP.with(|cell| {
                        if let Ok(mut opt) = cell.try_borrow_mut() {
                            if let Some(app) = opt.as_mut() {
                                app.really_exiting = true;
                            }
                        }
                    });
                    DestroyWindow(hwnd);
                }
                _ => {}
            }
            return 0;
        }
        WM_MOUSEMOVE => {
            let x = loword(lparam);
            let y = hiword(lparam);
            APP.with(|cell| {
                let Ok(mut opt) = cell.try_borrow_mut() else { return };
                let Some(app) = opt.as_mut() else { return };
                if app.dragging_scroll {
                    let (_, _, _, list_h) = app.list_rect();
                    let max_scroll = (app.content_height - list_h).max(0);
                    if max_scroll > 0 {
                        let tr = app.scroll_track_rect();
                        let ratio = (list_h as f32 / app.content_height.max(1) as f32).clamp(0.08, 1.0);
                        let thumb_h = (tr.h * ratio).max(app.p(28));
                        let range = (tr.h - thumb_h).max(1.0);
                        let mut now = POINT { x: 0, y: 0 };
                        GetCursorPos(&mut now);
                        let dy = (now.y - app.scroll_drag_start_y) as f32;
                        app.scroll_offset = (app.scroll_drag_start_off
                            + (dy / range * max_scroll as f32).round() as i32)
                            .clamp(0, max_scroll);
                        app.invalidate_main();
                    }
                    return;
                }
                if app.drag_select_start.is_some() {
                    app.drag_last_y = y;
                    app.last_mouse_pos = (x, y);
                    if app.update_drag_select(y) {
                        app.invalidate_main();
                    }
                    return;
                }
                // Ignore stationary/synthetic WM_MOUSEMOVE events (e.g. from auto-scrolling with controller).
                if !app.tracking_mouse {
                    track_mouse_leave(hwnd);
                    app.tracking_mouse = true;
                }
                if (x, y) == app.last_mouse_pos {
                    return;
                }
                app.last_mouse_pos = (x, y);
                if app.update_main_hover(x, y) {
                    app.invalidate_main();
                }
            });
            return 0;
        }
        WM_MOUSELEAVE => {
            APP.with(|cell| {
                let Ok(mut opt) = cell.try_borrow_mut() else { return };
                let Some(app) = opt.as_mut() else { return };
                app.tracking_mouse = false;
                app.last_mouse_pos = (-99999, -99999);
                if app.dragging_scroll {
                    return;
                }
                let mut changed = app.hover_id != -1;
                app.hover_id = -1;
                changed |= app.settings.on_mouse_leave();
                changed |= app.mapping.on_mouse_leave();
                if app.selected_by_mouse && !app.overlay.visible && app.selected_row >= 0 {
                    app.selected_row = -1;
                    app.row_btn_focus = 0;
                    app.selected_by_mouse = false;
                    changed = true;
                }
                if changed {
                    app.invalidate_main();
                }
            });
            return 0;
        }
        WM_CAPTURECHANGED => {
            APP.with(|cell| {
                if let Ok(mut opt) = cell.try_borrow_mut() {
                    if let Some(app) = opt.as_mut() {
                        let mut changed = false;
                        if app.dragging_scroll {
                            app.dragging_scroll = false;
                            changed = true;
                        }
                        if app.drag_select_start.is_some() {
                            app.clear_drag_select();
                            changed = true;
                        }
                        if changed {
                            app.invalidate_main();
                        }
                    }
                }
            });
            return 0;
        }
        WM_ACTIVATE => {
            let active = (wparam & 0xFFFF) != 0;
            APP.with(|cell| {
                if let Ok(mut opt) = cell.try_borrow_mut() {
                    if let Some(app) = opt.as_mut() {
                        if !active {
                            app.stop_toggle_capture();
                            if app.mapping.cancel_capture() {
                                app.controller.is_capturing = false;
                                app.invalidate_main();
                            }
                        }
                        app.update_controller_interval();
                    }
                }
            });
            return 0;
        }
        0x020B /* WM_XBUTTONDOWN */ => {
            if ((wparam >> 16) & 0xFFFF) == 1 /* XBUTTON1 */ {
                let mut search_vis: Option<(HWND, bool)> = None;
                let handled = APP.with(|cell| {
                    let Ok(mut opt) = cell.try_borrow_mut() else {
                        return false;
                    };
                    let Some(app) = opt.as_mut() else {
                        return false;
                    };
                    if app.active_page != ActivePage::Games && app.mapping.capturing.is_none() {
                        if let Some(vis) = app.set_page(ActivePage::Games) {
                            search_vis = Some((app.search_hwnd, vis));
                        }
                        return true;
                    }
                    false
                });
                if let Some((sh, vis)) = search_vis {
                    sync_search_visibility(hwnd, sh, vis);
                }
                if handled {
                    return 1;
                }
            }
        }
        WM_KEYDOWN | 0x0104 /* WM_SYSKEYDOWN */ => {
            let cap_handled = APP.with(|cell| {
                let Ok(mut opt) = cell.try_borrow_mut() else {
                    return false;
                };
                let Some(app) = opt.as_mut() else {
                    return false;
                };
                if app.active_page == ActivePage::Mapping && app.mapping.capturing.is_some() {
                    if wparam == VK_ESCAPE as usize {
                        let _ = app.mapping.cancel_capture();
                        app.controller.is_capturing = app.capturing_toggle.is_some();
                        app.update_controller_interval();
                        app.invalidate_main();
                        return true;
                    }
                    let down = |k: i32| (GetKeyState(k) as u16 & 0x8000) != 0;
                    let mut mods = 0u32;
                    if down(0x11) { mods |= 1; }
                    if down(0x12) { mods |= 2; }
                    if down(0x10) { mods |= 4; }
                    if app.mapping.on_key_down_capture(wparam as u32, mods) {
                        app.invalidate_main();
                    }
                    return true;
                }
                if app.capturing_toggle.is_none() {
                    return false;
                }
                if wparam == VK_ESCAPE as usize {
                    app.stop_toggle_capture();
                    return true;
                }
                let down = |k: i32| (GetKeyState(k) as u16 & 0x8000) != 0;
                let mut mods = 0u32;
                if down(0x11) { mods |= 1; }
                if down(0x12) { mods |= 2; }
                if down(0x10) { mods |= 4; }
                app.on_toggle_key_down(wparam as u32, mods);
                true
            });
            if cap_handled {
                return 0;
            }
            if msg == WM_KEYDOWN && wparam == VK_ESCAPE as usize {
                let mut closed = false;
                let mut release_cap = false;
                let mut search_vis: Option<(HWND, bool)> = None;
                APP.with(|cell| {
                    if let Ok(mut opt) = cell.try_borrow_mut() {
                        if let Some(app) = opt.as_mut() {
                            if app.drag_select_start.is_some() {
                                app.clear_drag_select();
                                app.clear_multi_select();
                                app.invalidate_main();
                                release_cap = true;
                                closed = true;
                            } else if app.active_page != ActivePage::Games {
                                if let Some(vis) = app.set_page(ActivePage::Games) {
                                    search_vis = Some((app.search_hwnd, vis));
                                }
                                closed = true;
                            } else if !app.multi_selected.is_empty() {
                                app.clear_multi_select();
                                app.invalidate_main();
                                closed = true;
                            } else if app.overlay.visible && app.overlay_from_manager {
                                app.close_overlay_and_restore();
                                closed = true;
                            }
                        }
                    }
                });
                if release_cap {
                    ReleaseCapture();
                }
                if let Some((sh, vis)) = search_vis {
                    sync_search_visibility(hwnd, sh, vis);
                }
                if closed {
                    return 0;
                }
            }
            if msg == WM_KEYDOWN && wparam == 0x41 && (GetKeyState(0x11) as u16 & 0x8000) != 0 {
                let handled = APP.with(|cell| {
                    let Ok(mut opt) = cell.try_borrow_mut() else {
                        return false;
                    };
                    let Some(app) = opt.as_mut() else {
                        return false;
                    };
                    if app.active_page != ActivePage::Games || GetFocus() == app.search_hwnd {
                        return false;
                    }
                    if app.filtered_indices.is_empty() {
                        return false;
                    }
                    if app.overlay.visible && app.overlay_from_manager {
                        app.close_overlay_and_restore();
                    }
                    app.multi_selected.clear();
                    for &gi in &app.filtered_indices {
                        app.multi_selected.insert(gi);
                    }
                    app.selection_anchor = Some(0);
                    app.invalidate_main();
                    true
                });
                if handled {
                    return 0;
                }
            }
            if msg == WM_KEYDOWN && wparam == 0x2E /* VK_DELETE */ {
                let bulk = APP.with(|cell| {
                    let Ok(opt) = cell.try_borrow() else {
                        return None;
                    };
                    let app = opt.as_ref()?;
                    if app.active_page != ActivePage::Games
                        || GetFocus() == app.search_hwnd
                        || !app.is_multi_select()
                    {
                        return None;
                    }
                    Some(app.collect_selected_games())
                });
                if let Some(items) = bulk {
                    confirm_and_bulk_remove_from_list(hwnd, items);
                    return 0;
                }
            }
        }
        0x0101 /* WM_KEYUP */ | 0x0105 /* WM_SYSKEYUP */ => {
            let cap_handled = APP.with(|cell| {
                let Ok(mut opt) = cell.try_borrow_mut() else {
                    return false;
                };
                let Some(app) = opt.as_mut() else {
                    return false;
                };
                if app.active_page == ActivePage::Mapping && app.mapping.capturing.is_some() {
                    if app.mapping.on_key_up_capture(wparam as u32, &mut app.bindings) {
                        app.controller.is_capturing = app.capturing_toggle.is_some();
                        app.sync_user_hotkey();
                        app.overlay.invalidate();
                        app.invalidate_main();
                    }
                    return true;
                }
                if app.capturing_toggle.is_none() {
                    return false;
                }
                app.on_toggle_key_up(wparam as u32);
                true
            });
            if cap_handled {
                return 0;
            }
        }
        WM_LBUTTONDOWN => {
            let x = loword(lparam);
            let y = hiword(lparam);
            enum PendingClick {
                None,
                Minimize,
                Maximize(bool),
                Hide(Option<(HWND, bool)>),
                ToggleSearch(HWND, bool),
                SettingsAct(SettingsAction),
                AddManualGame,
                OpenSortMenu,
                PickRhiPath,
                ConfirmAcInstall(GameEntry),
                Notice(&'static str, String),
                RemoveFromList(GameEntry, bool),
                BulkRemoveFromList(Vec<(GameEntry, bool)>),
            }
            let pending = APP.with(|cell| {
                let Ok(mut opt) = cell.try_borrow_mut() else {
                    return PendingClick::None;
                };
                let Some(app) = opt.as_mut() else {
                    return PendingClick::None;
                };

                if hit(app.caption_rect(1), x, y) {
                    return PendingClick::Minimize;
                }
                if hit(app.caption_rect(2), x, y) {
                    app.maximized = !app.maximized;
                    return PendingClick::Maximize(app.maximized);
                }
                if hit(app.caption_rect(3), x, y) {
                    let sv = app.set_page(ActivePage::Games).map(|vis| (app.search_hwnd, vis));
                    return PendingClick::Hide(sv);
                }

                if app.active_page == ActivePage::Settings {
                    if hit(app.back_btn_rect(), x, y) {
                        if let Some(vis) = app.set_page(ActivePage::Games) {
                            return PendingClick::ToggleSearch(app.search_hwnd, vis);
                        }
                        return PendingClick::None;
                    }
                    let v = app.settings_view();
                    let act = app
                        .settings
                        .on_mouse_down(x, y, app.width, app.height, app.scale, &v, &app.updater);
                    if act != SettingsAction::None {
                        return PendingClick::SettingsAct(act);
                    }
                    return PendingClick::None;
                }

                if app.active_page == ActivePage::HiddenRhi {
                    if hit(app.back_btn_rect(), x, y) {
                        if let Some(vis) = app.set_page(ActivePage::Games) {
                            return PendingClick::ToggleSearch(app.search_hwnd, vis);
                        }
                        return PendingClick::None;
                    }
                    if !app.hidden_rhi_indices.is_empty() && hit(app.restore_all_btn_rect(), x, y) {
                        if let Some(vis) = app.restore_all_hidden() {
                            return PendingClick::ToggleSearch(app.search_hwnd, vis);
                        }
                        return PendingClick::None;
                    }
                    let (card_x, list_top, card_w, list_h) = app.hidden_list_rect();
                    if x >= card_x && x <= card_x + card_w && y >= list_top && y <= list_top + list_h {
                        let row_h = app.hidden_row_h();
                        let vi = ((y - list_top + app.hidden_scroll_offset) / row_h).max(0) as usize;
                        if vi < app.hidden_rhi_indices.len() && hit(app.hidden_restore_btn_rect(vi), x, y) {
                            if let Some(vis) = app.restore_hidden_at(vi) {
                                return PendingClick::ToggleSearch(app.search_hwnd, vis);
                            }
                            return PendingClick::None;
                        }
                    }
                    return PendingClick::None;
                }

                if app.active_page == ActivePage::Mapping {
                    if hit(app.back_btn_rect(), x, y) {
                        if let Some(vis) = app.set_page(ActivePage::Games) {
                            return PendingClick::ToggleSearch(app.search_hwnd, vis);
                        }
                        return PendingClick::None;
                    }
                    let (changed, repaint) = app.mapping.on_mouse_down(
                        x,
                        y,
                        app.width,
                        app.height,
                        app.scale,
                        &mut app.bindings,
                    );
                    if changed {
                        app.sync_user_hotkey();
                        app.overlay.invalidate();
                    }
                    app.controller.is_capturing = app.mapping.capturing.is_some();
                    app.update_controller_interval();
                    if repaint || changed {
                        app.invalidate_main();
                        return PendingClick::None;
                    }
                    return PendingClick::None;
                }

                if hit(app.shortcut_key_rect.get(), x, y) {
                    if app.capturing_toggle == Some(false) {
                        app.stop_toggle_capture();
                    } else {
                        if app.overlay.visible && app.overlay_from_manager {
                            app.close_overlay_and_restore();
                        }
                        app.start_toggle_capture(false);
                    }
                    return PendingClick::None;
                }
                if hit(app.shortcut_pad_rect.get(), x, y) {
                    if app.capturing_toggle == Some(true) {
                        app.stop_toggle_capture();
                    } else {
                        if app.overlay.visible && app.overlay_from_manager {
                            app.close_overlay_and_restore();
                        }
                        app.start_toggle_capture(true);
                    }
                    return PendingClick::None;
                }
                if app.capturing_toggle.is_some() {
                    app.stop_toggle_capture();
                }
                if app.is_multi_select() {
                    let (inst_r, uninst_r, rem_r, clr_r) = app.bulk_btn_rects();
                    if hit(clr_r, x, y) {
                        app.clear_multi_select();
                        app.invalidate_main();
                        return PendingClick::None;
                    }
                    if inst_r.is_some_and(|r| hit(r, x, y)) {
                        if let Some(msg) = app.bulk_install_selected() {
                            return PendingClick::Notice("Install Failed", msg);
                        }
                        return PendingClick::None;
                    }
                    if uninst_r.is_some_and(|r| hit(r, x, y)) {
                        if let Some(msg) = app.bulk_uninstall_selected() {
                            return PendingClick::Notice("Cannot Uninstall", msg);
                        }
                        return PendingClick::None;
                    }
                    if hit(rem_r, x, y) {
                        return PendingClick::BulkRemoveFromList(app.collect_selected_games());
                    }
                } else {
                    if app.show_hidden_btn() && hit(app.hidden_btn_rect(), x, y) {
                        if let Some(vis) = app.set_page(ActivePage::HiddenRhi) {
                            return PendingClick::ToggleSearch(app.search_hwnd, vis);
                        }
                        return PendingClick::None;
                    }
                    if hit(app.settings_btn_rect(), x, y) {
                        if let Some(vis) = app.set_page(ActivePage::Settings) {
                            return PendingClick::ToggleSearch(app.search_hwnd, vis);
                        }
                        return PendingClick::None;
                    }
                    if hit(app.controller_btn_rect(), x, y) {
                        if let Some(vis) = app.set_page(ActivePage::Mapping) {
                            return PendingClick::ToggleSearch(app.search_hwnd, vis);
                        }
                        return PendingClick::None;
                    }
                }
                if hit(app.search_box_rect(), x, y) {
                    if !app.search_hwnd.is_null() {
                        SetFocus(app.search_hwnd);
                    }
                    return PendingClick::None;
                }
                if hit(app.sort_btn_rect(), x, y) {
                    return PendingClick::OpenSortMenu;
                }
                if hit(app.add_btn_rect(), x, y) {
                    return PendingClick::AddManualGame;
                }
                if app.rhi_status_clickable() && hit(app.status_hit_rect(), x, y) {
                    return PendingClick::PickRhiPath;
                }
                if hit(app.scroll_track_rect(), x, y) {
                    let (_, _, _, list_h) = app.list_rect();
                    let max_scroll = (app.content_height - list_h).max(0);
                    if max_scroll > 0 {
                        let tr = app.scroll_track_rect();
                        let ratio = (list_h as f32 / app.content_height.max(1) as f32).clamp(0.08, 1.0);
                        let thumb_h = (tr.h * ratio).max(app.p(28));
                        let thumb_y = tr.y + (tr.h - thumb_h) * (app.scroll_offset as f32 / max_scroll as f32);
                        let fy = y as f32;
                        if fy < thumb_y || fy > thumb_y + thumb_h {
                            let range = (tr.h - thumb_h).max(1.0);
                            let frac = ((fy - tr.y - thumb_h * 0.5) / range).clamp(0.0, 1.0);
                            app.scroll_offset = (frac * max_scroll as f32).round() as i32;
                        }
                        app.dragging_scroll = true;
                        let mut pt = POINT { x: 0, y: 0 };
                        GetCursorPos(&mut pt);
                        app.scroll_drag_start_y = pt.y;
                        app.scroll_drag_start_off = app.scroll_offset;
                        SetCapture(hwnd);
                        app.invalidate_main();
                        return PendingClick::None;
                    }
                }
                // Game row buttons
                let (card_x, list_top, card_w, list_h) = app.list_rect();
                if x >= card_x && x <= card_x + card_w && y >= list_top && y <= list_top + list_h {
                    let row_h = app.pi(48);
                    let vi = ((y - list_top + app.scroll_offset) / row_h).max(0) as usize;
                    if vi < app.filtered_indices.len()
                        && app.exists_flags.get(app.filtered_indices[vi]).copied().unwrap_or(false)
                        && hit(app.row_btn_rect(vi), x, y)
                    {
                        let gi = app.filtered_indices[vi];
                        if app.is_multi_select() && app.multi_selected.contains(&gi) {
                            let res = if app.installed_flags[gi] {
                                app.bulk_uninstall_selected()
                            } else {
                                app.bulk_install_selected()
                            };
                            if let Some(msg) = res {
                                return PendingClick::Notice("Action Incomplete", msg);
                            }
                            return PendingClick::None;
                        }
                        app.clear_multi_select();
                        match app.toggle_install_for_index(gi) {
                            ToggleOutcome::None => {}
                            ToggleOutcome::ConfirmAc(g) => return PendingClick::ConfirmAcInstall(g),
                            ToggleOutcome::Error(msg) => return PendingClick::Notice("Anti-Deadzone Manager", msg),
                        }
                        return PendingClick::None;
                    }
                    if vi < app.filtered_indices.len() && hit(app.row_remove_btn_rect(vi), x, y) {
                        let gi = app.filtered_indices[vi];
                        if app.is_multi_select() && app.multi_selected.contains(&gi) {
                            return PendingClick::BulkRemoveFromList(app.collect_selected_games());
                        }
                        app.clear_multi_select();
                        let g = app.all_games[gi].clone();
                        let inst = app.installed_flags.get(gi).copied().unwrap_or(false);
                        return PendingClick::RemoveFromList(g, inst);
                    }
                    if vi < app.filtered_indices.len() {
                        let ctrl = (GetKeyState(0x11) as u16 & 0x8000) != 0;
                        let shift = (GetKeyState(0x10) as u16 & 0x8000) != 0;
                        if GetFocus() == app.search_hwnd {
                            SetFocus(hwnd);
                        }
                        if shift {
                            if app.overlay.visible && app.overlay_from_manager {
                                app.close_overlay_and_restore();
                            }
                            if !ctrl {
                                app.multi_selected.clear();
                            }
                            let anchor = app.selection_anchor.unwrap_or(vi).min(app.filtered_indices.len().saturating_sub(1));
                            let (lo, hi) = if anchor <= vi { (anchor, vi) } else { (vi, anchor) };
                            for idx in lo..=hi {
                                if let Some(&g_idx) = app.filtered_indices.get(idx) {
                                    app.multi_selected.insert(g_idx);
                                }
                            }
                            app.invalidate_main();
                            return PendingClick::None;
                        }
                        let mut base = Vec::new();
                        if ctrl {
                            if app.multi_selected.is_empty()
                                && app.overlay.visible
                                && app.overlay_from_manager
                            {
                                if let Some(og) = app.overlay.game.as_ref() {
                                    if let Some(oi) = app.all_games.iter().position(|x| x == og) {
                                        base.push(oi);
                                    }
                                }
                            } else {
                                base.extend(app.multi_selected.iter().copied());
                            }
                        }
                        app.drag_select_start = Some((x, y, vi));
                        app.drag_selecting = false;
                        app.drag_select_ctrl = ctrl;
                        app.drag_select_base = base;
                        app.drag_last_y = y;
                        SetCapture(hwnd);
                        return PendingClick::None;
                    }
                }
                if !app.multi_selected.is_empty() {
                    app.clear_multi_select();
                    app.invalidate_main();
                }
                if app.overlay.visible && app.overlay_from_manager {
                    app.close_overlay_and_restore();
                }
                PendingClick::None
            });

            // Execute modal/window-state transitions strictly OUTSIDE APP.borrow_mut()
            // so re-entrant WM_SIZE / WM_PAINT / WM_TIMER never trigger RefCell BorrowMutError!
            match pending {
                PendingClick::None => {}
                PendingClick::Minimize => {
                    APP.with(|cell| {
                        if let Ok(mut opt) = cell.try_borrow_mut() {
                            if let Some(app) = opt.as_mut() {
                                if app.overlay.visible && app.overlay_from_manager {
                                    app.close_overlay_and_restore();
                                }
                            }
                        }
                    });
                    ShowWindow(hwnd, SW_MINIMIZE);
                }
                PendingClick::Maximize(mx) => {
                    ShowWindow(hwnd, if mx { SW_MAXIMIZE } else { SW_RESTORE });
                }
                PendingClick::Hide(search_vis) => {
                    if let Some((sh, vis)) = search_vis {
                        sync_search_visibility(hwnd, sh, vis);
                    }
                    ShowWindow(hwnd, SW_HIDE);
                    APP.with(|cell| {
                        if let Ok(mut opt) = cell.try_borrow_mut() {
                            if let Some(app) = opt.as_mut() {
                                app.stop_toggle_capture();
                                app.settings.log_copied_at = None;
                                if app.overlay.visible && app.overlay_from_manager {
                                    app.close_overlay_and_restore();
                                }
                                app.flush_pending_writes();
                                app.reset_main_hover_state();
                                app.update_controller_interval();
                                app.release_idle_memory();
                            }
                        }
                    });
                }
                PendingClick::ToggleSearch(sh, vis) => {
                    sync_search_visibility(hwnd, sh, vis);
                }
                PendingClick::SettingsAct(act) => {
                    handle_settings_action(hwnd, act);
                }
                PendingClick::OpenSortMenu => {
                    let (cur, rhi_on) = APP.with(|cell| {
                        cell.try_borrow()
                            .ok()
                            .and_then(|o| {
                                o.as_ref().map(|a| {
                                    (a.sort_mode, is_rhi_sync_enabled() && a.rhi_connected)
                                })
                            })
                            .unwrap_or((0, false))
                    });
                    let item = |m: u8, label: &str| dialog::MenuItem {
                        label: label.to_string(),
                        id: MENU_SORT_BASE + m as usize,
                        checked: cur == m,
                        danger_hover: false,
                    };
                    let mut items = vec![
                        item(0, "Name (A–Z)"),
                        item(1, "Name (Z–A)"),
                        dialog::MenuItem::separator(),
                        item(2, "Installed games first"),
                        item(3, "Uninstalled games first"),
                    ];
                    if rhi_on {
                        items.push(dialog::MenuItem::separator());
                        items.push(item(4, "Last played (Newest)"));
                        items.push(item(5, "Last played (Oldest)"));
                    }
                    let cmd = dialog::show_popup_menu(items, false);
                    if (MENU_SORT_BASE..=MENU_SORT_BASE + core::MAX_SORT_MODE as usize).contains(&cmd) {
                        let next = (cmd - MENU_SORT_BASE) as u8;
                        set_sort_mode(next);
                        APP.with(|cell| {
                            if let Ok(mut opt) = cell.try_borrow_mut() {
                                if let Some(app) = opt.as_mut() {
                                    app.sort_mode = next;
                                    if next >= 4 && !app.all_games.is_empty() {
                                        app.last_played_ts = load_play_timestamps_for(&app.all_games);
                                    } else {
                                        app.last_played_ts.clear();
                                    }
                                    app.scroll_offset = 0;
                                    app.selection_anchor = None;
                                    app.apply_search_filter();
                                    app.invalidate_main();
                                }
                            }
                        });
                    }
                }
                PendingClick::AddManualGame => {
                    if let Some(exe) = pick_file_dialog(
                        hwnd,
                        "Select game executable (.exe)",
                        &[("Executable Files (*.exe)", "*.exe"), ("All Files (*.*)", "*.*")],
                    ) {
                        let path_lc = exe.to_string_lossy().replace('/', "\\").to_lowercase();
                        let self_dir_lc = std::env::current_exe()
                            .ok()
                            .and_then(|p| p.parent().map(|d| d.to_string_lossy().replace('/', "\\").trim_end_matches('\\').to_lowercase()))
                            .unwrap_or_default();
                        let is_unsafe = path_lc.contains(r"\windowsapps\")
                            || path_lc.contains(r"\windows\")
                            || path_lc.starts_with(r"c:\windows")
                            || (!self_dir_lc.is_empty() && path_lc.starts_with(&self_dir_lc));
                        if !is_unsafe
                            && exe.is_file()
                            && exe.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe"))
                            && !looks_like_game_exe(&exe)
                        {
                            let guess = core::friendly_game_name_from_exe(&exe);
                            let ans = dialog::show_dialog(
                                hwnd,
                                "Not a Recognized Game",
                                &format!(
                                    "\"{guess}\" doesn't appear to be a game or use controller/3D APIs.\n\nInstalling a proxy DLL into a regular app isn't needed and may cause issues."
                                ),
                                dialog::DialogIcon::Warning,
                                vec![
                                    dialog::DialogButton { label: "Add Anyway", value: 1, primary: false, danger_hover: true },
                                    dialog::DialogButton { label: "Cancel", value: 0, primary: false, danger_hover: false },
                                ],
                                0,
                            );
                            if ans != 1 {
                                return 0;
                            }
                        }
                        match add_manual_game_exe(&exe) {
                            Ok(entry) => {
                                let is_ac = !crate::anticheat::is_discontinued_anticheat(
                                    &entry.name,
                                    entry.steam_app_id,
                                ) && (entry.has_anticheat()
                                    || APP.with(|cell| {
                                        let Ok(mut opt) = cell.try_borrow_mut() else {
                                            return false;
                                        };
                                        let Some(app) = opt.as_mut() else {
                                            return false;
                                        };
                                        let awacy = app
                                            .awacy_cache
                                            .get_or_insert_with(crate::anticheat::load_awacy_cache);
                                        let dxvk_bl = app
                                            .dxvk_bl_cache
                                            .get_or_insert_with(load_dxvk_blacklist);
                                        dxvk_bl.contains(&entry.name.to_lowercase())
                                            || crate::anticheat::awacy_matches(
                                                awacy,
                                                &entry.name,
                                                entry.steam_app_id,
                                            )
                                            || entry
                                                .steam_app_id
                                                .map(|id| {
                                                    if let Some(m) = app.vac_map_cache.as_ref() {
                                                        m.get(&id).copied().unwrap_or(false)
                                                    } else {
                                                        let one: std::collections::HashSet<u32> =
                                                            std::iter::once(id).collect();
                                                        crate::anticheat::steam_appinfo_path()
                                                            .map(|p| {
                                                                crate::anticheat::read_steam_vac_map(&p, &one)
                                                                    .get(&id)
                                                                    .copied()
                                                                    .unwrap_or(false)
                                                            })
                                                            .unwrap_or(false)
                                                    }
                                                })
                                                .unwrap_or(false)
                                    }));
                                let mut allow_install = true;
                                if is_ac {
                                    let ans = dialog::show_dialog(
                                        hwnd,
                                        "Anti-Cheat Warning",
                                        &format!(
                                            "{} appears to use anti-cheat.\n\nInstalling a proxy DLL may block the game from launching or risk a ban.",
                                            entry.name
                                        ),
                                        dialog::DialogIcon::Warning,
                                        vec![
                                            dialog::DialogButton { label: "Install Anyway", value: 1, primary: false, danger_hover: true },
                                            dialog::DialogButton { label: "Cancel", value: 0, primary: false, danger_hover: false },
                                        ],
                                        0,
                                    );
                                    allow_install = ans == 1;
                                }
                                let install_err = APP.with(|cell| {
                                    if let Ok(mut opt) = cell.try_borrow_mut() {
                                        if let Some(app) = opt.as_mut() {
                                            let err = if allow_install {
                                                remove_excluded(&entry.exclusion_key());
                                                remove_excluded(&entry.install_path);
                                                let cur = entry.settings();
                                                install_auto(&entry, &cur).err()
                                            } else {
                                                add_excluded(&entry.exclusion_key());
                                                None
                                            };
                                            let _ = unhide_game(&entry);
                                            app.reload_games();
                                            app.refresh_settings_ui();
                                            return err;
                                        }
                                    }
                                    None
                                });
                                if let Some(e) = install_err {
                                    show_notice(hwnd, "Install Failed", &e);
                                }
                            }
                            Err(e) => {
                                show_notice(hwnd, "Cannot Add Game", &e);
                            }
                        }
                    }
                }
                PendingClick::PickRhiPath => {
                    let refresh_rhi_connected = || {
                        APP.with(|cell| {
                            if let Ok(mut opt) = cell.try_borrow_mut() {
                                if let Some(app) = opt.as_mut() {
                                    app.sync_gen = app.sync_gen.wrapping_add(1);
                                    app.rhi_connected = is_rhi_sync_enabled() && is_rhi_connected();
                                    app.refresh_settings_ui();
                                    app.start_sync();
                                    app.invalidate_main();
                                }
                            }
                        });
                    };
                    let connected = is_rhi_connected();
                    if !connected && core::discover_running_rhi().is_some() {
                        refresh_rhi_connected();
                    } else {
                        let (title, body, buttons) = if connected {
                            (
                                "RHI Sync",
                                "Stop syncing with RHI?\n\nRHI games will be removed from the list while keeping already-installed games and profiles intact.".to_string(),
                                vec![
                                    dialog::DialogButton { label: "Unsync", value: 3, primary: false, danger_hover: true },
                                    dialog::DialogButton { label: "Cancel", value: 0, primary: false, danger_hover: false },
                                ],
                            )
                        } else {
                            (
                                "RHI Sync",
                                "RHI wasn't found automatically.\n\nLocate RHI.exe to sync your games, or disable RHI sync to manage games manually.".to_string(),
                                vec![
                                    dialog::DialogButton { label: "Don't use RHI", value: 3, primary: false, danger_hover: false },
                                    dialog::DialogButton { label: "Cancel", value: 0, primary: false, danger_hover: false },
                                    dialog::DialogButton { label: "Locate RHI...", value: 1, primary: true, danger_hover: false },
                                ],
                            )
                        };
                        let ans = dialog::show_dialog(hwnd, title, &body, dialog::DialogIcon::Logo, buttons, 0);
                        if ans == 3 {
                            apply_rhi_sync_toggle(hwnd, false);
                        } else if ans == 1 {
                            if let Some(picked) = pick_file_dialog(
                                hwnd,
                                "Select RHI.exe",
                                &[("RHI (RHI.exe)", "RHI.exe"), ("RHI Library (game_library.json)", "game_library.json")],
                            ) {
                                match resolve_rhi_library_from_picked(&picked) {
                                    Ok(lib_path) => {
                                        save_manual_rhi_path(Some(lib_path));
                                        refresh_rhi_connected();
                                    }
                                    Err(msg) => {
                                        show_notice(hwnd, "RHI Sync", &msg);
                                    }
                                }
                            }
                        }
                    }
                }
                PendingClick::ConfirmAcInstall(g) => {
                    confirm_and_install_ac(hwnd, g);
                }
                PendingClick::Notice(title, msg) => {
                    show_notice(hwnd, title, &msg);
                }
                PendingClick::RemoveFromList(g, inst) => {
                    confirm_and_remove_from_list(hwnd, g, inst);
                }
                PendingClick::BulkRemoveFromList(items) => {
                    confirm_and_bulk_remove_from_list(hwnd, items);
                }
            }
            return 0;
        }
        WM_RBUTTONUP => {
            let x = loword(lparam);
            let y = hiword(lparam);
            let bulk_target = APP.with(|cell| {
                let mut opt = cell.try_borrow_mut().ok()?;
                let app = opt.as_mut()?;
                if app.active_page != ActivePage::Games {
                    return None;
                }
                app.stop_toggle_capture();
                let (card_x, list_top, card_w, list_h) = app.list_rect();
                if y < list_top || y > list_top + list_h || x < card_x || x > card_x + card_w {
                    return None;
                }
                let row_h = app.pi(48);
                let vi = ((y - list_top + app.scroll_offset) / row_h).max(0) as usize;
                let &gi = app.filtered_indices.get(vi)?;
                if app.is_multi_select() && app.multi_selected.contains(&gi) {
                    let items = app.collect_selected_games();
                    let inst_count = items.iter().filter(|(_, inst)| *inst).count();
                    let uninst_count = app.bulk_uninstalled_count();
                    return Some((items, inst_count, uninst_count));
                }
                None
            });
            if let Some((items, inst_count, uninst_count)) = bulk_target {
                let mut menu = Vec::with_capacity(5);
                if uninst_count > 0 {
                    menu.push(dialog::MenuItem {
                        label: format!(
                            "Install {} game{}",
                            uninst_count,
                            if uninst_count == 1 { "" } else { "s" }
                        ),
                        id: MENU_BULK_INSTALL,
                        checked: false,
                        danger_hover: false,
                    });
                }
                if inst_count > 0 {
                    menu.push(dialog::MenuItem {
                        label: format!(
                            "Uninstall {} game{}",
                            inst_count,
                            if inst_count == 1 { "" } else { "s" }
                        ),
                        id: MENU_BULK_UNINSTALL,
                        checked: false,
                        danger_hover: false,
                    });
                }
                menu.push(dialog::MenuItem {
                    label: format!("Remove {} games from list", items.len()),
                    id: MENU_BULK_REMOVE,
                    checked: false,
                    danger_hover: true,
                });
                menu.push(dialog::MenuItem::separator());
                menu.push(dialog::MenuItem {
                    label: "Clear selection".to_string(),
                    id: MENU_CLEAR_SELECT,
                    checked: false,
                    danger_hover: false,
                });
                let cmd = dialog::show_popup_menu(menu, false);
                if cmd == MENU_BULK_INSTALL {
                    let err = APP.with(|cell| {
                        cell.try_borrow_mut()
                            .ok()
                            .and_then(|mut o| o.as_mut()?.bulk_install_selected())
                    });
                    if let Some(msg) = err {
                        show_notice(hwnd, "Install Failed", &msg);
                    }
                } else if cmd == MENU_BULK_UNINSTALL {
                    let err = APP.with(|cell| {
                        cell.try_borrow_mut()
                            .ok()
                            .and_then(|mut o| o.as_mut()?.bulk_uninstall_selected())
                    });
                    if let Some(msg) = err {
                        show_notice(hwnd, "Cannot Uninstall", &msg);
                    }
                } else if cmd == MENU_BULK_REMOVE {
                    confirm_and_bulk_remove_from_list(hwnd, items);
                } else if cmd == MENU_CLEAR_SELECT {
                    APP.with(|cell| {
                        if let Ok(mut opt) = cell.try_borrow_mut() {
                            if let Some(app) = opt.as_mut() {
                                app.clear_multi_select();
                                app.invalidate_main();
                            }
                        }
                    });
                }
            }
            return 0;
        }
        WM_LBUTTONUP => {
            let mut release = false;
            let mut paint_ov_hwnd: HWND = std::ptr::null_mut();
            APP.with(|cell| {
                if let Ok(mut opt) = cell.try_borrow_mut() {
                    if let Some(app) = opt.as_mut() {
                        if app.dragging_scroll {
                            app.dragging_scroll = false;
                            release = true;
                            app.invalidate_main();
                        }
                        if let Some((_, _, vi)) = app.drag_select_start.take() {
                            release = true;
                            let was_drag = app.drag_selecting;
                            let ctrl = app.drag_select_ctrl;
                            app.clear_drag_select();
                            if !was_drag {
                                if let Some(&gi) = app.filtered_indices.get(vi) {
                                    if ctrl {
                                        if app.multi_selected.is_empty()
                                            && app.overlay.visible
                                            && app.overlay_from_manager
                                        {
                                            if let Some(og) = app.overlay.game.as_ref() {
                                                if let Some(oi) = app.all_games.iter().position(|x| x == og) {
                                                    app.multi_selected.insert(oi);
                                                }
                                            }
                                        }
                                        if app.overlay.visible && app.overlay_from_manager {
                                            app.close_overlay_and_restore();
                                        }
                                        if !app.multi_selected.remove(&gi) {
                                            app.multi_selected.insert(gi);
                                        }
                                        app.selection_anchor = Some(vi);
                                        app.invalidate_main();
                                    } else if app.installed_flags[gi] {
                                        app.clear_multi_select();
                                        app.selection_anchor = Some(vi);
                                        let g = app.all_games[gi].clone();
                                        app.open_overlay_for_game(g);
                                        if app.overlay.is_open() {
                                            paint_ov_hwnd = app.overlay.hwnd;
                                        }
                                    } else {
                                        if app.overlay.visible && app.overlay_from_manager {
                                            app.close_overlay_and_restore();
                                        }
                                        let was_only = app.multi_selected.len() == 1
                                            && app.multi_selected.contains(&gi);
                                        app.clear_multi_select();
                                        if !was_only {
                                            app.multi_selected.insert(gi);
                                            app.selection_anchor = Some(vi);
                                        }
                                        app.invalidate_main();
                                    }
                                }
                            }
                        }
                    }
                }
            });
            if release {
                ReleaseCapture();
            }
            if !paint_ov_hwnd.is_null() {
                UpdateWindow(paint_ov_hwnd);
            }
            return 0;
        }
        WM_MOUSEWHEEL => {
            let delta = hiword(wparam as isize);
            let mut pt = POINT {
                x: loword(lparam),
                y: hiword(lparam),
            };
            ScreenToClient(hwnd, &mut pt);
            APP.with(|cell| {
                if let Ok(mut opt) = cell.try_borrow_mut() {
                    if let Some(app) = opt.as_mut() {
                        let step = (-(delta as f32 / 120.0) * app.p(96)).round() as i32;
                        let step = if step == 0 { -delta.signum() } else { step };
                        match app.active_page {
                            ActivePage::Games => {
                                let (_, _, _, list_h) = app.list_rect();
                                let max_scroll = (app.content_height - list_h).max(0);
                                if max_scroll > 0 {
                                    app.scroll_offset = (app.scroll_offset + step).clamp(0, max_scroll);
                                    app.last_mouse_pos = (pt.x, pt.y);
                                    let _ = app.update_main_hover(pt.x, pt.y);
                                    app.invalidate_main();
                                }
                            }
                            ActivePage::Settings => {
                                let v = app.settings_view();
                                if app.settings.scroll_by(step, app.height, app.scale, &v, &app.updater) {
                                    let _ = app.update_main_hover(pt.x, pt.y);
                                    app.invalidate_main();
                                }
                            }
                            ActivePage::Mapping => {
                                if app.mapping.scroll_by(step, app.height, app.scale) {
                                    let _ = app.update_main_hover(pt.x, pt.y);
                                    app.invalidate_main();
                                }
                            }
                            ActivePage::HiddenRhi => {
                                let max_scroll = app.hidden_max_scroll();
                                if max_scroll > 0 {
                                    app.hidden_scroll_offset = (app.hidden_scroll_offset + step).clamp(0, max_scroll);
                                    app.last_mouse_pos = (pt.x, pt.y);
                                    let _ = app.update_main_hover(pt.x, pt.y);
                                    app.invalidate_main();
                                }
                            }
                        }
                    }
                }
            });
            return 0;
        }
        WM_HOTKEY => {
            if (wparam as i32 == HOTKEY_ID || wparam as i32 == HOTKEY_USER_TOGGLE)
                && !dialog::is_modal_open()
            {
                let mut ov_hwnd = std::ptr::null_mut();
                APP.with(|cell| {
                    if let Ok(mut opt) = cell.try_borrow_mut() {
                        if let Some(app) = opt.as_mut() {
                            let valid = (wparam as i32 == HOTKEY_ID && app.hotkey_ok)
                                || (wparam as i32 == HOTKEY_USER_TOGGLE && app.user_hotkey_ok);
                            if valid && app.mapping.capturing.is_none() && app.capturing_toggle.is_none() {
                                app.toggle_overlay();
                                if app.overlay.is_open() {
                                    ov_hwnd = app.overlay.hwnd;
                                }
                            }
                        }
                    }
                });
                if !ov_hwnd.is_null() {
                    UpdateWindow(ov_hwnd);
                }
            }
            return 0;
        }
        WM_APP_TRAY => {
            let ev = (lparam & 0xFFFF) as u32;
            if ev == WM_LBUTTONUP || ev == WM_LBUTTONDBLCLK {
                show_main_window(hwnd);
            } else if ev == WM_RBUTTONUP {
                // Popup menu pumps messages. Never hold APP across that call.
                AppState::show_tray_menu(hwnd);
            }
            return 0;
        }
        WM_APP_RHI_CHANGED => {
            APP.with(|cell| {
                if let Ok(mut opt) = cell.try_borrow_mut() {
                    if let Some(app) = opt.as_mut() {
                        app.pending_retries = 0;
                    }
                }
            });
            SetTimer(hwnd, TIMER_SYNC_DEBOUNCE, 300, None);
            return 0;
        }
        WM_APP_ANIM_STEP => {
            let wp = wparam as u64;
            let done = (wp & 1) != 0;
            let alpha = ((wp >> 1) & 0xFF) as u8;
            let gen_lo = (wp >> 16) as u32;
            let y = lparam as i32;
            APP.with(|cell| {
                if let Ok(mut opt) = cell.try_borrow_mut() {
                    if let Some(app) = opt.as_mut() {
                        let cur_gen = app.overlay.anim_gen;
                        if (cur_gen & 0xFFFF_FFFF) as u32 == gen_lo {
                            app.overlay.apply_anim_frame(cur_gen, alpha, y, done);
                            if done {
                                app.sync_block_flag();
                                if !app.overlay.visible && IsWindowVisible(hwnd) == 0 {
                                    app.release_idle_memory();
                                }
                            }
                        }
                    }
                }
            });
            return 0;
        }
        WM_APP_SYNC_DONE => {
            APP.with(|cell| {
                if let Ok(mut opt) = cell.try_borrow_mut() {
                    if let Some(app) = opt.as_mut() {
                        app.finish_sync();
                    }
                }
            });
            return 0;
        }
        WM_APP_STARTUP_DONE => {
            if lparam != 0 {
                // Elevated replacement instance was just launched — exit cleanly so it acquires the mutex.
                APP.with(|cell| {
                    if let Ok(mut opt) = cell.try_borrow_mut() {
                        if let Some(app) = opt.as_mut() {
                            app.really_exiting = true;
                        }
                    }
                });
                DestroyWindow(hwnd);
                return 0;
            }
            APP.with(|cell| {
                if let Ok(mut opt) = cell.try_borrow_mut() {
                    if let Some(app) = opt.as_mut() {
                        app.invalidate_main();
                        app.refresh_settings_ui();
                    }
                }
            });
            return 0;
        }
        WM_APP_RESTORE => {
            show_main_window(hwnd);
            return 0;
        }
        WM_APP_UPDATE_EVENT => {
            handle_update_event(hwnd);
            return 0;
        }
        WM_APP_QUIT => {
            APP.with(|cell| {
                if let Ok(mut opt) = cell.try_borrow_mut() {
                    if let Some(app) = opt.as_mut() {
                        app.really_exiting = true;
                    }
                }
            });
            DestroyWindow(hwnd);
            return 0;
        }
        WM_DISPLAYCHANGE => {
            APP.with(|cell| {
                if let Ok(mut opt) = cell.try_borrow_mut() {
                    if let Some(app) = opt.as_mut() {
                        app.overlay.on_display_change();
                    }
                }
            });
            return 0;
        }
        WM_TIMER => {
            match wparam {
                TIMER_CONTROLLER => {
                    if dialog::is_modal_open() {
                        return 0;
                    }
                    let mut confirm_ac: Option<GameEntry> = None;
                    let mut remove_target: Option<(GameEntry, bool)> = None;
                    let mut notice_msg: Option<String> = None;
                    let mut pending_settings_act = SettingsAction::None;
                    let mut search_vis: Option<(HWND, bool)> = None;
                    let mut hide_main_after_b = false;
                    let mut paint_ov_hwnd: HWND = std::ptr::null_mut();
                    APP.with(|cell| {
                        let Ok(mut opt) = cell.try_borrow_mut() else {
                            return;
                        };
                        let Some(app) = opt.as_mut() else { return };
                        app.controller.is_capturing =
                            app.mapping.capturing.is_some() || app.capturing_toggle.is_some();
                        if app.controller.is_capturing {
                            let prtsc_down = (windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(0x2C) as u16 & 0x8000) != 0;
                            if prtsc_down {
                                if app.capturing_toggle == Some(false) {
                                    app.on_toggle_key_down(0x2C, 0);
                                } else if app.mapping.on_key_down_capture(0x2C, 0) {
                                    app.invalidate_main();
                                }
                            }
                        }
                        let main_focused = app.main_is_focused();
                        let on_settings = main_focused && app.active_page == ActivePage::Settings;
                        let on_mapping = main_focused && app.active_page == ActivePage::Mapping;
                        let on_hidden = main_focused && app.active_page == ActivePage::HiddenRhi;
                        let on_games = main_focused && app.active_page == ActivePage::Games;
                        if main_focused {
                            app.controller.is_on_slider = false;
                        }
                        app.controller.is_on_hdr_btn =
                            app.overlay.visible && app.overlay.focus_index == 6;
                        app.controller.is_on_resize_btn =
                            app.overlay.visible && app.overlay.focus_index == 5;
                        let events = app.controller.poll(
                            &app.bindings,
                            app.overlay.visible || main_focused,
                        );
                        if app.controller.take_style_changed() {
                            app.overlay.pad_style = app.controller.active_style();
                            if app.overlay.visible {
                                app.overlay.invalidate();
                            }
                            if IsWindowVisible(hwnd) != 0 {
                                app.invalidate_main();
                            }
                            app.update_tray_tooltip();
                        }
                        for ev in events {
                            match ev {
                                ControllerEvent::RawMaskSampled(m) => {
                                    if app.capturing_toggle.is_some() {
                                        app.on_toggle_raw_mask(m);
                                    } else {
                                        let (changed, repaint) =
                                            app.mapping.on_raw_mask(
                                                m,
                                                &mut app.bindings,
                                                app.controller.active_style(),
                                            );
                                        if changed {
                                            app.sync_user_hotkey();
                                        }
                                        if repaint || changed {
                                            app.invalidate_main();
                                        }
                                    }
                                }
                                ControllerEvent::ToggleOverlay => {
                                    if app.mapping.capturing.is_none() && app.capturing_toggle.is_none() {
                                        app.toggle_overlay();
                                        if app.overlay.is_open() {
                                            paint_ov_hwnd = app.overlay.hwnd;
                                        }
                                    }
                                }
                                ControllerEvent::MoveRow(d) => {
                                    if app.overlay.visible {
                                        app.overlay.move_focus_vertical(d);
                                        app.controller.is_on_slider = (0..4).contains(&app.overlay.focus_index);
                                        app.sync_block_flag();
                                    } else if on_settings {
                                        let v = app.settings_view();
                                        if app.settings.move_focus_vertical(app.height, app.scale, &v, &app.updater, d) {
                                            app.invalidate_main();
                                        }
                                    } else if on_mapping {
                                        app.mapping.move_focus_vertical(app.height, app.scale, d);
                                        app.invalidate_main();
                                    } else if on_hidden {
                                        let len = app.hidden_rhi_indices.len() as i32;
                                        if len > 0 {
                                            app.hover_id = -1;
                                            app.hidden_bottom_focus = false;
                                            app.hidden_selected_row = if app.hidden_selected_row < 0 {
                                                0
                                            } else {
                                                (app.hidden_selected_row + d).rem_euclid(len)
                                            };
                                            let row_h = app.hidden_row_h();
                                            let (_, _, _, list_h) = app.hidden_list_rect();
                                            let top = app.hidden_selected_row * row_h;
                                            if top < app.hidden_scroll_offset {
                                                app.hidden_scroll_offset = top;
                                            } else if top + row_h > app.hidden_scroll_offset + list_h {
                                                app.hidden_scroll_offset = (top + row_h - list_h).max(0);
                                            }
                                            app.invalidate_main();
                                        }
                                    } else if on_games {
                                        app.move_main_selection(d);
                                    }
                                }
                                ControllerEvent::MoveCol(d) => {
                                    if app.overlay.visible {
                                        app.overlay.move_focus_horizontal(d);
                                        app.controller.is_on_slider = (0..4).contains(&app.overlay.focus_index);
                                        app.sync_block_flag();
                                    } else if on_settings {
                                        if app.settings.move_focus_horizontal() {
                                            app.invalidate_main();
                                        }
                                    } else if on_mapping {
                                        if app.mapping.move_focus_horizontal() {
                                            app.invalidate_main();
                                        }
                                    } else if on_games && app.bottom_focus != 0 {
                                        app.hover_id = -1;
                                        app.bottom_focus = if app.show_hidden_btn() {
                                            match (app.bottom_focus, d > 0) {
                                                (3, true) => 1,
                                                (1, true) => 2,
                                                (2, true) => 3,
                                                (3, false) => 2,
                                                (2, false) => 1,
                                                _ => 3,
                                            }
                                        } else if app.bottom_focus == 1 {
                                            2
                                        } else {
                                            1
                                        };
                                        app.invalidate_main();
                                    } else if on_games && app.selected_row >= 0 {
                                        app.hover_id = -1;
                                        app.selected_by_mouse = false;
                                        let row_exists = app
                                            .filtered_indices
                                            .get(app.selected_row as usize)
                                            .and_then(|&gi| app.exists_flags.get(gi))
                                            .copied()
                                            .unwrap_or(false);
                                        let mut next_focus = (app.row_btn_focus as i32 + d).clamp(0, 2) as u8;
                                        if !row_exists && next_focus == 1 {
                                            next_focus = if d >= 0 { 2 } else { 0 };
                                        }
                                        if app.row_btn_focus != next_focus {
                                            app.row_btn_focus = next_focus;
                                            app.invalidate_main();
                                        }
                                    }
                                }
                                ControllerEvent::TabSwitch(d, is_repeat) => {
                                    if app.overlay.visible && app.overlay.focus_index == 5 {
                                        let a = app.overlay.adjust_user_scale(
                                            d.signum() as f32 * 0.05,
                                            None,
                                            !is_repeat,
                                        );
                                        app.handle_overlay_actions(vec![a]);
                                    } else if app.overlay.visible && app.overlay.focus_index == 6 {
                                        let a = app.overlay.adjust_hdr_nits(d as f32, !is_repeat);
                                        app.handle_overlay_actions(vec![a]);
                                    }
                                }
                                ControllerEvent::JumpSwitch(d, is_repeat) => {
                                    if app.overlay.visible && app.overlay.focus_index == 5 {
                                        let a = app.overlay.adjust_user_scale(
                                            d.signum() as f32 * 0.10,
                                            None,
                                            !is_repeat,
                                        );
                                        app.handle_overlay_actions(vec![a]);
                                    } else if app.overlay.visible && app.overlay.focus_index == 6 {
                                        let a = app.overlay.adjust_hdr_nits(d as f32, !is_repeat);
                                        app.handle_overlay_actions(vec![a]);
                                    } else if !is_repeat && on_mapping {
                                        app.mapping.toggle_bottom_focus();
                                        app.invalidate_main();
                                    } else if !is_repeat && on_hidden {
                                        app.hover_id = -1;
                                        app.hidden_bottom_focus = !app.hidden_bottom_focus;
                                        app.invalidate_main();
                                    } else if !is_repeat && !app.overlay.visible && on_games {
                                        app.hover_id = -1;
                                        app.bottom_focus = if app.bottom_focus != 0 {
                                            0
                                        } else if d < 0 {
                                            if app.show_hidden_btn() { 3 } else { 1 }
                                        } else {
                                            2
                                        };
                                        app.invalidate_main();
                                    }
                                }
                                ControllerEvent::AdjustSlider(d) => {
                                    if app.overlay.visible {
                                        let a = app.overlay.adjust_focused(d);
                                        app.handle_overlay_actions(vec![a]);
                                    }
                                }
                                ControllerEvent::ResetPressed => {
                                    if app.overlay.visible && !app.overlay.is_inline_editing() {
                                        let a = app.overlay.reset_focused();
                                        app.handle_overlay_actions(vec![a]);
                                    }
                                }
                                ControllerEvent::ResetPositionPressed => {
                                    if app.overlay.visible && !app.overlay.is_inline_editing() {
                                        let gh = app.last_game_hwnd;
                                        let a = app.overlay.reset_pos_or_hdr(gh);
                                        app.handle_overlay_actions(vec![a]);
                                    }
                                }
                                ControllerEvent::MoveOverlayBy(dx, dy) => {
                                    if app.overlay.visible {
                                        app.overlay.move_by(dx, dy);
                                    }
                                }
                                ControllerEvent::MoveOverlayEnded => {
                                    if app.overlay.visible {
                                        app.overlay.save_position();
                                    }
                                }
                                ControllerEvent::SelectPressed => {
                                    if app.overlay.visible {
                                        let acts = app.overlay.press_focused();
                                        app.handle_overlay_actions(acts);
                                    } else if on_settings {
                                        let v = app.settings_view();
                                        pending_settings_act = app.settings.press_focused(&v);
                                    } else if on_mapping {
                                        let (changed, repaint) = app.mapping.press_focused(&mut app.bindings);
                                        if changed {
                                            app.sync_user_hotkey();
                                            app.overlay.invalidate();
                                        }
                                        if repaint || changed {
                                            app.invalidate_main();
                                        }
                                    } else if on_hidden {
                                        if app.hidden_bottom_focus {
                                            if let Some(vis) = app.restore_all_hidden() {
                                                search_vis = Some((app.search_hwnd, vis));
                                            }
                                        } else if app.hidden_selected_row >= 0 {
                                            if let Some(vis) = app.restore_hidden_at(app.hidden_selected_row as usize) {
                                                search_vis = Some((app.search_hwnd, vis));
                                            }
                                        }
                                    } else if on_games && app.bottom_focus == 3 {
                                        if app.show_hidden_btn() {
                                            if let Some(vis) = app.set_page(ActivePage::HiddenRhi) {
                                                search_vis = Some((app.search_hwnd, vis));
                                            }
                                        }
                                    } else if on_games && app.bottom_focus == 1 {
                                        if let Some(vis) = app.set_page(ActivePage::Mapping) {
                                            search_vis = Some((app.search_hwnd, vis));
                                        }
                                    } else if on_games && app.bottom_focus == 2 {
                                        if let Some(vis) = app.set_page(ActivePage::Settings) {
                                            search_vis = Some((app.search_hwnd, vis));
                                        }
                                    } else if on_games && app.selected_row >= 0 {
                                        let vi = app.selected_row as usize;
                                        if let Some(&gi) = app.filtered_indices.get(vi) {
                                            if app.row_btn_focus == 1 {
                                                if app.exists_flags.get(gi).copied().unwrap_or(false) {
                                                    match app.toggle_install_for_index(gi) {
                                                        ToggleOutcome::None => {}
                                                        ToggleOutcome::ConfirmAc(g) => confirm_ac = Some(g),
                                                        ToggleOutcome::Error(msg) => notice_msg = Some(msg),
                                                    }
                                                }
                                            } else if app.row_btn_focus == 2 {
                                                let g = app.all_games[gi].clone();
                                                let inst = app.installed_flags.get(gi).copied().unwrap_or(false);
                                                remove_target = Some((g, inst));
                                            } else {
                                                let g = app.all_games[gi].clone();
                                                if app.installed_flags[gi] {
                                                    app.open_overlay_for_game(g);
                                                    if app.overlay.is_open() {
                                                        paint_ov_hwnd = app.overlay.hwnd;
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                                ControllerEvent::CloseOverlay => {
                                    if app.overlay.visible {
                                        // Keep D-Pad + A + B blocked in-game even if user holds B after closing overlay
                                        if (app.controller.last_mask() & OVERLAY_MASK_BTNS) != 0 {
                                            app.release_ab_guard = true;
                                        }
                                        app.close_overlay_and_restore();
                                    } else if on_settings || on_hidden {
                                        if let Some(vis) = app.set_page(ActivePage::Games) {
                                            search_vis = Some((app.search_hwnd, vis));
                                        }
                                    } else if on_mapping {
                                        if app.mapping.back_pressed() {
                                            if let Some(vis) = app.set_page(ActivePage::Games) {
                                                search_vis = Some((app.search_hwnd, vis));
                                            }
                                        } else {
                                            app.invalidate_main();
                                        }
                                    } else if on_games {
                                        if app.bottom_focus != 0 {
                                            app.bottom_focus = 0;
                                            app.invalidate_main();
                                        } else if app.row_btn_focus != 0 {
                                            app.row_btn_focus = 0;
                                            app.invalidate_main();
                                        } else if app.selected_row >= 0 {
                                            app.selected_row = -1;
                                            app.invalidate_main();
                                        } else {
                                            app.flush_pending_writes();
                                            app.reset_main_hover_state();
                                            hide_main_after_b = true;
                                        }
                                    }
                                }
                                ControllerEvent::ExitMoveMode => {
                                    if app.overlay.visible {
                                        let acts = app.overlay.set_move_mode(false);
                                        app.handle_overlay_actions(acts);
                                    }
                                }
                            }
                        }
                        // Once D-Pad + A + B are physically released (or pad disconnected), clear guard immediately
                        if app.release_ab_guard
                            && (app.controller.last_mask() & OVERLAY_MASK_BTNS) == 0
                        {
                            app.release_ab_guard = false;
                            app.sync_block_flag();
                        }
                        app.controller.is_capturing =
                            app.mapping.capturing.is_some() || app.capturing_toggle.is_some();
                        app.update_controller_interval();
                    });
                    if let Some((sh, vis)) = search_vis {
                        sync_search_visibility(hwnd, sh, vis);
                    }
                    if !paint_ov_hwnd.is_null() {
                        UpdateWindow(paint_ov_hwnd);
                    }
                    if pending_settings_act != SettingsAction::None {
                        handle_settings_action(hwnd, pending_settings_act);
                    }
                    if hide_main_after_b {
                        ShowWindow(hwnd, SW_HIDE);
                        APP.with(|cell| {
                            if let Ok(mut opt) = cell.try_borrow_mut() {
                                if let Some(app) = opt.as_mut() {
                                    app.stop_toggle_capture();
                                    app.settings.log_copied_at = None;
                                    if app.overlay.visible && app.overlay_from_manager {
                                        app.close_overlay_and_restore();
                                    }
                                    app.flush_pending_writes();
                                    app.reset_main_hover_state();
                                    app.update_controller_interval();
                                    app.release_idle_memory();
                                }
                            }
                        });
                    }
                    if let Some(g) = confirm_ac {
                        confirm_and_install_ac(hwnd, g);
                    }
                    if let Some((g, inst)) = remove_target {
                        confirm_and_remove_from_list(hwnd, g, inst);
                    }
                    if let Some(msg) = notice_msg {
                        show_notice(hwnd, "Anti-Deadzone Manager", &msg);
                    }
                }
                TIMER_UPDATE_PROGRESS => {
                    let keep = APP.with(|cell| {
                        if let Ok(mut opt) = cell.try_borrow_mut() {
                            if let Some(app) = opt.as_mut() {
                                app.refresh_settings_ui();
                                return app.updater.busy() && app.updater.phase() >= 2;
                            }
                        }
                        false
                    });
                    if !keep {
                        KillTimer(hwnd, TIMER_UPDATE_PROGRESS);
                    }
                }
                TIMER_LOG_COPIED => {
                    KillTimer(hwnd, TIMER_LOG_COPIED);
                    APP.with(|cell| {
                        if let Ok(mut opt) = cell.try_borrow_mut() {
                            if let Some(app) = opt.as_mut() {
                                app.settings.log_copied_at = None;
                                if app.active_page == ActivePage::Settings {
                                    app.invalidate_main();
                                }
                            }
                        }
                    });
                }
                TIMER_SYNC_DEBOUNCE => {
                    KillTimer(hwnd, TIMER_SYNC_DEBOUNCE);
                    APP.with(|cell| {
                        if let Ok(mut opt) = cell.try_borrow_mut() {
                            if let Some(app) = opt.as_mut() {
                                app.start_sync();
                            }
                        }
                    });
                }
                TIMER_PENDING => {
                    KillTimer(hwnd, TIMER_PENDING);
                    APP.with(|cell| {
                        if let Ok(mut opt) = cell.try_borrow_mut() {
                            if let Some(app) = opt.as_mut() {
                                app.start_sync();
                            }
                        }
                    });
                }
                TIMER_TRAY_RETRY => {
                    let mut stop = false;
                    APP.with(|cell| {
                        if let Ok(mut opt) = cell.try_borrow_mut() {
                            if let Some(app) = opt.as_mut() {
                                if app.tray_added {
                                    app.tray_retry_left = 0;
                                    stop = true;
                                } else {
                                    app.readd_tray_icon();
                                    if app.tray_added {
                                        app.tray_retry_left = 0;
                                        stop = true;
                                        diagnostics::record("tray", "added_retry");
                                    } else {
                                        app.tray_retry_left = app.tray_retry_left.saturating_sub(1);
                                        if app.tray_retry_left == 0 {
                                            stop = true;
                                            diagnostics::record("tray", "retry_exhausted");
                                        }
                                    }
                                }
                            }
                        }
                    });
                    if stop {
                        KillTimer(hwnd, TIMER_TRAY_RETRY);
                    }
                }
                TIMER_DRAG_SCROLL => {
                    APP.with(|cell| {
                        if let Ok(mut opt) = cell.try_borrow_mut() {
                            if let Some(app) = opt.as_mut() {
                                if app.drag_select_start.is_some() && app.drag_selecting {
                                    let (_, list_top, _, list_h) = app.list_rect();
                                    let max_scroll = (app.content_height - list_h).max(0);
                                    let y = app.drag_last_y;
                                    let delta = if y < list_top && app.scroll_offset > 0 {
                                        -((list_top - y) / 3).clamp(4, app.pi(24))
                                    } else if y > list_top + list_h && app.scroll_offset < max_scroll {
                                        ((y - (list_top + list_h)) / 3).clamp(4, app.pi(24))
                                    } else {
                                        0
                                    };
                                    if delta != 0 {
                                        app.scroll_offset = (app.scroll_offset + delta).clamp(0, max_scroll);
                                        let _ = app.update_drag_select(y);
                                        app.invalidate_main();
                                    } else {
                                        app.drag_scroll_timer = false;
                                        KillTimer(hwnd, TIMER_DRAG_SCROLL);
                                    }
                                } else {
                                    app.drag_scroll_timer = false;
                                    KillTimer(hwnd, TIMER_DRAG_SCROLL);
                                }
                            }
                        }
                    });
                }
                TIMER_CONFIG_DEBOUNCE => {
                    APP.with(|cell| {
                        if let Ok(mut opt) = cell.try_borrow_mut() {
                            if let Some(app) = opt.as_mut() {
                                app.flush_pending_cfg();
                            }
                        }
                    });
                }
                TIMER_HDR_DEBOUNCE => {
                    APP.with(|cell| {
                        if let Ok(mut opt) = cell.try_borrow_mut() {
                            if let Some(app) = opt.as_mut() {
                                app.flush_pending_hdr();
                            }
                        }
                    });
                }
                _ => {}
            }
            return 0;
        }
        WM_ENDSESSION => {
            if wparam != 0 {
                APP.with(|cell| {
                    if let Ok(mut opt) = cell.try_borrow_mut() {
                        if let Some(app) = opt.as_mut() {
                            app.flush_pending_writes();
                        }
                    }
                });
                diagnostics::record("shutdown", "end_session");
                diagnostics::flush_to_disk();
            }
            return 0;
        }
        WM_CLOSE => {
            let exiting = APP.with(|cell| cell.try_borrow().ok().and_then(|o| o.as_ref().map(|a| a.really_exiting)).unwrap_or(true));
            if !exiting {
                let mut search_vis: Option<(HWND, bool)> = None;
                APP.with(|cell| {
                    if let Ok(mut opt) = cell.try_borrow_mut() {
                        if let Some(app) = opt.as_mut() {
                            search_vis = app.set_page(ActivePage::Games).map(|vis| (app.search_hwnd, vis));
                            app.stop_toggle_capture();
                            app.settings.log_copied_at = None;
                            if app.overlay.visible && app.overlay_from_manager {
                                app.close_overlay_and_restore();
                            }
                            app.flush_pending_writes();
                            app.reset_main_hover_state();
                        }
                    }
                });
                if let Some((sh, vis)) = search_vis {
                    sync_search_visibility(hwnd, sh, vis);
                }
                ShowWindow(hwnd, SW_HIDE);
                APP.with(|cell| {
                    if let Ok(mut opt) = cell.try_borrow_mut() {
                        if let Some(app) = opt.as_mut() {
                            app.update_controller_interval();
                            app.release_idle_memory();
                        }
                    }
                });
                return 0;
            }
        }
        0x02E0 /* WM_DPICHANGED */ => {
            let new_dpi = (wparam & 0xFFFF) as u32;
            let rc_ptr = lparam as *const RECT;
            let mut apply_rc = None;
            let mut search_font_swap = None;
            let mut search_pos = None;
            APP.with(|cell| {
                if let Ok(mut opt) = cell.try_borrow_mut() {
                    if let Some(app) = opt.as_mut() {
                        app.scale = (new_dpi as f32 / 96.0).max(1.0);
                        let old_font = app.search_font;
                        let font_h = -((9.5 * new_dpi as f32 / 72.0).round() as i32);
                        let face = to_wide("Segoe UI");
                        let new_font = CreateFontW(font_h, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr());
                        app.search_font = new_font;
                        if !app.search_hwnd.is_null() {
                            search_font_swap = Some((app.search_hwnd, new_font, old_font));
                        } else if !old_font.is_null() {
                            DeleteObject(old_font);
                        }
                        if !rc_ptr.is_null() {
                            let rc = *rc_ptr;
                            let nw = (rc.right - rc.left).max(app.pi(520));
                            let nh = (rc.bottom - rc.top).max(app.pi(420));
                            app.width = nw;
                            app.height = nh;
                            apply_rc = Some((rc.left, rc.top, nw, nh));
                        }
                        search_pos = app.search_pos_args();
                        app.content_height = (app.filtered_indices.len() as i32) * app.pi(48);
                        let (_, _, _, list_h) = app.list_rect();
                        let max_scroll = (app.content_height - list_h).max(0);
                        app.scroll_offset = app.scroll_offset.clamp(0, max_scroll);
                        app.hidden_scroll_offset = app.hidden_scroll_offset.clamp(0, app.hidden_max_scroll());
                        let v = app.settings_view();
                        app.settings.clamp_scroll(app.height, app.scale, &v, &app.updater);
                        app.mapping.clamp_scroll(app.height, app.scale);
                    }
                }
            });
            if let Some((sh, new_font, old_font)) = search_font_swap {
                SendMessageW(sh, WM_SETFONT, new_font as usize, 1);
                if !old_font.is_null() {
                    DeleteObject(old_font);
                }
            }
            apply_search_pos(search_pos);
            if let Some((x, y, w, h)) = apply_rc {
                SetWindowPos(
                    hwnd,
                    std::ptr::null_mut(),
                    x,
                    y,
                    w,
                    h,
                    SWP_NOZORDER | 0x0010, /* SWP_NOACTIVATE */
                );
            }
            gfx::clear_gdip_cache();
            InvalidateRect(hwnd, std::ptr::null(), 0);
            return 0;
        }
        WM_DESTROY => {
            KillTimer(hwnd, TIMER_CONTROLLER);
            KillTimer(hwnd, TIMER_UPDATE_PROGRESS);
            KillTimer(hwnd, TIMER_LOG_COPIED);
            KillTimer(hwnd, TIMER_TRAY_RETRY);
            RHI_WATCHER_GEN.fetch_add(1, Ordering::SeqCst);
            signal_rhi_watcher_stop();
            APP.with(|cell| {
                if let Ok(mut opt) = cell.try_borrow_mut() {
                    if let Some(app) = opt.as_mut() {
                        app.controller.set_hid_active(false);
                        app.anim_gen_atomic.fetch_add(1, Ordering::Relaxed);
                        app.overlay.release_hdr();
                        app.overlay.release_canvas();
                        *app.cached_canvas.borrow_mut() = None;
                        app.updater.cancel();
                        app.flush_pending_writes();
                        if app.hotkey_ok {
                            UnregisterHotKey(hwnd, HOTKEY_ID);
                            app.hotkey_ok = false;
                        }
                        if app.user_hotkey_ok {
                            UnregisterHotKey(hwnd, HOTKEY_USER_TOGGLE);
                            app.user_hotkey_ok = false;
                        }
                        if !app.fg_hook.is_null() {
                            UnhookWinEvent(app.fg_hook);
                            app.fg_hook = std::ptr::null_mut();
                        }
                        let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
                        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
                        nid.hWnd = hwnd;
                        nid.uID = 1;
                        Shell_NotifyIconW(NIM_DELETE, &nid);
                        app.tray_added = false;
                        app.input_block.set_blocked(false);
                        if !app.search_font.is_null() {
                            DeleteObject(app.search_font);
                        }
                        if !app.search_brush.is_null() {
                            DeleteObject(app.search_brush);
                        }
                    }
                    *opt = None;
                }
            });
            PostQuitMessage(0);
            return 0;
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn overlay_wnd_proc(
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
            APP.with(|cell| {
                if let Ok(mut opt) = cell.try_borrow_mut() {
                    if let Some(app) = opt.as_mut() {
                        app.overlay.on_paint(hdc, &app.bindings);
                    }
                }
            });
            EndPaint(hwnd, &ps);
            return 0;
        }
        WM_CTLCOLOREDIT => {
            let br = APP.with(|cell| {
                let opt = cell.try_borrow().ok()?;
                let app = opt.as_ref()?;
                let hdc = wparam as HDC;
                SetTextColor(hdc, theme::TEXT.to_colorref());
                SetBkColor(hdc, theme::ELEVATED.to_colorref());
                Some(app.overlay.edit_brush as LRESULT)
            });
            if let Some(b) = br {
                return b;
            }
        }
        WM_LBUTTONDOWN => {
            let x = loword(lparam);
            let y = hiword(lparam);
            APP.with(|cell| {
                if let Ok(mut opt) = cell.try_borrow_mut() {
                    if let Some(app) = opt.as_mut() {
                        let acts = app.overlay.on_mouse_down(x, y);
                        if app.overlay.is_dragging() {
                            SetCapture(hwnd);
                        }
                        app.handle_overlay_actions(acts);
                    }
                }
            });
            return 0;
        }
        WM_MOUSEMOVE => {
            let x = loword(lparam);
            let y = hiword(lparam);
            APP.with(|cell| {
                if let Ok(mut opt) = cell.try_borrow_mut() {
                    if let Some(app) = opt.as_mut() {
                        if app.overlay.mouse_enabled && !app.overlay.tracking_mouse {
                            track_mouse_leave(hwnd);
                            app.overlay.tracking_mouse = true;
                        }
                        let act = app.overlay.on_mouse_move(x, y);
                        app.controller.is_on_slider = (0..4).contains(&app.overlay.focus_index);
                        if !matches!(act, OverlayAction::None) {
                            app.handle_overlay_actions(vec![act]);
                        }
                    }
                }
            });
            return 0;
        }
        WM_MOUSELEAVE => {
            APP.with(|cell| {
                if let Ok(mut opt) = cell.try_borrow_mut() {
                    if let Some(app) = opt.as_mut() {
                        app.overlay.on_mouse_leave();
                        app.controller.is_on_slider = (0..4).contains(&app.overlay.focus_index);
                    }
                }
            });
            return 0;
        }
        WM_LBUTTONUP => {
            ReleaseCapture();
            APP.with(|cell| {
                if let Ok(mut opt) = cell.try_borrow_mut() {
                    if let Some(app) = opt.as_mut() {
                        app.overlay.on_mouse_up();
                        app.flush_pending_cfg();
                    }
                }
            });
            return 0;
        }
        WM_CAPTURECHANGED => {
            APP.with(|cell| {
                if let Ok(mut opt) = cell.try_borrow_mut() {
                    if let Some(app) = opt.as_mut() {
                        app.overlay.cancel_drag();
                        app.flush_pending_cfg();
                    }
                }
            });
            return 0;
        }
        WM_RBUTTONUP => {
            let x = loword(lparam);
            let y = hiword(lparam);
            APP.with(|cell| {
                if let Ok(mut opt) = cell.try_borrow_mut() {
                    if let Some(app) = opt.as_mut() {
                        let act = app.overlay.on_right_click(x, y);
                        app.handle_overlay_actions(vec![act]);
                    }
                }
            });
            return 0;
        }
        WM_MOUSEWHEEL => {
            let delta = hiword(wparam as isize);
            let mut pt = POINT {
                x: loword(lparam),
                y: hiword(lparam),
            };
            ScreenToClient(hwnd, &mut pt);
            let shift = (GetKeyState(VK_SHIFT as i32) as u16 & 0x8000) != 0;
            APP.with(|cell| {
                if let Ok(mut opt) = cell.try_borrow_mut() {
                    if let Some(app) = opt.as_mut() {
                        let act = app.overlay.on_mouse_wheel(pt.x, pt.y, delta, shift);
                        app.handle_overlay_actions(vec![act]);
                    }
                }
            });
            return 0;
        }
        0x02E0 /* WM_DPICHANGED */ => {
            let new_dpi = (wparam & 0xFFFF) as u32;
            APP.with(|cell| {
                if let Ok(mut opt) = cell.try_borrow_mut() {
                    if let Some(app) = opt.as_mut() {
                        app.overlay.on_dpi_changed(new_dpi);
                        app.overlay.paint_now(&app.bindings);
                    }
                }
            });
            return 0;
        }
        WM_KEYDOWN if wparam == VK_ESCAPE as usize => {
            APP.with(|cell| {
                if let Ok(mut opt) = cell.try_borrow_mut() {
                    if let Some(app) = opt.as_mut() {
                        app.close_overlay_and_restore();
                    }
                }
            });
            return 0;
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn handle_settings_action(main_hwnd: HWND, act: SettingsAction) {
    match act {
        SettingsAction::None => {}
        SettingsAction::ToggleStartup => {
            let next = !get_start_with_windows();
            if !next && !confirm_disable_startup(main_hwnd) {
                return;
            }
            let hwnd_val = main_hwnd as usize;
            let relaunch = if next { Some(true) } else { None };
            set_start_with_windows_async(next, relaunch, move |did_relaunch| unsafe {
                PostMessageW(hwnd_val as HWND, WM_APP_STARTUP_DONE, 0, if did_relaunch { 1 } else { 0 });
            });
            APP.with(|cell| {
                if let Ok(mut opt) = cell.try_borrow_mut() {
                    if let Some(app) = opt.as_mut() {
                        app.invalidate_main();
                        app.refresh_settings_ui();
                    }
                }
            });
        }
        SettingsAction::ToggleRhiSync => {
            let next = !is_rhi_sync_enabled();
            diagnostics::record("settings", &format!("rhi_sync={next}"));
            apply_rhi_sync_toggle(main_hwnd, next);
        }
        SettingsAction::ToggleRhiAutoInstall => {
            let next = !is_rhi_auto_install_enabled();
            set_rhi_auto_install_enabled(next);
            diagnostics::record("settings", &format!("rhi_auto_install={next}"));
            APP.with(|cell| {
                if let Ok(mut opt) = cell.try_borrow_mut() {
                    if let Some(app) = opt.as_mut() {
                        if next {
                            app.start_sync();
                        }
                        app.refresh_settings_ui();
                    }
                }
            });
        }
        SettingsAction::ToggleAutoUpdate => {
            let next = !is_auto_update_enabled();
            set_auto_update_enabled(next);
            diagnostics::record("settings", &format!("auto_update={next}"));
            APP.with(|cell| {
                if let Ok(mut opt) = cell.try_borrow_mut() {
                    if let Some(app) = opt.as_mut() {
                        app.refresh_settings_ui();
                    }
                }
            });
        }
        SettingsAction::CopyLog => {
            let summary = APP.with(|cell| {
                let Ok(opt) = cell.try_borrow() else {
                    return String::new();
                };
                let Some(app) = opt.as_ref() else {
                    return String::new();
                };
                let inst = app.installed_flags.iter().filter(|&&v| v).count();
                let vis = (0..app.all_games.len())
                    .filter(|&i| app.exists_flags[i] && !app.hidden_flags[i])
                    .count();
                format!(
                    "admin={} rhi_sync={} rhi_connected={} games={} visible={} installed={} hdr={} nits={} scale={:.0}% dpi_scale={:.2}",
                    core::is_process_elevated(),
                    is_rhi_sync_enabled(),
                    app.rhi_connected,
                    app.all_games.len(),
                    vis,
                    inst,
                    app.overlay.is_hdr(),
                    app.overlay.hdr_nits.round() as i32,
                    app.overlay.user_scale * 100.0,
                    app.scale
                )
            });
            let report = diagnostics::copy_report(&summary);
            if diagnostics::copy_to_clipboard(main_hwnd, &report) {
                APP.with(|cell| {
                    if let Ok(mut opt) = cell.try_borrow_mut() {
                        if let Some(app) = opt.as_mut() {
                            app.settings.log_copied_at = Some(Instant::now());
                            app.refresh_settings_ui();
                        }
                    }
                });
                unsafe {
                    SetTimer(main_hwnd, TIMER_LOG_COPIED, 3000, None);
                }
            }
        }
        SettingsAction::OpenLogFolder => {
            diagnostics::open_log_folder();
        }
        SettingsAction::SetProfileOnRemove(mode) => {
            set_profile_on_remove_mode(mode);
            diagnostics::record("settings", &format!("profile_on_remove={mode}"));
            APP.with(|cell| {
                if let Ok(mut opt) = cell.try_borrow_mut() {
                    if let Some(app) = opt.as_mut() {
                        app.refresh_settings_ui();
                    }
                }
            });
        }
        SettingsAction::UpdateButton => {
            let mut start_timer = false;
            APP.with(|cell| {
                if let Ok(mut opt) = cell.try_borrow_mut() {
                    if let Some(app) = opt.as_mut() {
                        let phase = app.updater.phase();
                        if phase >= 3 {
                            return;
                        }
                        if app.updater.busy() && !app.updater.silent {
                            app.updater.cancel();
                            app.updater.status = "Cancelled".to_string();
                            unsafe {
                                KillTimer(main_hwnd, TIMER_UPDATE_PROGRESS);
                            }
                        } else if let Some(rel) = app.updater.available.clone() {
                            app.updater.start_download(main_hwnd, WM_APP_UPDATE_EVENT, rel);
                            start_timer = true;
                        } else {
                            set_last_update_check_unix(current_unix_secs());
                            app.updater.start_check(main_hwnd, WM_APP_UPDATE_EVENT, false);
                        }
                        app.refresh_settings_ui();
                    }
                }
            });
            if start_timer {
                unsafe {
                    SetTimer(main_hwnd, TIMER_UPDATE_PROGRESS, 80, None);
                }
            }
        }
    }
}

fn handle_update_event(main_hwnd: HWND) {
    let ev = APP.with(|cell| {
        let Ok(mut opt) = cell.try_borrow_mut() else { return None };
        opt.as_mut()?.updater.poll()
    });
    let Some(ev) = ev else { return };
    match ev {
        UpdateEvent::Checked { silent, release } => {
            if let Some(rel) = release {
                APP.with(|cell| {
                    if let Ok(mut opt) = cell.try_borrow_mut() {
                        if let Some(app) = opt.as_mut() {
                            app.updater.available = Some(rel.clone());
                            app.updater.status = format!("Version v{} is ready to install", rel.version);
                            app.invalidate_main();
                        }
                    }
                });
                if silent {
                    let can_popup = APP.with(|cell| {
                        let Ok(opt) = cell.try_borrow() else {
                            return false;
                        };
                        let Some(app) = opt.as_ref() else {
                            return false;
                        };
                        unsafe {
                            let vis = IsWindowVisible(main_hwnd) != 0;
                            let iconic = IsIconic(main_hwnd) != 0;
                            let fg = windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow();
                            vis && !iconic && !app.overlay.visible && fg == main_hwnd
                        }
                    });
                    if !can_popup {
                        return;
                    }
                    let body = format!(
                        "Anti-Deadzone Manager v{} is ready to install.\n\nInstalled version: v{}",
                        rel.version, APP_VERSION
                    );
                    let ans = dialog::show_dialog(
                        main_hwnd,
                        "Update available",
                        &body,
                        dialog::DialogIcon::Logo,
                        vec![
                            dialog::DialogButton { label: "Later", value: 0, primary: false, danger_hover: false },
                            dialog::DialogButton { label: "Update now", value: 1, primary: true, danger_hover: false },
                        ],
                        0,
                    );
                    if ans == 1 {
                        let mut search_vis: Option<(HWND, bool)> = None;
                        APP.with(|cell| {
                            if let Ok(mut opt) = cell.try_borrow_mut() {
                                if let Some(app) = opt.as_mut() {
                                    app.updater.start_download(main_hwnd, WM_APP_UPDATE_EVENT, rel);
                                    if let Some(vis) = app.set_page(ActivePage::Settings) {
                                        search_vis = Some((app.search_hwnd, vis));
                                    }
                                    app.refresh_settings_ui();
                                }
                            }
                        });
                        unsafe {
                            if let Some((sh, vis)) = search_vis {
                                sync_search_visibility(main_hwnd, sh, vis);
                            }
                            SetTimer(main_hwnd, TIMER_UPDATE_PROGRESS, 80, None);
                            reveal_main_window(main_hwnd);
                        }
                    }
                }
            } else if !silent {
                APP.with(|cell| {
                    if let Ok(mut opt) = cell.try_borrow_mut() {
                        if let Some(app) = opt.as_mut() {
                            app.updater.status = "You're on the latest version".to_string();
                            app.refresh_settings_ui();
                        }
                    }
                });
            }
        }
        UpdateEvent::Ready(staged) => {
            unsafe {
                KillTimer(main_hwnd, TIMER_UPDATE_PROGRESS);
            }
            let install_dir = std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(Path::to_path_buf));
            let applied = install_dir
                .ok_or_else(|| "Could not determine install folder.".to_string())
                .and_then(|dir| updater::apply_update(&dir, &staged));
            match applied {
                Ok(new_exe) => {
                    APP.with(|cell| {
                        if let Ok(mut opt) = cell.try_borrow_mut() {
                            if let Some(app) = opt.as_mut() {
                                app.flush_pending_writes();
                                app.really_exiting = true;
                            }
                        }
                    });
                    let mut spawned = false;
                    for _ in 0..5 {
                        if std::process::Command::new(&new_exe)
                            .arg("--wait-mutex")
                            .spawn()
                            .is_ok()
                        {
                            spawned = true;
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(100));
                    }
                    if spawned {
                        unsafe {
                            DestroyWindow(main_hwnd);
                        }
                    } else {
                        APP.with(|cell| {
                            if let Ok(mut opt) = cell.try_borrow_mut() {
                                if let Some(app) = opt.as_mut() {
                                    app.really_exiting = false;
                                    app.updater.cancel();
                                    app.updater.status =
                                        "Update installed — please restart the app".to_string();
                                    app.refresh_settings_ui();
                                }
                            }
                        });
                    }
                }
                Err(msg) => {
                    diagnostics::record("update", &format!("apply_err err={msg}"));
                    APP.with(|cell| {
                        if let Ok(mut opt) = cell.try_borrow_mut() {
                            if let Some(app) = opt.as_mut() {
                                app.updater.cancel();
                                app.updater.status = msg;
                                app.refresh_settings_ui();
                            }
                        }
                    });
                }
            }
        }
        UpdateEvent::Failed { silent, message } => {
            diagnostics::record("update", &format!("fail silent={silent} err={message}"));
            unsafe {
                KillTimer(main_hwnd, TIMER_UPDATE_PROGRESS);
            }
            if !silent {
                APP.with(|cell| {
                    if let Ok(mut opt) = cell.try_borrow_mut() {
                        if let Some(app) = opt.as_mut() {
                            app.updater.status = message;
                            app.refresh_settings_ui();
                        }
                    }
                });
            }
        }
    }
}

fn main() {
    std::panic::set_hook(Box::new(diagnostics::record_panic));

    // Handle zero-trace uninstaller invocation (`--uninstall`) BEFORE mutex/data-dir registration.
    if std::env::args().any(|a| a.eq_ignore_ascii_case("--uninstall")) {
        unsafe {
            SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        }
        let _gp = GdiplusGuard::init();
        let ans = dialog::show_dialog(
            std::ptr::null_mut(),
            "Uninstall Anti-Deadzone Manager",
            "Remove Anti-Deadzone Manager, all per-game proxy DLLs, startup task, shortcuts, and registry entries?\n\nYou can delete everything with zero trace or keep your saved game profiles (data\\profiles).",
            dialog::DialogIcon::Warning,
            vec![
                dialog::DialogButton { label: "Delete Everything", value: 1, primary: false, danger_hover: true },
                dialog::DialogButton { label: "Keep Profiles", value: 2, primary: false, danger_hover: false },
                dialog::DialogButton { label: "Cancel", value: 0, primary: false, danger_hover: false },
            ],
            0,
        );
        if ans == 1 {
            perform_full_uninstall(false);
        } else if ans == 2 {
            perform_full_uninstall(true);
        }
        return;
    }

    unsafe {
        // Single-instance mutex check BEFORE touching registry or migrating data.
        // When relaunching as Admin after enabling startup, --wait-mutex gives the exiting
        // non-Admin instance up to 3s to release the mutex cleanly.
        let mname = to_wide(r"Local\AntiDeadzone_SingleInstance");
        let wait_mutex = std::env::args().any(|a| a.eq_ignore_ascii_case("--wait-mutex"));
        let mut _mutex = std::ptr::null_mut();
        let max_tries = if wait_mutex { 160 } else { 1 };
        for i in 0..max_tries {
            _mutex = CreateMutexW(std::ptr::null(), 1, mname.as_ptr());
            if windows_sys::Win32::Foundation::GetLastError() != 183 /* ERROR_ALREADY_EXISTS */ {
                break;
            }
            if !_mutex.is_null() {
                windows_sys::Win32::Foundation::CloseHandle(_mutex);
                _mutex = std::ptr::null_mut();
            }
            if i + 1 == max_tries {
                if !std::env::args().any(|a| a.eq_ignore_ascii_case("--tray")) {
                    let cls = to_wide("AntiDeadzoneMainWnd");
                    let existing = FindWindowW(cls.as_ptr(), std::ptr::null());
                    if !existing.is_null() {
                        let mut pid: u32 = 0;
                        GetWindowThreadProcessId(existing, &mut pid);
                        if pid != 0 {
                            AllowSetForegroundWindow(pid);
                        }
                        PostMessageW(existing, WM_APP_RESTORE, 0, 0);
                    }
                }
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }

        core::publish_data_dir_reg();
        core::migrate_legacy_data();
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                updater::cleanup_old(dir);
            }
        }

        let tb_name = to_wide("TaskbarCreated");
        TASKBAR_CREATED_MSG.store(RegisterWindowMessageW(tb_name.as_ptr()), Ordering::Relaxed);

        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _gp = GdiplusGuard::init();

        let start_hidden = std::env::args().any(|a| a.eq_ignore_ascii_case("--tray"));
        let hinst = GetModuleHandleW(std::ptr::null());
        let app_icon = LoadIconW(hinst, 1usize as *const u16);
        let arrow = LoadCursorW(std::ptr::null_mut(), IDC_ARROW);

        let dpi = GetDpiForSystem().max(96);
        let scale = (dpi as f32 / 96.0).max(1.0);

        let main_cls = to_wide("AntiDeadzoneMainWnd");
        let ov_cls = to_wide("AntiDeadzoneOverlayWnd");

        let bg_brush = CreateSolidBrush(theme::SURFACE.to_colorref());
        RegisterClassExW(&WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(main_wnd_proc),
            hInstance: hinst,
            hIcon: app_icon,
            hIconSm: app_icon,
            hCursor: arrow,
            hbrBackground: bg_brush,
            lpszClassName: main_cls.as_ptr(),
            ..std::mem::zeroed()
        });
        RegisterClassExW(&WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(overlay_wnd_proc),
            hInstance: hinst,
            hIcon: app_icon,
            hIconSm: app_icon,
            hCursor: arrow,
            hbrBackground: bg_brush,
            lpszClassName: ov_cls.as_ptr(),
            ..std::mem::zeroed()
        });

        let main_w = pi(scale, 530);
        let main_h = pi(scale, 610);
        let scr_w = windows_sys::Win32::UI::WindowsAndMessaging::GetSystemMetrics(0);
        let scr_h = windows_sys::Win32::UI::WindowsAndMessaging::GetSystemMetrics(1);
        let main_x = (scr_w - main_w) / 2;
        let main_y = (scr_h - main_h) / 2;

        let main_title = to_wide("Anti-Deadzone Manager");
        let main_hwnd = CreateWindowExW(
            0,
            main_cls.as_ptr(),
            main_title.as_ptr(),
            0x00CF_0000 /* WS_OVERLAPPEDWINDOW */ | WS_CLIPCHILDREN,
            main_x,
            main_y,
            main_w,
            main_h,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinst,
            std::ptr::null(),
        );

        let dark = 1i32;
        DwmSetWindowAttribute(main_hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as *const _, 4);
        let round = DWMWCP_ROUND;
        DwmSetWindowAttribute(main_hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &round as *const _ as *const _, 4);
        let border = theme::BORDER.to_colorref();
        DwmSetWindowAttribute(main_hwnd, DWMWA_BORDER_COLOR, &border as *const _ as *const _, 4);
        SetWindowPos(
            main_hwnd,
            std::ptr::null_mut(),
            0,
            0,
            0,
            0,
            0x0020 /* SWP_FRAMECHANGED */ | 0x0002 /* SWP_NOMOVE */ | 0x0001 /* SWP_NOSIZE */ | SWP_NOZORDER | 0x0010 /* SWP_NOACTIVATE */,
        );
        // Allow TaskbarCreated & single-instance restore from unelevated Explorer/processes under UIPI.
        let tb_msg = TASKBAR_CREATED_MSG.load(Ordering::Relaxed);
        let _ = ChangeWindowMessageFilterEx(main_hwnd, WM_APP_RESTORE, MSGFLT_ALLOW, std::ptr::null_mut());
        if tb_msg != 0 {
            let _ = ChangeWindowMessageFilterEx(main_hwnd, tb_msg, MSGFLT_ALLOW, std::ptr::null_mut());
        }

        // Search box EDIT control
        let edit_cls = to_wide("EDIT");
        let search_hwnd = CreateWindowExW(
            0,
            edit_cls.as_ptr(),
            std::ptr::null(),
            WS_CHILD | WS_VISIBLE | ES_AUTOHSCROLL as u32,
            0,
            0,
            100,
            20,
            main_hwnd,
            SEARCH_CTRL_ID as _,
            hinst,
            std::ptr::null(),
        );
        let font_h = -((9.5 * dpi as f32 / 72.0).round() as i32);
        let face = to_wide("Segoe UI");
        let search_font = CreateFontW(font_h, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr());
        SendMessageW(search_hwnd, WM_SETFONT, search_font as usize, 1);
        let orig_search = SetWindowLongPtrW(search_hwnd, GWLP_WNDPROC, search_edit_proc as *const () as isize);
        ORIG_SEARCH_PROC.with(|c| {
            *c.borrow_mut() = Some(std::mem::transmute(orig_search));
        });
        let search_brush = CreateSolidBrush(theme::SEARCH_BG.to_colorref());

        // Overlay window
        let mut overlay = OverlayState::new(scale);
        let ov_hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED | 0x0800_0000 /* WS_EX_NOACTIVATE */,
            ov_cls.as_ptr(),
            main_title.as_ptr(),
            WS_POPUP | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            overlay.width,
            overlay.height,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinst,
            std::ptr::null(),
        );
        overlay.hwnd = ov_hwnd;
        overlay.edit_hwnd = CreateWindowExW(
            0,
            edit_cls.as_ptr(),
            std::ptr::null(),
            WS_CHILD | ES_AUTOHSCROLL as u32 | ES_RIGHT as u32,
            0,
            0,
            40,
            18,
            ov_hwnd,
            EDIT_VAL_CTRL_ID as _,
            hinst,
            std::ptr::null(),
        );
        let orig = SetWindowLongPtrW(overlay.edit_hwnd, GWLP_WNDPROC, inline_edit_proc as *const () as isize);
        ORIG_EDIT_PROC.with(|c| {
            *c.borrow_mut() = Some(std::mem::transmute(orig));
        });
        overlay.ensure_edit_font(dpi);
        overlay.init_dwm();
        overlay.load_pos_or_default();

        let mapping = MappingState::new();
        let settings = SettingsState::new();

        let bindings = ControllerBindings::load();
        // Tray icon
        let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = main_hwnd;
        nid.uID = 1;
        nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
        nid.uCallbackMessage = WM_APP_TRAY;
        nid.hIcon = app_icon;
        let tip = to_wide(&AppState::tray_tooltip_for(&bindings));
        let tip_len = tip.len().min(nid.szTip.len().saturating_sub(1));
        nid.szTip[..tip_len].copy_from_slice(&tip[..tip_len]);
        let tray_added = Shell_NotifyIconW(NIM_ADD, &nid) != 0;
        let want_default_hk = wants_default_hotkey(&bindings);
        let hotkey_ok = if want_default_hk {
            RegisterHotKey(main_hwnd, HOTKEY_ID, MOD_CONTROL | MOD_ALT | MOD_NOREPEAT, VK_D) != 0
        } else {
            false
        };
        let fg_hook = SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            std::ptr::null_mut(),
            Some(fg_event_proc),
            0,
            0,
            WINEVENT_OUTOFCONTEXT,
        );

        let mut app = AppState {
            main_hwnd,
            app_icon,
            search_hwnd,
            search_brush,
            search_font,
            scale,
            width: main_w,
            height: main_h,
            maximized: false,
            active_page: ActivePage::Games,
            all_games: Vec::new(),
            filtered_indices: Vec::new(),
            hidden_rhi_indices: Vec::new(),
            hidden_has_profile: Vec::new(),
            installed_flags: Vec::new(),
            exists_flags: Vec::new(),
            has_profile_flags: Vec::new(),
            anticheat_flags: Vec::new(),
            hidden_flags: Vec::new(),
            last_played_ts: Vec::new(),
            sort_mode: sort_mode(),
            ac_cache: std::collections::HashMap::new(),
            rhi_connected: is_rhi_sync_enabled() && is_rhi_connected(),
            awacy_cache: None,
            dxvk_bl_cache: None,
            vac_map_cache: None,
            search_text: String::new(),
            scroll_offset: 0,
            content_height: 0,
            hidden_scroll_offset: 0,
            hidden_selected_row: -1,
            hidden_bottom_focus: false,
            dragging_scroll: false,
            scroll_drag_start_y: 0,
            scroll_drag_start_off: 0,
            hover_id: -1,
            selected_row: -1,
            row_btn_focus: 0,
            bottom_focus: 0,
            multi_selected: std::collections::HashSet::new(),
            selection_anchor: None,
            drag_select_start: None,
            drag_selecting: false,
            drag_select_ctrl: false,
            drag_select_base: Vec::new(),
            drag_last_y: 0,
            drag_scroll_timer: false,
            tracking_mouse: false,
            selected_by_mouse: false,
            last_mouse_pos: (-99999, -99999),
            shortcut_key_rect: std::cell::Cell::new(RectF::new(0.0, 0.0, 0.0, 0.0)),
            shortcut_pad_rect: std::cell::Cell::new(RectF::new(0.0, 0.0, 0.0, 0.0)),
            rhi_status_rect: std::cell::Cell::new(RectF::new(0.0, 0.0, 0.0, 0.0)),
            capturing_toggle: None,
            cap_combo: 0,
            cap_keys: Vec::new(),
            cap_keys_mods: 0,
            overlay,
            overlay_from_manager: false,
            overlay_session_game: None,
            overlay_session_pid: 0,
            anim_gen_atomic: Arc::new(AtomicU64::new(0)),
            mapping,
            settings,
            updater: UpdateTask::default(),
            bindings,
            controller: ControllerNav::new(),
            ctrl_interval_ms: 0,
            input_block: InputBlockFlag::new(),
            release_ab_guard: false,
            last_game_hwnd: std::ptr::null_mut(),
            hotkey_ok,
            user_hotkey_ok: false,
            fg_hook,
            sync_busy: false,
            sync_queued: false,
            sync_gen: 0,
            sync_rx: None,
            pending_retries: 0,
            pending_cfg: None,
            pending_hdr_nits: None,
            pending_overlay_scale: None,
            cached_canvas: RefCell::new(None),
            last_overlay_miss_rescan: None,
            really_exiting: false,
            tray_added,
            tray_retry_left: if tray_added { 0 } else { 30 },
        };
        app.layout_search();
        app.sync_user_hotkey();

        APP.with(|cell| {
            *cell.borrow_mut() = Some(app);
        });
        if !tray_added {
            SetTimer(main_hwnd, TIMER_TRAY_RETRY, 1500, None);
        }

        diagnostics::record(
            "startup",
            &format!(
                "v{APP_VERSION} tray={start_hidden} tray_ok={tray_added} admin={} dpi={dpi} hotkey_ok={hotkey_ok} rhi_sync={}",
                core::is_process_elevated(),
                is_rhi_sync_enabled()
            ),
        );
        if is_rhi_sync_enabled() {
            spawn_rhi_watcher(main_hwnd);
        }

        if !start_hidden {
            // Paint 100% of the initial frame while DWM-cloaked BEFORE kicking off sync I/O.
            reveal_main_window(main_hwnd);
            APP.with(|cell| {
                if let Ok(mut opt) = cell.try_borrow_mut() {
                    if let Some(app) = opt.as_mut() {
                        app.start_sync();
                        app.maybe_auto_check_updates();
                    }
                }
            });
        } else {
            APP.with(|cell| {
                if let Ok(mut opt) = cell.try_borrow_mut() {
                    if let Some(app) = opt.as_mut() {
                        app.start_sync();
                    }
                }
            });
        }

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        APP.with(|cell| {
            *cell.borrow_mut() = None;
        });
        diagnostics::record("shutdown", "clean");
        diagnostics::flush_to_disk();
    }
}

#[cfg(test)]
mod main_tests {
    use super::*;

    #[test]
    fn wants_default_hotkey_respects_custom_shortcuts() {
        let def = ControllerBindings::default();
        assert!(wants_default_hotkey(&def));

        let mut custom_key = ControllerBindings::default();
        custom_key.set_key(bindings::PadAction::ToggleOverlay, 191); // '/'
        assert!(!wants_default_hotkey(&custom_key));

        let mut custom_chord = ControllerBindings::default();
        custom_chord.set_key_chord(bindings::PadAction::ToggleOverlay, vec![0x11, 0x4F]); // Ctrl+O
        assert!(!wants_default_hotkey(&custom_chord));

        let mut explicit_default = ControllerBindings::default();
        explicit_default.set_key(bindings::PadAction::ToggleOverlay, (3 << 16) | VK_D);
        assert!(wants_default_hotkey(&explicit_default));

        let mut custom_pad = ControllerBindings::default();
        custom_pad.toggle_overlay = bindings::pad_mask::LEFT_SHOULDER | bindings::pad_mask::RIGHT_SHOULDER;
        assert!(wants_default_hotkey(&custom_pad)); // controller binding is independent of Ctrl+Alt+D

        let mut unbound = ControllerBindings::default();
        unbound.toggle_overlay = 0;
        unbound.set_key(bindings::PadAction::ToggleOverlay, 0);
        assert!(!wants_default_hotkey(&unbound));
    }

    #[test]
    fn sort_modes_order_games_correctly() {
        let names_lc: Vec<String> = ["zelda", "alpha", "middle", "beta"]
            .into_iter()
            .map(String::from)
            .collect();
        let exists = vec![true, true, false, false];
        let last_played = vec![300, 100, 0, 500];

        let run = |mode: u8| {
            let mut idxs = vec![0, 1, 2, 3];
            sort_indices_by_mode(&mut idxs, mode, &names_lc, &exists, &last_played);
            idxs
        };

        assert_eq!(run(0), vec![1, 3, 2, 0]); // Default: Name A-Z
        assert_eq!(run(1), vec![0, 2, 3, 1]); // Name Z-A
        assert_eq!(run(2), vec![1, 0, 3, 2]); // Game installed on disk first (Alpha, Zelda) -> uninstalled (Beta, Middle)
        assert_eq!(run(3), vec![3, 2, 1, 0]); // Game not installed first (Beta, Middle) -> installed (Alpha, Zelda)
        assert_eq!(run(4), vec![3, 0, 1, 2]); // Recently played: 500, 300, 100, 0
        assert_eq!(run(5), vec![2, 1, 0, 3]); // Least recent: 0, 100, 300, 500
    }

    #[test]
    fn tray_tooltip_reflects_bound_and_unbound_shortcuts() {
        let def = ControllerBindings::default();
        let tip_def = AppState::tray_tooltip_for(&def);
        assert!(tip_def.starts_with("Anti-Deadzone Manager ("), "got: {tip_def}");
        assert!(tip_def.contains("Ctrl + Alt + D"), "got: {tip_def}");

        let mut unbound = ControllerBindings::default();
        unbound.toggle_overlay = 0;
        unbound.set_key(bindings::PadAction::ToggleOverlay, 0);
        assert_eq!(AppState::tray_tooltip_for(&unbound), "Anti-Deadzone Manager");
    }
}
