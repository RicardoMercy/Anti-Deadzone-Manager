#![cfg_attr(not(test), windows_subsystem = "windows")]

mod core {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    pub fn to_wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(Some(0)).collect()
    }
}

mod gfx;

use core::to_wide;
use gfx::{theme, Canvas, GdiplusGuard, HAlign, RectF, Rgb};
use std::cell::RefCell;
use std::ffi::c_void;
use std::fs;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateFontW, CreateSolidBrush, DeleteObject, EndPaint, InvalidateRect,
    SetBkColor, SetTextColor, UpdateWindow, HDC, PAINTSTRUCT, SRCCOPY,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_DWORD, REG_SZ,
};
use windows_sys::Win32::UI::HiDpi::{
    GetDpiForSystem, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
    VK_ESCAPE, VK_RETURN,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    FindWindowW, GetCursorPos, GetMessageW, GetSystemMetrics, GetWindowRect, GetWindowTextW,
    IsWindow, LoadCursorW, LoadIconW, PostMessageW, PostQuitMessage, RegisterClassExW,
    SendMessageW, SetWindowLongPtrW, SetWindowPos, SetWindowTextW, ShowWindow, TranslateMessage,
    CS_HREDRAW, CS_VREDRAW, ES_AUTOHSCROLL, GWLP_WNDPROC, IDC_ARROW, SWP_NOZORDER, SW_MINIMIZE,
    SW_SHOW, WM_CHAR, WM_CLOSE, WM_COMMAND, WM_CTLCOLOREDIT, WM_DESTROY, WM_KEYDOWN,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WM_SETFONT, WNDCLASSEXW, WS_CHILD,
    WS_CLIPCHILDREN, WS_POPUP, WS_VISIBLE,
};

include!(concat!(env!("OUT_DIR"), "/payload_meta.rs"));

const COMPRESS_ALGORITHM_LZMS: u32 = 5;

#[link(name = "cabinet")]
extern "system" {
    fn CreateDecompressor(
        algorithm: u32,
        allocation_routines: *const c_void,
        decompressor_handle: *mut isize,
    ) -> i32;
    fn Decompress(
        decompressor_handle: isize,
        compressed_data: *const u8,
        compressed_data_size: usize,
        uncompressed_buffer: *mut u8,
        uncompressed_buffer_size: usize,
        uncompressed_data_size: *mut usize,
    ) -> i32;
    fn CloseDecompressor(decompressor_handle: isize) -> i32;
}

fn decompress_payload() -> Result<Vec<u8>, String> {
    let total: usize = PAYLOAD_LENS.iter().sum();
    unsafe {
        let mut dh: isize = 0;
        if CreateDecompressor(COMPRESS_ALGORITHM_LZMS, std::ptr::null(), &mut dh) == 0 || dh == 0 {
            return Err("Failed to initialize LZMS decompressor.".to_string());
        }
        let mut out = vec![0u8; total];
        let mut out_len: usize = 0;
        let ok = Decompress(
            dh,
            PAYLOAD_LZMS.as_ptr(),
            PAYLOAD_LZMS.len(),
            out.as_mut_ptr(),
            out.len(),
            &mut out_len,
        );
        CloseDecompressor(dh);
        if ok == 0 || out_len != total {
            return Err("Failed to decompress installer payload.".to_string());
        }
        Ok(out)
    }
}

fn slice_payload(raw: &[u8]) -> [&[u8]; 9] {
    let mut off = 0usize;
    PAYLOAD_LENS.map(|len| {
        let s = &raw[off..off + len];
        off += len;
        s
    })
}

const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
const DWMWA_BORDER_COLOR: u32 = 34;
const DWMWCP_ROUND: i32 = 2;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const STARTUP_TASK_NAME: &str = "Anti-Deadzone Manager";
const RUN_KEY_PATH: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE_NAME: &str = "Anti-Deadzone Manager";
const UNINSTALL_KEY_PATH: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Anti-Deadzone Manager";
const PATH_CTRL_ID: isize = 3001;
const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_CAPTURECHANGED: u32 = 0x0215;
const WM_APP_INSTALL_DONE: u32 = 0x8001;
const WM_APP_QUIT: u32 = 0x8008;

static INSTALL_RESULT: Mutex<Option<Result<(PathBuf, String), String>>> = Mutex::new(None);

#[repr(C)]
struct BrowseInfoW {
    hwnd_owner: HWND,
    pidl_root: *mut c_void,
    psz_display_name: *mut u16,
    lpsz_title: *const u16,
    ul_flags: u32,
    lpfn: *const c_void,
    l_param: LPARAM,
    i_image: i32,
}

#[repr(C)]
struct ShellExecuteInfoW {
    cb_size: u32,
    f_mask: u32,
    hwnd: HWND,
    lp_verb: *const u16,
    lp_file: *const u16,
    lp_parameters: *const u16,
    lp_directory: *const u16,
    n_show: i32,
    h_inst_app: isize,
    lp_id_list: *mut c_void,
    lp_class: *const u16,
    hkey_class: isize,
    dw_hot_key: u32,
    h_icon_or_monitor: isize,
    h_process: isize,
}

#[link(name = "shell32")]
extern "system" {
    fn SHBrowseForFolderW(lpbi: *mut BrowseInfoW) -> *mut c_void;
    fn SHGetPathFromIDListW(pidl: *const c_void, psz_path: *mut u16) -> i32;
    fn ShellExecuteExW(p_exec_info: *mut ShellExecuteInfoW) -> i32;
}

#[link(name = "user32")]
extern "system" {
    fn EnableWindow(hwnd: HWND, b_enable: i32) -> i32;
}

#[link(name = "ole32")]
extern "system" {
    fn CoInitializeEx(pv_reserved: *mut c_void, dw_co_init: u32) -> i32;
    fn CoTaskMemFree(pv: *mut c_void);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Ready,
    Installing,
    Done,
}

struct SetupState {
    hwnd: HWND,
    path_hwnd: HWND,
    edit_brush: *mut c_void,
    edit_font: *mut c_void,
    scale: f32,
    width: i32,
    height: i32,

    install_dir: String,
    existing_install: Option<PathBuf>,
    installed_exe: Option<PathBuf>,
    desktop_shortcut: bool,
    startup_enabled: bool,
    rhi_sync: bool,
    rhi_sync_touched: bool,
    phase: Phase,

    status_text: String,
    status_color: Rgb,
    hover_id: i32, // 1 min, 2 close, 3 browse, 4 install/launch, 5 cancel/close, 6 desktop toggle, 7 startup toggle, 8 uninstall, 9 rhi sync toggle
    tracking_mouse: bool,
    dragging: bool,
    drag_start: POINT,
}

thread_local! {
    static SETUP: RefCell<Option<SetupState>> = const { RefCell::new(None) };
    static ORIG_PATH_PROC: RefCell<Option<unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT>> = const { RefCell::new(None) };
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

fn encode_ps_utf16_b64(script: &str) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut bytes = Vec::with_capacity(script.len() * 2);
    for u in script.encode_utf16() {
        bytes.extend_from_slice(&u.to_le_bytes());
    }
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 { TABLE[((n >> 6) & 63) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { TABLE[(n & 63) as usize] as char } else { '=' });
    }
    out
}

fn read_reg_sz(sub: &str, name: &str) -> Option<String> {
    unsafe {
        let mut hkey: HKEY = std::ptr::null_mut();
        let sub_w = to_wide(sub);
        if RegOpenKeyExW(HKEY_CURRENT_USER, sub_w.as_ptr(), 0, KEY_READ, &mut hkey) != 0 {
            return None;
        }
        let name_w = to_wide(name);
        let mut typ = 0u32;
        let mut sz = 0u32;
        if RegQueryValueExW(hkey, name_w.as_ptr(), std::ptr::null(), &mut typ, std::ptr::null_mut(), &mut sz) != 0
            || sz < 2
        {
            RegCloseKey(hkey);
            return None;
        }
        let mut buf = vec![0u16; (sz as usize).div_ceil(2)];
        let ok = RegQueryValueExW(hkey, name_w.as_ptr(), std::ptr::null(), &mut typ, buf.as_mut_ptr() as *mut u8, &mut sz);
        RegCloseKey(hkey);
        if ok != 0 {
            return None;
        }
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let s = String::from_utf16_lossy(&buf[..len]).trim().to_string();
        if s.is_empty() { None } else { Some(s) }
    }
}

fn default_install_dir() -> String {
    if let Some(loc) = read_reg_sz(UNINSTALL_KEY_PATH, "InstallLocation") {
        if Path::new(&loc).is_dir() {
            return loc;
        }
    }
    if let Some(data_dir) = read_reg_sz(r"Software\AntiDeadzone", "DataDir") {
        let p = Path::new(&data_dir);
        if p.file_name().is_some_and(|n| n.eq_ignore_ascii_case("data")) {
            if let Some(parent) = p.parent() {
                if parent.is_dir() {
                    return parent.to_string_lossy().into_owned();
                }
            }
        }
    }
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Programs"));
    base.join("Programs")
        .join("Anti-Deadzone Manager")
        .to_string_lossy()
        .into_owned()
}

fn ready_status_text(existing: bool) -> &'static str {
    if existing {
        "Existing installation found — ready to update or uninstall"
    } else {
        "Ready to install"
    }
}

fn existing_exe(dir_str: &str) -> Option<PathBuf> {
    let trimmed = dir_str.trim().trim_matches('"');
    if trimmed.is_empty() {
        return None;
    }
    let p = PathBuf::from(trimmed).join("Anti-Deadzone Manager.exe");
    if p.is_file() { Some(p) } else { None }
}

fn run_ps_hidden(script: &str) -> bool {
    let enc = encode_ps_utf16_b64(script);
    Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-EncodedCommand", &enc])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn set_reg_sz(sub: &str, name: &str, value: &str) {
    unsafe {
        let mut hkey: HKEY = std::ptr::null_mut();
        let sub_w = to_wide(sub);
        let mut disp = 0u32;
        if RegCreateKeyExW(
            HKEY_CURRENT_USER,
            sub_w.as_ptr(),
            0,
            std::ptr::null(),
            0,
            KEY_WRITE,
            std::ptr::null(),
            &mut hkey,
            &mut disp,
        ) == 0
        {
            let name_w = to_wide(name);
            let val_w = to_wide(value);
            RegSetValueExW(
                hkey,
                name_w.as_ptr(),
                0,
                REG_SZ,
                val_w.as_ptr() as *const u8,
                (val_w.len() * 2) as u32,
            );
            RegCloseKey(hkey);
        }
    }
}

fn set_reg_dword(sub: &str, name: &str, value: u32) {
    unsafe {
        let mut hkey: HKEY = std::ptr::null_mut();
        let sub_w = to_wide(sub);
        let mut disp = 0u32;
        if RegCreateKeyExW(
            HKEY_CURRENT_USER,
            sub_w.as_ptr(),
            0,
            std::ptr::null(),
            0,
            KEY_WRITE,
            std::ptr::null(),
            &mut hkey,
            &mut disp,
        ) == 0
        {
            let name_w = to_wide(name);
            RegSetValueExW(
                hkey,
                name_w.as_ptr(),
                0,
                REG_DWORD,
                &value as *const u32 as *const u8,
                4,
            );
            RegCloseKey(hkey);
        }
    }
}

fn clear_run_key() {
    unsafe {
        let mut hkey: HKEY = std::ptr::null_mut();
        let sub_w = to_wide(RUN_KEY_PATH);
        if RegOpenKeyExW(HKEY_CURRENT_USER, sub_w.as_ptr(), 0, KEY_WRITE, &mut hkey) == 0 {
            let name_w = to_wide(RUN_VALUE_NAME);
            RegDeleteValueW(hkey, name_w.as_ptr());
            RegCloseKey(hkey);
        }
    }
}

fn register_uninstall_entry(exe: &Path, dir: &Path) {
    let exe_s = exe.to_string_lossy();
    let dir_s = dir.to_string_lossy();
    let total_kb = (PAYLOAD_LENS.iter().sum::<usize>() / 1024).max(1) as u32;
    set_reg_sz(UNINSTALL_KEY_PATH, "DisplayName", "Anti-Deadzone Manager");
    set_reg_sz(UNINSTALL_KEY_PATH, "DisplayIcon", &format!("{exe_s},0"));
    set_reg_sz(UNINSTALL_KEY_PATH, "DisplayVersion", env!("CARGO_PKG_VERSION"));
    set_reg_sz(UNINSTALL_KEY_PATH, "Publisher", "Anti-Deadzone Manager");
    set_reg_sz(UNINSTALL_KEY_PATH, "InstallLocation", &dir_s);
    set_reg_sz(UNINSTALL_KEY_PATH, "UninstallString", &format!("\"{exe_s}\" --uninstall"));
    set_reg_dword(UNINSTALL_KEY_PATH, "NoModify", 1);
    set_reg_dword(UNINSTALL_KEY_PATH, "NoRepair", 1);
    set_reg_dword(UNINSTALL_KEY_PATH, "EstimatedSize", total_kb);
}

fn browse_folder(owner: HWND) -> Option<String> {
    unsafe {
        let mut display = [0u16; 260];
        let title = to_wide("Choose installation folder for Anti-Deadzone Manager");
        let mut bi: BrowseInfoW = std::mem::zeroed();
        bi.hwnd_owner = owner;
        bi.psz_display_name = display.as_mut_ptr();
        bi.lpsz_title = title.as_ptr();
        // BIF_RETURNONLYFSDIRS (0x1) | BIF_EDITBOX (0x10) | BIF_NEWDIALOGSTYLE (0x40)
        bi.ul_flags = 0x0001 | 0x0010 | 0x0040;
        let pidl = SHBrowseForFolderW(&mut bi);
        if pidl.is_null() {
            return None;
        }
        let mut path_buf = [0u16; 1024];
        let ok = SHGetPathFromIDListW(pidl, path_buf.as_mut_ptr());
        CoTaskMemFree(pidl);
        if ok == 0 {
            return None;
        }
        let len = path_buf.iter().position(|&c| c == 0).unwrap_or(0);
        if len == 0 {
            return None;
        }
        let chosen = String::from_utf16_lossy(&path_buf[..len]);
        let p = Path::new(&chosen);
        let tail = p
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_lowercase();
        if tail.contains("antideadzone") || tail.contains("anti-deadzone") {
            Some(chosen)
        } else {
            Some(p.join("Anti-Deadzone Manager").to_string_lossy().into_owned())
        }
    }
}

fn read_rhi_sync_setting(data_dir: &Path) -> bool {
    let Ok(text) = fs::read_to_string(data_dir.join("settings.json")) else {
        return true;
    };
    let compact: String = text
        .trim_start_matches('\u{feff}')
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    !compact.contains("\"rhi_sync\":false")
}

/// Updates or inserts `"rhi_sync": true/false` in `<data_dir>\settings.json` while preserving existing keys.
fn write_rhi_sync_setting(data_dir: &Path, enabled: bool) {
    let _ = fs::create_dir_all(data_dir);
    let path = data_dir.join("settings.json");
    let val = if enabled { "true" } else { "false" };
    let existing = fs::read_to_string(&path).unwrap_or_default();
    let trimmed = existing.trim_start_matches('\u{feff}').trim();

    let updated = if trimmed.starts_with('{') && trimmed.ends_with('}') {
        let inner = trimmed[1..trimmed.len() - 1].trim();
        let is_rhi_sync_field = |s: &str| {
            s.strip_prefix("\"rhi_sync\"")
                .is_some_and(|rest| rest.trim_start().starts_with(':'))
        };
        let mut fields: Vec<String> = Vec::new();
        let mut found = false;
        let mut start = 0usize;
        let mut in_str = false;
        let mut esc = false;
        let mut depth = 0i32;
        for (i, ch) in inner.char_indices() {
            if in_str {
                if esc {
                    esc = false;
                } else if ch == '\\' {
                    esc = true;
                } else if ch == '"' {
                    in_str = false;
                }
            } else {
                match ch {
                    '"' => in_str = true,
                    '{' | '[' => depth += 1,
                    '}' | ']' => depth -= 1,
                    ',' if depth == 0 => {
                        let part = inner[start..i].trim();
                        if !part.is_empty() {
                            if is_rhi_sync_field(part) {
                                fields.push(format!("\"rhi_sync\": {val}"));
                                found = true;
                            } else {
                                fields.push(part.to_string());
                            }
                        }
                        start = i + 1;
                    }
                    _ => {}
                }
            }
        }
        let tail = inner[start..].trim();
        if !tail.is_empty() {
            if is_rhi_sync_field(tail) {
                fields.push(format!("\"rhi_sync\": {val}"));
                found = true;
            } else {
                fields.push(tail.to_string());
            }
        }
        if !found {
            fields.push(format!("\"rhi_sync\": {val}"));
        }
        format!("{{\n  {}\n}}\n", fields.join(",\n  "))
    } else {
        format!("{{\n  \"rhi_sync\": {val}\n}}\n")
    };
    let tmp = path.with_file_name(format!("settings.json.adz-tmp-{}", std::process::id()));
    if fs::write(&tmp, updated).is_ok() {
        if fs::rename(&tmp, &path).is_err() {
            let _ = fs::remove_file(&tmp);
        }
    } else {
        let _ = fs::remove_file(&tmp);
    }
}

fn perform_install(
    dir_str: &str,
    desktop_shortcut: bool,
    startup_enabled: bool,
    rhi_sync: bool,
) -> Result<(PathBuf, String), String> {
    let trimmed = dir_str.trim().trim_matches('"');
    if trimmed.is_empty() {
        return Err("Please choose an installation folder.".to_string());
    }
    let dir = PathBuf::from(trimmed);
    let dlls_dir = dir.join("dlls");
    let data_dir = dir.join("data");
    fs::create_dir_all(&dlls_dir).map_err(|e| format!("Could not create folder: {e}"))?;
    fs::create_dir_all(data_dir.join("profiles"))
        .map_err(|e| format!("Could not create data folder: {e}"))?;

    let exe_path = dir.join("Anti-Deadzone Manager.exe");
    // Gracefully close any running instance first so the tray icon cleans up and pending settings flush.
    unsafe {
        let cls = to_wide("AntiDeadzoneMainWnd");
        let existing = FindWindowW(cls.as_ptr(), std::ptr::null());
        if !existing.is_null() {
            PostMessageW(existing, WM_APP_QUIT, 0, 0);
            for _ in 0..20 {
                std::thread::sleep(std::time::Duration::from_millis(40));
                if IsWindow(existing) == 0 {
                    break;
                }
            }
        }
    }
    let exe_esc = exe_path.to_string_lossy().replace('\'', "''");
    let _ = run_ps_hidden(&format!(
        "$procs = Get-Process -Name 'Anti-Deadzone Manager','AntiDeadzone' -ErrorAction SilentlyContinue | \
         Where-Object {{ $_.Path -eq '{exe_esc}' -or $_.ProcessName -eq 'AntiDeadzone' }}; \
         foreach ($p in $procs) {{ try {{ $null = $p.CloseMainWindow(); if (-not $p.WaitForExit(600)) {{ Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue }} }} catch {{}} }}"
    ));

    let write_file = |path: &Path, bytes: &[u8]| -> Result<(), String> {
        for attempt in 0..10 {
            match fs::write(path, bytes) {
                Ok(()) => return Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied && attempt < 9 => {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                Err(e) => {
                    return Err(if e.kind() == std::io::ErrorKind::PermissionDenied {
                        "File is locked or requires Admin. Quit Anti-Deadzone Manager from tray and retry.".to_string()
                    } else {
                        format!("Failed writing {}: {e}", path.file_name().unwrap_or_default().to_string_lossy())
                    });
                }
            }
        }
        Err("File is locked or requires Admin. Quit Anti-Deadzone Manager from tray and retry.".to_string())
    };

    let raw_payload = decompress_payload()?;
    let [app_exe, dll_x64, dll_x86, dll_wgi_x64, dll_wgi_x86, dll_di8_x64, dll_di8_x86, dll_910_x64, dll_910_x86] = slice_payload(&raw_payload);

    write_file(&exe_path, app_exe)?;
    let _ = fs::remove_file(dir.join("AntiDeadzone.exe"));
    write_file(&dlls_dir.join("AntiDeadzone.x64.dll"), dll_x64)?;
    write_file(&dlls_dir.join("AntiDeadzone.x86.dll"), dll_x86)?;
    write_file(&dlls_dir.join("AntiDeadzone.WGI.x64.dll"), dll_wgi_x64)?;
    write_file(&dlls_dir.join("AntiDeadzone.WGI.x86.dll"), dll_wgi_x86)?;
    write_file(&dlls_dir.join("AntiDeadzone.DInput8.x64.dll"), dll_di8_x64)?;
    write_file(&dlls_dir.join("AntiDeadzone.DInput8.x86.dll"), dll_di8_x86)?;
    write_file(&dlls_dir.join("AntiDeadzone.XInput910.x64.dll"), dll_910_x64)?;
    write_file(&dlls_dir.join("AntiDeadzone.XInput910.x86.dll"), dll_910_x86)?;

    // Register centralized data dir + Windows Apps & Features Uninstall entry.
    set_reg_sz(
        r"Software\AntiDeadzone",
        "DataDir",
        &data_dir.to_string_lossy(),
    );
    register_uninstall_entry(&exe_path, &dir);
    write_rhi_sync_setting(&data_dir, rhi_sync);

    // Combine shortcuts + Scheduled Task into ONE fast PowerShell call (eliminates 5x startup cost).
    let mut ps_parts: Vec<String> = Vec::new();
    let tgt_esc = exe_path.to_string_lossy().replace('\'', "''");
    let wd_esc = dir.to_string_lossy().replace('\'', "''");
    ps_parts.push("$ws = New-Object -ComObject WScript.Shell;".to_string());

    if let Some(appdata) = std::env::var_os("APPDATA") {
        let sm_dir = PathBuf::from(appdata)
            .join("Microsoft")
            .join("Windows")
            .join("Start Menu")
            .join("Programs");
        let _ = fs::create_dir_all(&sm_dir);
        let lnk = sm_dir.join("Anti-Deadzone Manager.lnk").to_string_lossy().replace('\'', "''");
        ps_parts.push(format!(
            "$s=$ws.CreateShortcut('{lnk}');$s.TargetPath='{tgt_esc}';$s.WorkingDirectory='{wd_esc}';$s.IconLocation='{tgt_esc},0';$s.Description='Anti-Deadzone Manager';$s.Save();"
        ));
        let _ = fs::remove_file(sm_dir.join("AntiDeadzone Manager.lnk"));
    }

    if desktop_shortcut {
        if let Some(profile) = std::env::var_os("USERPROFILE") {
            let desk = PathBuf::from(profile).join("Desktop");
            if desk.is_dir() {
                let lnk = desk.join("Anti-Deadzone Manager.lnk").to_string_lossy().replace('\'', "''");
                ps_parts.push(format!(
                    "$s=$ws.CreateShortcut('{lnk}');$s.TargetPath='{tgt_esc}';$s.WorkingDirectory='{wd_esc}';$s.IconLocation='{tgt_esc},0';$s.Description='Anti-Deadzone Manager';$s.Save();"
                ));
                let _ = fs::remove_file(desk.join("AntiDeadzone Manager.lnk"));
            }
        }
    }

    let note = if startup_enabled {
        let task_s = STARTUP_TASK_NAME.replace('\'', "''");
        ps_parts.push(format!(
            "$a=New-ScheduledTaskAction -Execute '{tgt_esc}' -Argument '--tray' -WorkingDirectory '{wd_esc}';\
             $t=New-ScheduledTaskTrigger -AtLogOn -User $env:USERNAME;\
             $p=New-ScheduledTaskPrincipal -UserId $env:USERNAME -LogonType Interactive -RunLevel Highest;\
             $s=New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit ([TimeSpan]::Zero);\
             Register-ScheduledTask -TaskName '{task_s}' -Action $a -Trigger $t -Principal $p -Settings $s -Force | Out-Null;\
             if (Get-ScheduledTask -TaskName '{task_s}' -ErrorAction SilentlyContinue) {{ exit 0 }} else {{ exit 1 }}"
        ));
        if run_ps_hidden(&ps_parts.join(" ")) {
            clear_run_key();
            "Installed with Admin startup ready."
        } else {
            set_reg_sz(RUN_KEY_PATH, RUN_VALUE_NAME, &format!("\"{}\" --tray", exe_path.display()));
            "Installed (standard startup enabled)."
        }
    } else {
        let task_s = STARTUP_TASK_NAME.replace('\'', "''");
        ps_parts.push(format!(
            "Unregister-ScheduledTask -TaskName '{task_s}' -Confirm:$false -ErrorAction SilentlyContinue;"
        ));
        let _ = run_ps_hidden(&ps_parts.join(" "));
        clear_run_key();
        "Installed successfully. Existing profiles preserved."
    };

    Ok((exe_path, note.to_string()))
}

impl SetupState {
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
            1 => RectF::new((self.width - w * 2) as f32, 0.0, w as f32, h),
            2 => RectF::new((self.width - w) as f32, 0.0, w as f32, h),
            _ => RectF::new(0.0, 0.0, 0.0, 0.0),
        }
    }

    fn path_box_rect(&self) -> RectF {
        let pad = self.p(24);
        RectF::new(
            pad,
            self.p(124),
            self.width as f32 - pad * 2.0 - self.p(92),
            self.p(36),
        )
    }

    fn browse_btn_rect(&self) -> RectF {
        let pad = self.p(24);
        RectF::new(self.width as f32 - pad - self.p(82), self.p(124), self.p(82), self.p(36))
    }

    fn desktop_toggle_rect(&self) -> RectF {
        RectF::new(self.p(24), self.p(184), self.p(40), self.p(22))
    }

    fn desktop_hit_rect(&self) -> RectF {
        RectF::new(self.p(24), self.p(180), self.p(260), self.p(30))
    }

    fn startup_toggle_rect(&self) -> RectF {
        RectF::new(self.p(24), self.p(222), self.p(40), self.p(22))
    }

    fn startup_hit_rect(&self) -> RectF {
        RectF::new(self.p(24), self.p(218), self.p(340), self.p(34))
    }

    fn rhi_toggle_rect(&self) -> RectF {
        RectF::new(self.p(24), self.p(268), self.p(40), self.p(22))
    }

    fn rhi_hit_rect(&self) -> RectF {
        RectF::new(self.p(24), self.p(264), self.p(360), self.p(34))
    }

    fn uninstall_btn_rect(&self) -> RectF {
        let pad = self.p(24);
        let bot_y = (self.height - self.pi(68)) as f32;
        RectF::new(pad, bot_y + self.p(16), self.p(96), self.p(36))
    }

    fn primary_btn_rect(&self) -> RectF {
        let pad = self.p(24);
        let bot_y = (self.height - self.pi(68)) as f32;
        RectF::new(
            self.width as f32 - pad - self.p(112),
            bot_y + self.p(16),
            self.p(112),
            self.p(36),
        )
    }

    fn secondary_btn_rect(&self) -> RectF {
        let pr = self.primary_btn_rect();
        RectF::new(pr.x - self.p(94), pr.y, self.p(84), pr.h)
    }

    fn show_uninstall_btn(&self) -> bool {
        self.phase == Phase::Ready && self.existing_install.is_some()
    }

    fn layout_path_edit(&self) {
        if self.path_hwnd.is_null() {
            return;
        }
        let r = self.path_box_rect();
        unsafe {
            SetWindowPos(
                self.path_hwnd,
                std::ptr::null_mut(),
                (r.x + self.p(11)) as i32,
                (r.y + self.p(9)) as i32,
                (r.w - self.p(22)).max(self.p(60)) as i32,
                self.pi(20),
                SWP_NOZORDER,
            );
        }
    }

    fn paint(&self, target_dc: HDC) {
        let Some(c) = Canvas::new(target_dc, self.width, self.height) else {
            return;
        };
        c.clear(theme::SURFACE);
        let pad = self.p(24);
        let locked = self.phase != Phase::Ready;

        // Title bar
        c.draw_logo(self.p(36), self.p(28), self.p(13));
        let title_txt = "Anti-Deadzone Manager";
        let tw = c.measure_text_width(title_txt, 13.25, true);
        c.draw_text(
            title_txt,
            RectF::new(self.p(58), self.p(12), tw + self.p(6), self.p(32)),
            13.25,
            true,
            theme::TEXT,
            HAlign::Left,
            false,
        );
        c.draw_text(
            "Setup",
            RectF::new(self.p(58) + tw + self.p(10), self.p(14), self.p(70), self.p(28)),
            9.5,
            false,
            theme::TEXT_MUTE,
            HAlign::Left,
            false,
        );

        // Native Windows 11 edge-to-edge caption buttons (−, ×)
        for (id, is_close) in [(1, false), (2, true)] {
            let r = self.caption_rect(id);
            let close_locked = is_close && self.phase == Phase::Installing;
            let hov = !close_locked && self.hover_id == id;
            if hov {
                c.fill_rect(
                    r,
                    if is_close {
                        Rgb::rgb(232, 17, 35)
                    } else {
                        theme::HOVER
                    },
                );
            }
            let fg = if close_locked {
                theme::TEXT_MUTE
            } else if hov {
                Rgb::rgb(255, 255, 255)
            } else {
                theme::TEXT_DIM
            };
            let cx = r.x + r.w * 0.5;
            let cy = r.y + r.h * 0.5;
            let arm = 4.5 * self.scale;
            let lw = (1.15 * self.scale).max(1.0);
            if is_close {
                c.draw_line(cx - arm, cy - arm, cx + arm, cy + arm, fg, lw);
                c.draw_line(cx + arm, cy - arm, cx - arm, cy + arm, fg, lw);
            } else {
                c.draw_line(cx - arm, cy, cx + arm, cy, fg, lw);
            }
        }

        // Intro line
        c.draw_text(
            "Install Anti-Deadzone Manager with bundled XInput, DirectInput 8, and WGI proxy DLLs.",
            RectF::new(pad, self.p(56), self.width as f32 - pad * 2.0, self.p(24)),
            9.25,
            false,
            theme::TEXT_DIM,
            HAlign::Left,
            true,
        );

        // Install location section
        c.draw_text(
            "Install location",
            RectF::new(pad, self.p(98), self.p(200), self.p(22)),
            8.75,
            true,
            theme::TEXT,
            HAlign::Left,
            false,
        );
        let pr = self.path_box_rect();
        c.fill_round_rect(pr, self.p(7), theme::SEARCH_BG);
        c.draw_round_rect(pr, self.p(7), theme::BORDER, 1.0);

        let br = self.browse_btn_rect();
        c.draw_button(
            br,
            self.p(7),
            "Browse",
            if locked {
                Rgb::rgb(22, 24, 30)
            } else if self.hover_id == 3 {
                theme::HOVER
            } else {
                theme::ELEVATED
            },
            Some(theme::BORDER),
            if locked { theme::TEXT_MUTE } else { theme::TEXT },
            9.0,
            false,
        );

        // Toggles
        c.draw_toggle(self.desktop_toggle_rect(), self.desktop_shortcut, !locked && self.hover_id == 6);
        c.draw_text(
            "Create Desktop shortcut",
            RectF::new(pad + self.p(52), self.p(184), self.p(280), self.p(22)),
            9.25,
            false,
            if locked {
                theme::TEXT_MUTE
            } else if self.hover_id == 6 {
                theme::TEXT
            } else {
                theme::TEXT_DIM
            },
            HAlign::Left,
            false,
        );

        c.draw_toggle(self.startup_toggle_rect(), self.startup_enabled, !locked && self.hover_id == 7);
        c.draw_text(
            "Launch on startup (recommended)",
            RectF::new(pad + self.p(52), self.p(215), self.p(340), self.p(20)),
            9.25,
            false,
            if locked {
                theme::TEXT_MUTE
            } else if self.hover_id == 7 {
                theme::TEXT
            } else {
                theme::TEXT_DIM
            },
            HAlign::Left,
            false,
        );
        c.draw_text(
            "Needed for overlay & background sync (Admin-ready for elevated games)",
            RectF::new(pad + self.p(52), self.p(234), self.width as f32 - pad * 2.0 - self.p(52), self.p(18)),
            7.75,
            false,
            theme::TEXT_MUTE,
            HAlign::Left,
            true,
        );

        c.draw_toggle(self.rhi_toggle_rect(), self.rhi_sync, !locked && self.hover_id == 9);
        c.draw_text(
            "Sync with RHI",
            RectF::new(pad + self.p(52), self.p(261), self.p(340), self.p(20)),
            9.25,
            false,
            if locked {
                theme::TEXT_MUTE
            } else if self.hover_id == 9 {
                theme::TEXT
            } else {
                theme::TEXT_DIM
            },
            HAlign::Left,
            false,
        );
        c.draw_text(
            "Sync your game library from RHI",
            RectF::new(pad + self.p(52), self.p(280), self.width as f32 - pad * 2.0 - self.p(52), self.p(18)),
            7.75,
            false,
            theme::TEXT_MUTE,
            HAlign::Left,
            true,
        );

        // Subtle note
        c.draw_text(
            "Start Menu shortcut is always added. Existing data\\ profiles are kept.",
            RectF::new(pad, self.p(314), self.width as f32 - pad * 2.0, self.p(20)),
            8.25,
            false,
            theme::TEXT_MUTE,
            HAlign::Left,
            true,
        );

        // Status line
        c.draw_text(
            &self.status_text,
            RectF::new(pad, self.p(340), self.width as f32 - pad * 2.0, self.p(20)),
            8.5,
            false,
            self.status_color,
            HAlign::Left,
            true,
        );

        // Bottom bar
        let bot_y = (self.height - self.pi(68)) as f32;
        c.draw_line(pad, bot_y, self.width as f32 - pad, bot_y, theme::DIVIDER, 1.0);
        if self.show_uninstall_btn() {
            let hov = self.hover_id == 8;
            c.draw_button(
                self.uninstall_btn_rect(),
                self.p(7),
                "Uninstall",
                if hov { theme::REMOVE_HOVER } else { theme::ELEVATED },
                Some(if hov { theme::DANGER.with_alpha(150) } else { theme::BORDER }),
                theme::REMOVE_TEXT,
                9.0,
                false,
            );
        }
        let installing = self.phase == Phase::Installing;
        let cancel_lbl = if self.phase == Phase::Done { "Close" } else { "Cancel" };
        c.draw_button(
            self.secondary_btn_rect(),
            self.p(7),
            cancel_lbl,
            if installing {
                Rgb::rgb(22, 24, 30)
            } else if self.hover_id == 5 {
                theme::HOVER
            } else {
                theme::ELEVATED
            },
            Some(theme::BORDER),
            if installing { theme::TEXT_MUTE } else { theme::TEXT },
            9.25,
            false,
        );
        let main_lbl = if installing {
            "Installing…"
        } else if locked {
            "Launch"
        } else if self.show_uninstall_btn() {
            "Update"
        } else {
            "Install"
        };
        let main_hov = !installing && self.hover_id == 4;
        c.draw_button(
            self.primary_btn_rect(),
            self.p(7),
            main_lbl,
            if main_hov {
                theme::PRIMARY_BTN_HOVER_BG
            } else {
                theme::PRIMARY_BTN_BG
            },
            Some(if main_hov {
                theme::PRIMARY_BTN_HOVER_BORDER
            } else {
                theme::PRIMARY_BTN_BORDER
            }),
            if main_hov {
                theme::PRIMARY_BTN_HOVER_FG
            } else {
                theme::PRIMARY_BTN_FG
            },
            9.25,
            true,
        );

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

    fn read_path_edit(&mut self) {
        let mut buf = [0u16; 1024];
        let len = unsafe { GetWindowTextW(self.path_hwnd, buf.as_mut_ptr(), buf.len() as i32) };
        if len >= 0 {
            self.install_dir = String::from_utf16_lossy(&buf[..len as usize]);
        }
    }
}

unsafe extern "system" fn path_edit_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_CHAR && wparam == 1 {
        return 0;
    }
    if msg == WM_KEYDOWN && wparam == 0x41 && (GetKeyState(0x11) as u16 & 0x8000) != 0 {
        SendMessageW(hwnd, 0x00B1 /* EM_SETSEL */, 0, -1isize);
        return 0;
    }
    let orig = ORIG_PATH_PROC.with(|c| *c.borrow());
    if let Some(f) = orig {
        CallWindowProcW(Some(f), hwnd, msg, wparam, lparam)
    } else {
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

fn launch_exe(exe: &Path, args: Option<&str>) {
    let dir = exe.parent().unwrap_or_else(|| Path::new("."));
    let verb = to_wide("open");
    let file = to_wide(&exe.to_string_lossy());
    let work = to_wide(&dir.to_string_lossy());
    let params_w = args.map(to_wide);
    unsafe {
        let mut sei: ShellExecuteInfoW = std::mem::zeroed();
        sei.cb_size = std::mem::size_of::<ShellExecuteInfoW>() as u32;
        sei.lp_verb = verb.as_ptr();
        sei.lp_file = file.as_ptr();
        sei.lp_parameters = params_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr());
        sei.lp_directory = work.as_ptr();
        sei.n_show = SW_SHOW;
        let _ = ShellExecuteExW(&mut sei);
    }
}

fn run_primary_action(hwnd: HWND) {
    enum Primary {
        None,
        Close,
        Launch(PathBuf),
        Install(String, bool, bool, bool),
    }
    let act = SETUP.with(|c| {
        let Ok(mut opt) = c.try_borrow_mut() else {
            return Primary::None;
        };
        let Some(s) = opt.as_mut() else {
            return Primary::None;
        };
        if s.phase == Phase::Installing {
            return Primary::None;
        }
        if s.phase == Phase::Done {
            if let Some(exe) = s.installed_exe.clone() {
                return Primary::Launch(exe);
            }
            return Primary::Close;
        }
        s.read_path_edit();
        Primary::Install(
            s.install_dir.clone(),
            s.desktop_shortcut,
            s.startup_enabled,
            s.rhi_sync,
        )
    });
    match act {
        Primary::None => {}
        Primary::Close => unsafe {
            DestroyWindow(hwnd);
        },
        Primary::Launch(exe) => {
            launch_exe(&exe, None);
            unsafe {
                DestroyWindow(hwnd);
            }
        }
        Primary::Install(dir, desk, start, rhi_sync) => {
            SETUP.with(|c| {
                if let Ok(mut opt) = c.try_borrow_mut() {
                    if let Some(s) = opt.as_mut() {
                        s.phase = Phase::Installing;
                        s.status_text = "Installing...".to_string();
                        s.status_color = theme::TEXT_DIM;
                        unsafe {
                            EnableWindow(s.path_hwnd, 0);
                        }
                        s.invalidate();
                    }
                }
            });
            unsafe {
                UpdateWindow(hwnd);
            }
            let hwnd_val = hwnd as usize;
            std::thread::spawn(move || {
                let res = perform_install(&dir, desk, start, rhi_sync);
                *INSTALL_RESULT.lock().unwrap_or_else(|e| e.into_inner()) = Some(res);
                unsafe {
                    PostMessageW(hwnd_val as HWND, WM_APP_INSTALL_DONE, 0, 0);
                }
            });
        }
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_APP_INSTALL_DONE => {
            let res = INSTALL_RESULT
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            if let Some(res) = res {
                SETUP.with(|c| {
                    if let Ok(mut opt) = c.try_borrow_mut() {
                        if let Some(s) = opt.as_mut() {
                            match res {
                                Ok((exe, msg)) => {
                                    s.existing_install = Some(exe.clone());
                                    s.installed_exe = Some(exe);
                                    s.phase = Phase::Done;
                                    s.status_text = msg;
                                    s.status_color = theme::SUCCESS;
                                    EnableWindow(s.path_hwnd, 0);
                                }
                                Err(e) => {
                                    s.phase = Phase::Ready;
                                    s.status_text = e;
                                    s.status_color = theme::DANGER;
                                    EnableWindow(s.path_hwnd, 1);
                                }
                            }
                            s.invalidate();
                        }
                    }
                });
            }
            return 0;
        }
        0x0014 /* WM_ERASEBKGND */ => return 1,
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            SETUP.with(|c| {
                if let Ok(opt) = c.try_borrow() {
                    if let Some(s) = opt.as_ref() {
                        s.paint(hdc);
                    }
                }
            });
            EndPaint(hwnd, &ps);
            return 0;
        }
        WM_CTLCOLOREDIT | 0x0138 /* WM_CTLCOLORSTATIC */ => {
            let br = SETUP.with(|c| {
                let opt = c.try_borrow().ok()?;
                let s = opt.as_ref()?;
                let hdc = wparam as HDC;
                let fg = if s.phase != Phase::Ready { theme::TEXT_MUTE } else { theme::TEXT };
                SetTextColor(hdc, fg.to_colorref());
                SetBkColor(hdc, theme::SEARCH_BG.to_colorref());
                Some(s.edit_brush as LRESULT)
            });
            if let Some(b) = br {
                return b;
            }
        }
        WM_COMMAND => {
            let id = (wparam & 0xFFFF) as isize;
            let code = (wparam >> 16) as u32;
            if id == PATH_CTRL_ID && code == 0x0300 /* EN_CHANGE */ {
                SETUP.with(|c| {
                    if let Ok(mut opt) = c.try_borrow_mut() {
                        if let Some(s) = opt.as_mut() {
                            s.read_path_edit();
                            s.existing_install = existing_exe(&s.install_dir);
                            if !s.rhi_sync_touched {
                                s.rhi_sync = read_rhi_sync_setting(&PathBuf::from(&s.install_dir).join("data"));
                            }
                            if s.phase == Phase::Ready {
                                s.status_text = ready_status_text(s.existing_install.is_some()).to_string();
                                s.status_color = theme::TEXT_DIM;
                            }
                            s.invalidate();
                        }
                    }
                });
                return 0;
            }
        }
        WM_MOUSEMOVE => {
            let x = loword(lparam);
            let y = hiword(lparam);
            SETUP.with(|c| {
                let Ok(mut opt) = c.try_borrow_mut() else { return };
                let Some(s) = opt.as_mut() else { return };
                if s.dragging {
                    let mut now = POINT { x: 0, y: 0 };
                    GetCursorPos(&mut now);
                    let mut rc = RECT { left: 0, top: 0, right: 0, bottom: 0 };
                    GetWindowRect(hwnd, &mut rc);
                    SetWindowPos(
                        hwnd,
                        std::ptr::null_mut(),
                        rc.left + now.x - s.drag_start.x,
                        rc.top + now.y - s.drag_start.y,
                        0,
                        0,
                        0x0001 | SWP_NOZORDER,
                    );
                    s.drag_start = now;
                    return;
                }
                if !s.tracking_mouse {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    TrackMouseEvent(&mut tme);
                    s.tracking_mouse = true;
                }
                let installing = s.phase == Phase::Installing;
                let locked = s.phase != Phase::Ready;
                let hov = if hit(s.caption_rect(1), x, y) {
                    1
                } else if !installing && hit(s.caption_rect(2), x, y) {
                    2
                } else if !locked && hit(s.browse_btn_rect(), x, y) {
                    3
                } else if !installing && hit(s.primary_btn_rect(), x, y) {
                    4
                } else if !installing && hit(s.secondary_btn_rect(), x, y) {
                    5
                } else if !locked && hit(s.desktop_hit_rect(), x, y) {
                    6
                } else if !locked && hit(s.startup_hit_rect(), x, y) {
                    7
                } else if !locked && hit(s.rhi_hit_rect(), x, y) {
                    9
                } else if s.show_uninstall_btn() && hit(s.uninstall_btn_rect(), x, y) {
                    8
                } else {
                    -1
                };
                if hov != s.hover_id {
                    s.hover_id = hov;
                    s.invalidate();
                }
            });
            return 0;
        }
        WM_MOUSELEAVE => {
            SETUP.with(|c| {
                if let Ok(mut opt) = c.try_borrow_mut() {
                    if let Some(s) = opt.as_mut() {
                        s.tracking_mouse = false;
                        if s.hover_id != -1 {
                            s.hover_id = -1;
                            s.invalidate();
                        }
                    }
                }
            });
            return 0;
        }
        WM_CAPTURECHANGED => {
            SETUP.with(|c| {
                if let Ok(mut opt) = c.try_borrow_mut() {
                    if let Some(s) = opt.as_mut() {
                        s.dragging = false;
                    }
                }
            });
            return 0;
        }
        WM_KEYDOWN => {
            if wparam == VK_ESCAPE as usize {
                let installing = SETUP.with(|c| {
                    c.try_borrow()
                        .ok()
                        .and_then(|o| o.as_ref().map(|s| s.phase == Phase::Installing))
                        .unwrap_or(false)
                });
                if installing {
                    return 0;
                }
                DestroyWindow(hwnd);
                return 0;
            }
            if wparam == VK_RETURN as usize {
                run_primary_action(hwnd);
                return 0;
            }
        }
        WM_LBUTTONDOWN => {
            let x = loword(lparam);
            let y = hiword(lparam);
            enum Action {
                None,
                Minimize,
                Close,
                Browse,
                Primary,
                Uninstall(PathBuf),
                Drag,
            }
            let act = SETUP.with(|c| {
                let Ok(mut opt) = c.try_borrow_mut() else {
                    return Action::None;
                };
                let Some(s) = opt.as_mut() else {
                    return Action::None;
                };
                let installing = s.phase == Phase::Installing;
                let locked = s.phase != Phase::Ready;
                if hit(s.caption_rect(1), x, y) {
                    return Action::Minimize;
                }
                if !installing && (hit(s.caption_rect(2), x, y) || hit(s.secondary_btn_rect(), x, y)) {
                    return Action::Close;
                }
                if !locked && hit(s.browse_btn_rect(), x, y) {
                    return Action::Browse;
                }
                if !locked && hit(s.desktop_hit_rect(), x, y) {
                    s.desktop_shortcut = !s.desktop_shortcut;
                    s.invalidate();
                    return Action::None;
                }
                if !locked && hit(s.startup_hit_rect(), x, y) {
                    s.startup_enabled = !s.startup_enabled;
                    s.invalidate();
                    return Action::None;
                }
                if !locked && hit(s.rhi_hit_rect(), x, y) {
                    s.rhi_sync = !s.rhi_sync;
                    s.rhi_sync_touched = true;
                    s.invalidate();
                    return Action::None;
                }
                if s.show_uninstall_btn() && hit(s.uninstall_btn_rect(), x, y) {
                    if let Some(exe) = s.existing_install.clone() {
                        return Action::Uninstall(exe);
                    }
                }
                if !installing && hit(s.primary_btn_rect(), x, y) {
                    return Action::Primary;
                }
                if y < s.pi(52) {
                    s.dragging = true;
                    GetCursorPos(&mut s.drag_start);
                    return Action::Drag;
                }
                Action::None
            });

            match act {
                Action::None => {}
                Action::Minimize => {
                    ShowWindow(hwnd, SW_MINIMIZE);
                }
                Action::Close => {
                    DestroyWindow(hwnd);
                }
                Action::Browse => {
                    if let Some(chosen) = browse_folder(hwnd) {
                        let path_hwnd = SETUP.with(|c| {
                            let Ok(mut opt) = c.try_borrow_mut() else {
                                return std::ptr::null_mut();
                            };
                            let Some(s) = opt.as_mut() else {
                                return std::ptr::null_mut();
                            };
                            s.install_dir = chosen.clone();
                            s.existing_install = existing_exe(&chosen);
                            s.rhi_sync = read_rhi_sync_setting(&PathBuf::from(&chosen).join("data"));
                            s.rhi_sync_touched = false;
                            if s.phase == Phase::Ready {
                                s.status_text = ready_status_text(s.existing_install.is_some()).to_string();
                                s.status_color = theme::TEXT_DIM;
                            }
                            s.invalidate();
                            s.path_hwnd
                        });
                        if !path_hwnd.is_null() {
                            let w = to_wide(&chosen);
                            SetWindowTextW(path_hwnd, w.as_ptr());
                        }
                    }
                }
                Action::Primary => {
                    run_primary_action(hwnd);
                }
                Action::Uninstall(exe) => {
                    launch_exe(&exe, Some("--uninstall"));
                    DestroyWindow(hwnd);
                }
                Action::Drag => {
                    SetCapture(hwnd);
                }
            }
            return 0;
        }
        WM_LBUTTONUP => {
            SETUP.with(|c| {
                if let Ok(mut opt) = c.try_borrow_mut() {
                    if let Some(s) = opt.as_mut() {
                        if s.dragging {
                            s.dragging = false;
                            ReleaseCapture();
                        }
                    }
                }
            });
            return 0;
        }
        WM_CLOSE => {
            let installing = SETUP.with(|c| {
                c.try_borrow()
                    .ok()
                    .and_then(|o| o.as_ref().map(|s| s.phase == Phase::Installing))
                    .unwrap_or(false)
            });
            if installing {
                return 0;
            }
            DestroyWindow(hwnd);
            return 0;
        }
        WM_DESTROY => {
            SETUP.with(|c| {
                if let Ok(mut opt) = c.try_borrow_mut() {
                    if let Some(s) = opt.as_mut() {
                        if !s.edit_font.is_null() {
                            DeleteObject(s.edit_font);
                        }
                        if !s.edit_brush.is_null() {
                            DeleteObject(s.edit_brush);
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

fn main() {
    unsafe {
        let _ = CoInitializeEx(std::ptr::null_mut(), 2 /* COINIT_APARTMENTTHREADED */);
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _gp = GdiplusGuard::init();

        let hinst = GetModuleHandleW(std::ptr::null());
        let app_icon = LoadIconW(hinst, 1usize as *const u16);
        let arrow = LoadCursorW(std::ptr::null_mut(), IDC_ARROW);
        let dpi = GetDpiForSystem().max(96);
        let scale = (dpi as f32 / 96.0).max(1.0);

        let cls = to_wide("AntiDeadzoneSetupWnd");
        let bg_brush = CreateSolidBrush(theme::BLACK.to_colorref());
        RegisterClassExW(&WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinst,
            hIcon: app_icon,
            hIconSm: app_icon,
            hCursor: arrow,
            hbrBackground: bg_brush,
            lpszClassName: cls.as_ptr(),
            ..std::mem::zeroed()
        });

        let w = pi(scale, 540);
        let h = pi(scale, 442);
        let x = (GetSystemMetrics(0) - w) / 2;
        let y = (GetSystemMetrics(1) - h) / 2;
        let title = to_wide("Anti-Deadzone Manager Setup");
        let hwnd = CreateWindowExW(
            0,
            cls.as_ptr(),
            title.as_ptr(),
            WS_POPUP | WS_CLIPCHILDREN,
            x,
            y,
            w,
            h,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinst,
            std::ptr::null(),
        );

        let dark = 1i32;
        DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as *const _, 4);
        let round = DWMWCP_ROUND;
        DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &round as *const _ as *const _, 4);
        let border = theme::BORDER.to_colorref();
        DwmSetWindowAttribute(hwnd, DWMWA_BORDER_COLOR, &border as *const _ as *const _, 4);

        let install_dir = default_install_dir();
        let edit_cls = to_wide("EDIT");
        let init_txt = to_wide(&install_dir);
        let path_hwnd = CreateWindowExW(
            0,
            edit_cls.as_ptr(),
            init_txt.as_ptr(),
            WS_CHILD | WS_VISIBLE | ES_AUTOHSCROLL as u32,
            0,
            0,
            100,
            20,
            hwnd,
            PATH_CTRL_ID as _,
            hinst,
            std::ptr::null(),
        );
        let font_h = -((9.0 * dpi as f32 / 72.0).round() as i32);
        let face = to_wide("Segoe UI");
        let edit_font = CreateFontW(font_h, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr());
        SendMessageW(path_hwnd, WM_SETFONT, edit_font as usize, 1);
        let orig_path = SetWindowLongPtrW(path_hwnd, GWLP_WNDPROC, path_edit_proc as *const () as isize);
        ORIG_PATH_PROC.with(|c| {
            *c.borrow_mut() = Some(std::mem::transmute(orig_path));
        });
        let edit_brush = CreateSolidBrush(theme::SEARCH_BG.to_colorref());

        let existing_install = existing_exe(&install_dir);
        let status_text = ready_status_text(existing_install.is_some());

        let rhi_sync = read_rhi_sync_setting(&PathBuf::from(&install_dir).join("data"));

        let state = SetupState {
            hwnd,
            path_hwnd,
            edit_brush,
            edit_font,
            scale,
            width: w,
            height: h,
            install_dir,
            existing_install,
            installed_exe: None,
            desktop_shortcut: true,
            startup_enabled: true,
            rhi_sync,
            rhi_sync_touched: false,
            phase: Phase::Ready,
            status_text: status_text.to_string(),
            status_color: theme::TEXT_DIM,
            hover_id: -1,
            tracking_mouse: false,
            dragging: false,
            drag_start: POINT { x: 0, y: 0 },
        };
        state.layout_path_edit();
        SETUP.with(|c| {
            *c.borrow_mut() = Some(state);
        });

        ShowWindow(hwnd, SW_SHOW);
        UpdateWindow(hwnd);

        let mut msg: windows_sys::Win32::UI::WindowsAndMessaging::MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lzms_payload_roundtrips_bit_for_bit() {
        let raw = decompress_payload().expect("LZMS decompression must succeed");
        let parts = slice_payload(&raw);
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let pick = |repo_rel: &str, scratch_rel: &str| {
            let p = root.join(repo_rel);
            if p.is_file() { p } else { root.join(scratch_rel) }
        };
        let expected_paths = [
            pick("../manager/target/release/Anti-Deadzone-Manager.exe", "../antideadzone-rust/target/release/Anti-Deadzone-Manager.exe"),
            pick("../dlls/AntiDeadzone.x64.dll", "../antideadzone-app/dlls/AntiDeadzone.x64.dll"),
            pick("../dlls/AntiDeadzone.x86.dll", "../antideadzone-app/dlls/AntiDeadzone.x86.dll"),
            pick("../dlls/AntiDeadzone.WGI.x64.dll", "../antideadzone-app/dlls/AntiDeadzone.WGI.x64.dll"),
            pick("../dlls/AntiDeadzone.WGI.x86.dll", "../antideadzone-app/dlls/AntiDeadzone.WGI.x86.dll"),
            pick("../dlls/AntiDeadzone.DInput8.x64.dll", "../antideadzone-app/dlls/AntiDeadzone.DInput8.x64.dll"),
            pick("../dlls/AntiDeadzone.DInput8.x86.dll", "../antideadzone-app/dlls/AntiDeadzone.DInput8.x86.dll"),
            pick("../dlls/AntiDeadzone.XInput910.x64.dll", "../antideadzone-app/dlls/AntiDeadzone.XInput910.x64.dll"),
            pick("../dlls/AntiDeadzone.XInput910.x86.dll", "../antideadzone-app/dlls/AntiDeadzone.XInput910.x86.dll"),
        ];
        for (i, path) in expected_paths.iter().enumerate() {
            let disk = fs::read(path).expect("source binary must exist");
            assert_eq!(parts[i].len(), disk.len(), "length mismatch for {}", path.display());
            assert!(parts[i] == disk.as_slice(), "byte mismatch for {}", path.display());
        }
    }

    #[test]
    fn write_rhi_sync_setting_preserves_existing_keys() {
        let dir = std::env::temp_dir().join(format!("adz-setup-settings-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");

        // Fresh file defaults to true when absent, writes cleanly when set false.
        assert!(read_rhi_sync_setting(&dir));
        write_rhi_sync_setting(&dir, false);
        assert!(!read_rhi_sync_setting(&dir));

        // Existing file with other keys preserves them verbatim and updates rhi_sync.
        fs::write(
            &path,
            "{\n  \"rhi_library_path\": \"D:\\\\RHI\\\\game_library.json\",\n  \"hdr_nits\": 250.0,\n  \"rhi_auto_install\": false\n}\n",
        )
        .unwrap();
        write_rhi_sync_setting(&dir, false);
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"hdr_nits\": 250.0"));
        assert!(text.contains("\"rhi_auto_install\": false"));
        assert!(text.contains("\"rhi_library_path\": \"D:\\\\RHI\\\\game_library.json\""));
        assert!(text.contains("\"rhi_sync\": false"));
        assert!(!read_rhi_sync_setting(&dir));

        write_rhi_sync_setting(&dir, true);
        let text2 = fs::read_to_string(&path).unwrap();
        assert!(text2.contains("\"hdr_nits\": 250.0"));
        assert!(text2.contains("\"rhi_sync\": true"));
        assert_eq!(text2.matches("\"rhi_sync\"").count(), 1);
        assert!(read_rhi_sync_setting(&dir));

        let _ = fs::remove_dir_all(&dir);
    }
}
