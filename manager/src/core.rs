use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI32, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::Mutex;
use windows_sys::Win32::Foundation::{CloseHandle, LocalFree, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, MapViewOfFile, UnmapViewOfFile, VirtualQuery, FILE_MAP_ALL_ACCESS,
    MEMORY_BASIC_INFORMATION, MEMORY_MAPPED_VIEW_ADDRESS, PAGE_READWRITE,
};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW,
    RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_SZ,
};
use windows_sys::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    FindWindowW, GetForegroundWindow, GetWindowThreadProcessId, IsWindow, PostMessageW,
};

#[link(name = "advapi32")]
extern "system" {
    fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
        string_security_descriptor: *const u16,
        string_sd_revision: u32,
        security_descriptor: *mut *mut std::ffi::c_void,
        security_descriptor_size: *mut u32,
    ) -> i32;
}

#[link(name = "version")]
extern "system" {
    fn GetFileVersionInfoSizeW(lptstr_filename: *const u16, lpdw_handle: *mut u32) -> u32;
    fn GetFileVersionInfoW(
        lptstr_filename: *const u16,
        dw_handle: u32,
        dw_len: u32,
        lp_data: *mut u8,
    ) -> i32;
    fn VerQueryValueW(
        p_block: *const u8,
        lp_sub_block: *const u16,
        lplp_buffer: *mut *const u8,
        pu_len: *mut u32,
    ) -> i32;
}

pub const PRODUCT_NAME: &str = "AntiDeadzone";
pub const CONFIG_FILE_NAME: &str = "antideadzone.ini";
pub const DLL_NAMES: &[&str] = &["xinput1_4.dll", "xinput1_3.dll", "xinput9_1_0.dll"];
pub const WGI_DLL_NAME: &str = "version.dll";
pub const DINPUT8_DLL_NAME: &str = "dinput8.dll";
pub const ALL_DLL_NAMES: &[&str] = &[
    "xinput1_4.dll",
    "xinput1_3.dll",
    "xinput9_1_0.dll",
    "dinput8.dll",
    "version.dll",
];
const XINPUT_ORIG_ALIASES: &[&str] = &[
    "xinput1_4_orig.dll",
    "xinput1_3_orig.dll",
    "xinput9_1_0_orig.dll",
    "dinput8_orig.dll",
];

fn xinput_orig_alias(dll_name: &str) -> Option<&'static str> {
    if dll_name.eq_ignore_ascii_case("xinput1_4.dll") {
        Some("xinput1_4_orig.dll")
    } else if dll_name.eq_ignore_ascii_case("xinput1_3.dll") {
        Some("xinput1_3_orig.dll")
    } else if dll_name.eq_ignore_ascii_case("xinput9_1_0.dll") {
        Some("xinput9_1_0_orig.dll")
    } else if dll_name.eq_ignore_ascii_case("dinput8.dll") {
        Some("dinput8_orig.dll")
    } else {
        None
    }
}

fn is_microsoft_dll(path: &Path) -> bool {
    get_pe_product_name(path)
        .map(|n| {
            let l = n.to_lowercase();
            l.contains("microsoft") || l.contains("directx")
        })
        .unwrap_or(false)
}

/// Detects if a third-party XInput wrapper (like VISE) natively chains to `xinput*_orig.dll`.
/// Never reads files larger than 2 MB.
fn detect_orig_chain_alias(dll_path: &Path, dll_name: &str) -> Option<&'static str> {
    let alias = xinput_orig_alias(dll_name)?;
    let meta = fs::metadata(dll_path).ok()?;
    if meta.len() == 0 || meta.len() > 2 * 1024 * 1024 {
        return None;
    }
    let bytes = fs::read(dll_path).ok()?;
    if contains_bytes_icase(&bytes, alias.as_bytes())
        || contains_utf16_icase(&bytes, alias.as_bytes())
    {
        Some(alias)
    } else {
        None
    }
}

const RUN_KEY_PATH: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE_NAME: &str = "Anti-Deadzone Manager";
const BLOCK_MAP_NAME: &str = r"Local\AntiDeadzone_BlockInput";

pub fn to_wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

pub fn from_wide_nul(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "PascalCase")]
pub struct GameEntry {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub install_path: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub from_rhi: bool,
    #[serde(default)]
    pub steam_app_id: Option<u32>,
    // RHI's saved choice can be a short-lived launcher. DLLs belong to its runtime.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch_exe: Option<PathBuf>,
    #[serde(skip)]
    pub runtime_exe: Option<PathBuf>,
    #[serde(skip)]
    pub library_path: String,
    #[serde(skip)]
    pub tracked: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AntiDeadzoneSettings {
    pub enabled: bool,
    pub shape: String,
    pub left_anti_dz: f64,
    pub left_buffer: f64,
    pub right_anti_dz: f64,
    pub right_buffer: f64,
}

impl Default for AntiDeadzoneSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            shape: "circle".to_string(),
            left_anti_dz: 0.0,
            left_buffer: 0.0,
            right_anti_dz: 0.0,
            right_buffer: 0.0,
        }
    }
}

pub fn atomic_write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy())
        .unwrap_or_default();
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_file_name(format!("{name}.adz-tmp-{}-{seq}", std::process::id()));
    fs::write(&tmp, bytes)?;
    if fs::rename(&tmp, path).is_ok() {
        return Ok(());
    }
    // Brief retry in case Windows Defender is scanning the newly written temp file.
    std::thread::sleep(std::time::Duration::from_millis(15));
    match fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            Err(e)
        }
    }
}

pub fn encode_ps_utf16_b64(script: &str) -> String {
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

static GLOBAL_CONFIG_GEN_PTR: AtomicUsize = AtomicUsize::new(0);

unsafe fn bump_gen_at(p: *mut i32) {
    let atom = AtomicI32::from_ptr(p);
    let mut cur = atom.load(Ordering::Acquire);
    loop {
        let next = if cur <= 0 || cur >= i32::MAX - 1 {
            1
        } else {
            cur + 1
        };
        match atom.compare_exchange_weak(cur, next, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => break,
            Err(actual) => cur = actual,
        }
    }
}

pub fn bump_global_config_gen() {
    let raw = GLOBAL_CONFIG_GEN_PTR.load(Ordering::Acquire);
    if raw != 0 {
        unsafe {
            bump_gen_at(raw as *mut i32);
        }
    }
}

unsafe fn write_live_preview_at(base: *mut i32, dir_hash: u32, s: &AntiDeadzoneSettings) {
    let seq_atom = AtomicI32::from_ptr(base.add(2));
    let prev = seq_atom.load(Ordering::Relaxed);
    let odd = prev.wrapping_add(1) | 1;
    let mut even = odd.wrapping_add(1);
    if even == 0 {
        even = 2;
    }
    seq_atom.store(odd, Ordering::Release);
    std::sync::atomic::fence(Ordering::SeqCst);

    let shape_id = match normalize_shape(&s.shape).as_str() {
        "cross" => 0i32,
        "square" => 2i32,
        _ => 1i32,
    };
    let l_dz = sanitize_val(s.left_anti_dz, 100.0) as f32;
    let l_buf = if l_dz < 0.05 {
        0.0f32
    } else {
        sanitize_val(s.left_buffer, 50.0) as f32
    };
    let r_dz = sanitize_val(s.right_anti_dz, 100.0) as f32;
    let r_buf = if r_dz < 0.05 {
        0.0f32
    } else {
        sanitize_val(s.right_buffer, 50.0) as f32
    };

    std::ptr::write_volatile(base.add(3), dir_hash as i32);
    std::ptr::write_volatile(base.add(4), if s.enabled { 1 } else { 0 });
    std::ptr::write_volatile(base.add(5), shape_id);
    std::ptr::write_volatile(base.add(6), l_dz.to_bits() as i32);
    std::ptr::write_volatile(base.add(7), l_buf.to_bits() as i32);
    std::ptr::write_volatile(base.add(8), r_dz.to_bits() as i32);
    std::ptr::write_volatile(base.add(9), r_buf.to_bits() as i32);
    seq_atom.store(even, Ordering::Release);
}

unsafe fn clear_live_preview_at(base: *mut i32) {
    if std::ptr::read_volatile(base.add(3)) == 0 {
        return;
    }
    let seq_atom = AtomicI32::from_ptr(base.add(2));
    let prev = seq_atom.load(Ordering::Relaxed);
    let odd = prev.wrapping_add(1) | 1;
    let mut even = odd.wrapping_add(1);
    if even == 0 {
        even = 2;
    }
    seq_atom.store(odd, Ordering::Release);
    std::sync::atomic::fence(Ordering::SeqCst);
    std::ptr::write_volatile(base.add(3), 0);
    seq_atom.store(even, Ordering::Release);
}

pub struct InputBlockFlag {
    handle: isize,
    view: *mut i32,
    has_config_gen: bool,
    has_live: bool,
}

unsafe impl Send for InputBlockFlag {}

impl InputBlockFlag {
    pub fn new() -> Self {
        unsafe {
            let name = to_wide(BLOCK_MAP_NAME);
            // Grant Admins/SYSTEM full access and Everyone + ALL APPLICATION PACKAGES read-only access
            // with Low mandatory label so even sandboxed AppContainer/UWP/Xbox games can read it.
            let sddl = to_wide("D:(A;;GA;;;BA)(A;;GA;;;SY)(A;;GR;;;WD)(A;;GR;;;AC)S:(ML;;NW;;;LW)");
            let mut sd: *mut std::ffi::c_void = std::ptr::null_mut();
            let mut sa = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: std::ptr::null_mut(),
                bInheritHandle: 0,
            };
            let sa_ptr = if ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                1,
                &mut sd,
                std::ptr::null_mut(),
            ) != 0
            {
                sa.lpSecurityDescriptor = sd;
                &sa as *const SECURITY_ATTRIBUTES
            } else {
                std::ptr::null()
            };

            let h = CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                sa_ptr,
                PAGE_READWRITE,
                0,
                64,
                name.as_ptr(),
            );
            if !sd.is_null() {
                LocalFree(sd);
            }
            if h.is_null() {
                return Self {
                    handle: 0,
                    view: std::ptr::null_mut(),
                    has_config_gen: false,
                    has_live: false,
                };
            }
            // Map entire section (0) so hot-upgrading while a game holds an older 4/8-byte mapping never fails.
            let addr = MapViewOfFile(h, FILE_MAP_ALL_ACCESS, 0, 0, 0);
            if addr.Value.is_null() {
                CloseHandle(h);
                return Self {
                    handle: 0,
                    view: std::ptr::null_mut(),
                    has_config_gen: false,
                    has_live: false,
                };
            }
            let mut mbi: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
            let has_gen = VirtualQuery(
                addr.Value,
                &mut mbi,
                std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
            ) != 0
                && mbi.RegionSize >= 8;
            let has_live = has_gen && mbi.RegionSize >= 40;
            let ptr = addr.Value as *mut i32;
            std::ptr::write_volatile(ptr, 0);
            if has_live && std::ptr::read_volatile(ptr.add(3)) != 0 {
                clear_live_preview_at(ptr);
            }
            if has_gen {
                // Bump monotonically instead of resetting to 0 so running games never miss a reload across restarts.
                let gen_ptr = ptr.add(1);
                bump_gen_at(gen_ptr);
                GLOBAL_CONFIG_GEN_PTR.store(gen_ptr as usize, Ordering::Release);
            }
            Self {
                handle: h as isize,
                view: ptr,
                has_config_gen: has_gen,
                has_live,
            }
        }
    }

    pub fn set_mode(&self, mode: i32) {
        if !self.view.is_null() {
            unsafe {
                std::ptr::write_volatile(self.view, mode);
            }
        }
    }

    pub fn set_blocked(&self, blocked: bool) {
        self.set_mode(if blocked { 1 } else { 0 });
    }

    pub fn bump_config_gen(&self) {
        if !self.view.is_null() && self.has_config_gen {
            unsafe {
                bump_gen_at(self.view.add(1));
            }
        }
    }

    pub fn set_live_preview(&self, game_dir: &str, s: &AntiDeadzoneSettings) {
        if !self.view.is_null() && self.has_live {
            let h = fnv1a_32_lower_dir(game_dir);
            if h != 0 {
                unsafe {
                    write_live_preview_at(self.view, h, s);
                }
            }
        }
    }

    pub fn clear_live_preview(&self) {
        if !self.view.is_null() && self.has_live {
            unsafe {
                clear_live_preview_at(self.view);
            }
        }
    }
}

impl Drop for InputBlockFlag {
    fn drop(&mut self) {
        self.clear_live_preview();
        self.set_blocked(false);
        unsafe {
            if !self.view.is_null() {
                if self.has_config_gen {
                    let gen_addr = self.view.add(1) as usize;
                    let _ = GLOBAL_CONFIG_GEN_PTR.compare_exchange(
                        gen_addr,
                        0,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    );
                }
                UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                    Value: self.view as *mut _,
                });
                self.view = std::ptr::null_mut();
            }
            if self.handle != 0 {
                CloseHandle(self.handle as _);
                self.handle = 0;
            }
        }
    }
}

pub fn data_dir() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            return dir.join("data");
        }
    }
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("AntiDeadzone")
}

pub fn profiles_dir() -> PathBuf {
    data_dir().join("profiles")
}

pub fn legacy_data_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("AntiDeadzone")
}

/// Publishes `<exe_dir>\data` to `HKCU\Software\AntiDeadzone\DataDir` so per-game proxy DLLs
/// always find centralized profiles even when AntiDeadzone.exe is closed or moved.
pub fn publish_data_dir_reg() {
    let dir = data_dir();
    let _ = fs::create_dir_all(profiles_dir());
    let dir_str = dir.to_string_lossy().to_string();
    unsafe {
        let mut hkey: HKEY = std::ptr::null_mut();
        let sub = to_wide(r"Software\AntiDeadzone");
        let mut disp: u32 = 0;
        if RegCreateKeyExW(
            HKEY_CURRENT_USER,
            sub.as_ptr(),
            0,
            std::ptr::null(),
            0,
            KEY_WRITE,
            std::ptr::null(),
            &mut hkey,
            &mut disp,
        ) == 0
        {
            let name = to_wide("DataDir");
            let val = to_wide(&dir_str);
            RegSetValueExW(
                hkey,
                name.as_ptr(),
                0,
                REG_SZ,
                val.as_ptr() as *const u8,
                (val.len() * 2) as u32,
            );
            RegCloseKey(hkey);
        }
    }
}

fn fnv1a_32_lower_dir(game_dir: &str) -> u32 {
    let lower = trim_end_slash(game_dir).to_lowercase();
    let mut h: u32 = 0x811C_9DC5;
    for b in lower.as_bytes() {
        h ^= *b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

fn friendly_profile_prefix(game_dir: &str) -> String {
    let skip = [
        "bin", "bin64", "bin32", "win64", "win32", "x64", "x86", "binaries", "shipping",
        "griffin", "dx11", "dx12", "retail", "gtaiv", "shproto", "stalker2", "townfall",
        "asc", "squirrelgun", "atomicheart", "legobatmanlotdk",
    ];
    let clean = trim_end_slash(game_dir);
    for comp in Path::new(&clean).components().rev() {
        let s = comp.as_os_str().to_string_lossy();
        let sl = s.to_lowercase();
        if s.len() <= 3 && s.ends_with(':') {
            break;
        }
        if !skip.contains(&sl.as_str()) {
            let safe: String = s
                .chars()
                .map(|c| {
                    if matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                        '_'
                    } else {
                        c
                    }
                })
                .collect();
            let trimmed: String = safe.trim().trim_end_matches('.').chars().take(64).collect();
            let trimmed = trimmed.trim().trim_end_matches('.');
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }
    "game".to_string()
}

pub fn profile_ini_path(game_dir: &str) -> PathBuf {
    let h = fnv1a_32_lower_dir(game_dir);
    let suffix = format!("__{:08x}.ini", h);
    let pdir = profiles_dir();
    // Reuse an existing file matching `__<hash8>.ini` if present
    if let Ok(rd) = fs::read_dir(&pdir) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_lowercase();
            if name.ends_with(&suffix) {
                return e.path();
            }
        }
    }
    let prefix = friendly_profile_prefix(launcher_root(game_dir).unwrap_or(game_dir));
    pdir.join(format!("{}__{:08x}.ini", prefix, h))
}

/// One-time migration from `%LOCALAPPDATA%\AntiDeadzone` and legacy per-game `antideadzone.ini`
/// into `<exe_dir>\data\` and `<exe_dir>\data\profiles\`. Skips disk walk once already migrated.
pub fn migrate_legacy_data() {
    let new_dir = data_dir();
    let old_dir = legacy_data_dir();
    let _ = fs::create_dir_all(profiles_dir());

    let has_old_dir = new_dir != old_dir && old_dir.is_dir();
    if has_old_dir {
        for name in [
            "bindings.json",
            "excluded.json",
            "games.json",
            "window.json",
            "awacy_cache.json",
        ] {
            let src = old_dir.join(name);
            let dst = new_dir.join(name);
            if src.is_file() && !dst.is_file() {
                let _ = fs::copy(&src, &dst);
            }
        }
    }

    // Only scan game folders if migration hasn't completed yet (zero startup disk scan on normal boots).
    let marker = new_dir.join(".migrated");
    if !has_old_dir && marker.is_file() {
        return;
    }
    let games = load_all_games();
    for g in &games {
        let legacy_ini = Path::new(&g.install_path).join(CONFIG_FILE_NAME);
        if legacy_ini.is_file() {
            let dst = profile_ini_path(&g.install_path);
            if !dst.is_file() {
                if fs::copy(&legacy_ini, &dst).is_ok() {
                    let _ = fs::remove_file(&legacy_ini);
                }
            } else {
                let _ = fs::remove_file(&legacy_ini);
            }
        }
    }
    let _ = fs::write(&marker, b"1");
}

pub fn rhi_data_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("RHI")
}

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const DEFAULT_HDR_NITS: f32 = 203.0;
pub const MIN_HDR_NITS: f32 = 53.0;
pub const MAX_HDR_NITS: f32 = 1003.0;
pub const DEFAULT_OVERLAY_SCALE: f32 = 1.0;
pub const MIN_OVERLAY_SCALE: f32 = 0.60;
pub const MAX_OVERLAY_SCALE: f32 = 1.60;

#[derive(Debug, Default, Serialize, Deserialize, PartialEq)]
struct AppSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rhi_library_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    hdr_nits: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    overlay_scale: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rhi_sync: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rhi_auto_install: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    auto_check_updates: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_update_check_unix: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    hidden_games: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    hidden_was_installed: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    delete_profile_on_remove: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    keep_profile_on_remove: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sort_mode: Option<u8>,
}

fn app_settings_path() -> PathBuf {
    data_dir().join("settings.json")
}

fn load_app_settings() -> AppSettings {
    let Ok(text) = fs::read_to_string(app_settings_path()) else {
        return AppSettings::default();
    };
    serde_json::from_str(text.trim_start_matches('\u{feff}')).unwrap_or_default()
}

fn save_app_settings(s: &AppSettings) {
    if let Ok(json) = serde_json::to_string_pretty(s) {
        let _ = atomic_write(&app_settings_path(), json.as_bytes());
    }
}

static SETTINGS_LOCK: Mutex<()> = Mutex::new(());

fn update_app_settings<F: FnOnce(&mut AppSettings)>(f: F) {
    let _guard = SETTINGS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut s = load_app_settings();
    f(&mut s);
    save_app_settings(&s);
}

static RHI_SYNC_CACHE: AtomicU8 = AtomicU8::new(0); // 0=unset, 1=false, 2=true
static RHI_AUTO_INSTALL_CACHE: AtomicU8 = AtomicU8::new(0); // 0=unset, 1=false, 2=true
static AUTO_UPDATE_CACHE: AtomicU8 = AtomicU8::new(0); // 0=unset, 1=false, 2=true
static PROFILE_REMOVE_CACHE: AtomicU8 = AtomicU8::new(0); // 0=unset, 1=ask, 2=keep, 3=delete
static SORT_MODE_CACHE: AtomicU8 = AtomicU8::new(0); // 0=unset, 1..=6 => sort modes 0..=5

pub const MAX_SORT_MODE: u8 = 5;

/// Returns persisted game-list sort mode (`0..=5`, default `0` = Name A–Z).
pub fn sort_mode() -> u8 {
    let cached = SORT_MODE_CACHE.load(Ordering::Relaxed);
    if (1..=MAX_SORT_MODE + 1).contains(&cached) {
        return cached - 1;
    }
    let m = load_app_settings().sort_mode.unwrap_or(0).min(MAX_SORT_MODE);
    SORT_MODE_CACHE.store(m + 1, Ordering::Relaxed);
    m
}

pub fn set_sort_mode(mode: u8) {
    let m = mode.min(MAX_SORT_MODE);
    update_app_settings(|s| {
        s.sort_mode = (m != 0).then_some(m);
    });
    SORT_MODE_CACHE.store(m + 1, Ordering::Relaxed);
}

/// Parses an ISO-8601 UTC timestamp (`YYYY-MM-DDTHH:MM:SS...`) into Unix epoch seconds.
pub fn parse_iso8601_utc_secs(s: &str) -> Option<u64> {
    let b = s.as_bytes();
    if b.len() < 19
        || b[4] != b'-'
        || b[7] != b'-'
        || !matches!(b[10], b'T' | b't' | b' ')
        || b[13] != b':'
        || b[16] != b':'
    {
        return None;
    }
    let parse_u = |slice: &[u8]| -> Option<u64> {
        let mut v = 0u64;
        for &c in slice {
            if !c.is_ascii_digit() {
                return None;
            }
            v = v * 10 + (c - b'0') as u64;
        }
        Some(v)
    };
    let year = parse_u(&b[0..4])? as i64;
    let month = parse_u(&b[5..7])? as u32;
    let day = parse_u(&b[8..10])? as u32;
    let hour = parse_u(&b[11..13])?;
    let min = parse_u(&b[14..16])?;
    let sec = parse_u(&b[17..19])?;
    if year < 1970 || !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || min > 59 || sec > 60 {
        return None;
    }
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = (y - era * 400) as u64;
    let mp = if month > 2 { (month - 3) as u64 } else { (month + 9) as u64 };
    let doy = (153 * mp + 2) / 5 + (day as u64) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe as i64 - 719_468;
    if days < 0 {
        return None;
    }
    Some((days as u64) * 86_400 + hour * 3_600 + min * 60 + sec.min(59))
}

#[derive(Deserialize)]
struct RhiPlaySession {
    #[serde(default, alias = "start")]
    #[serde(rename = "Start")]
    start: String,
    #[serde(default, alias = "end")]
    #[serde(rename = "End")]
    end: String,
}

#[derive(Deserialize)]
struct RhiPlaySessionsFile {
    #[serde(default, alias = "games")]
    #[serde(rename = "Games")]
    games: HashMap<String, Vec<RhiPlaySession>>,
}

fn parse_play_sessions_json(text: &str) -> HashMap<String, u64> {
    let Ok(parsed) = serde_json::from_str::<RhiPlaySessionsFile>(text.trim_start_matches('\u{feff}'))
    else {
        return HashMap::new();
    };
    let mut map: HashMap<String, u64> = HashMap::with_capacity(parsed.games.len() * 2);
    for (key, sessions) in parsed.games {
        let mut best = 0u64;
        for s in &sessions {
            let ts = parse_iso8601_utc_secs(&s.end)
                .or_else(|| parse_iso8601_utc_secs(&s.start))
                .unwrap_or(0);
            if ts > best {
                best = ts;
            }
        }
        if best == 0 {
            continue;
        }
        let kl = key.to_lowercase();
        if let Some((name, _)) = kl.split_once('|') {
            let entry = map.entry(name.to_string()).or_insert(0);
            if best > *entry {
                *entry = best;
            }
        }
        let entry = map.entry(kl).or_insert(0);
        if best > *entry {
            *entry = best;
        }
    }
    map
}

fn load_profile_mtimes() -> HashMap<u32, u64> {
    let mut out = HashMap::new();
    let Ok(rd) = fs::read_dir(profiles_dir()) else {
        return out;
    };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_lowercase();
        let Some(stem) = name.strip_suffix(".ini") else {
            continue;
        };
        let Some((_, hex)) = stem.rsplit_once("__") else {
            continue;
        };
        if hex.len() != 8 {
            continue;
        }
        let Ok(hash) = u32::from_str_radix(hex, 16) else {
            continue;
        };
        let ts = e
            .metadata()
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        if ts > 0 {
            let slot = out.entry(hash).or_insert(0);
            if ts > *slot {
                *slot = ts;
            }
        }
    }
    out
}

/// Computes each game's last-played Unix timestamp (seconds, `0` if never played) using
/// one read of RHI's `play_sessions.json` (when RHI sync is on) plus one scan of `data\profiles\`
/// as fallback for manual games.
pub fn load_play_timestamps_for(games: &[GameEntry]) -> Vec<u64> {
    let rhi_ts = if is_rhi_sync_enabled() {
        rhi_library_path_fast()
            .parent()
            .map(|dir| dir.join("play_sessions.json"))
            .and_then(|p| fs::read_to_string(p).ok())
            .map(|text| parse_play_sessions_json(&text))
            .unwrap_or_default()
    } else {
        HashMap::new()
    };
    let prof_ts = load_profile_mtimes();
    let mut out = Vec::with_capacity(games.len());
    for g in games {
        let name_lc = g.name.to_lowercase();
        let mut ts = if !g.source.is_empty() {
            let full = format!("{name_lc}|{}", g.source.to_lowercase());
            rhi_ts.get(&full).copied().unwrap_or(0)
        } else {
            0
        };
        if ts == 0 {
            ts = rhi_ts.get(&name_lc).copied().unwrap_or(0);
        }
        if ts == 0 {
            let h1 = fnv1a_32_lower_dir(&g.install_path);
            ts = prof_ts.get(&h1).copied().unwrap_or(0);
            if ts == 0 && !g.library_path.is_empty() {
                let h2 = fnv1a_32_lower_dir(&g.library_path);
                ts = prof_ts.get(&h2).copied().unwrap_or(0);
            }
        }
        out.push(ts);
    }
    out
}

/// Returns `0` (Ask), `1` (Keep), or `2` (Delete).
pub fn profile_on_remove_mode() -> u8 {
    let cached = PROFILE_REMOVE_CACHE.load(Ordering::Relaxed);
    if (1..=3).contains(&cached) {
        return cached - 1;
    }
    let s = load_app_settings();
    let mode = if s.keep_profile_on_remove.unwrap_or(false) {
        1
    } else if s.delete_profile_on_remove.unwrap_or(false) {
        2
    } else {
        0
    };
    PROFILE_REMOVE_CACHE.store(mode + 1, Ordering::Relaxed);
    mode
}

pub fn set_profile_on_remove_mode(mode: u8) {
    let m = mode.min(2);
    update_app_settings(|s| {
        s.keep_profile_on_remove = (m == 1).then_some(true);
        s.delete_profile_on_remove = (m == 2).then_some(true);
    });
    PROFILE_REMOVE_CACHE.store(m + 1, Ordering::Relaxed);
}

pub fn has_saved_profile(entry: &GameEntry) -> bool {
    profile_ini_path(&entry.install_path).is_file()
        || (!entry.library_path.is_empty() && profile_ini_path(&entry.library_path).is_file())
        || Path::new(&entry.install_path).join(CONFIG_FILE_NAME).is_file()
}

/// Computes whether each game has a saved profile using a single directory scan of `data\profiles\`.
pub fn load_profile_flags_for(games: &[GameEntry], exists_flags: &[bool]) -> Vec<bool> {
    let mut hashes: HashSet<u32> = HashSet::new();
    if let Ok(rd) = fs::read_dir(profiles_dir()) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_lowercase();
            let Some(stem) = name.strip_suffix(".ini") else {
                continue;
            };
            let Some((_, hex)) = stem.rsplit_once("__") else {
                continue;
            };
            if hex.len() == 8 {
                if let Ok(h) = u32::from_str_radix(hex, 16) {
                    hashes.insert(h);
                }
            }
        }
    }
    let mut out = Vec::with_capacity(games.len());
    for (i, g) in games.iter().enumerate() {
        let has = hashes.contains(&fnv1a_32_lower_dir(&g.install_path))
            || (!g.library_path.is_empty()
                && hashes.contains(&fnv1a_32_lower_dir(&g.library_path)))
            || (exists_flags.get(i).copied().unwrap_or(false)
                && Path::new(&g.install_path).join(CONFIG_FILE_NAME).is_file());
        out.push(has);
    }
    out
}

pub fn delete_saved_profile(entry: &GameEntry) {
    for p in [
        profile_ini_path(&entry.install_path),
        Path::new(&entry.install_path).join(CONFIG_FILE_NAME),
    ] {
        if p.is_file() {
            clear_readonly(&p);
            let _ = fs::remove_file(&p);
        }
    }
    if !entry.library_path.is_empty() && !entry.library_path.eq_ignore_ascii_case(&entry.install_path) {
        let lp = profile_ini_path(&entry.library_path);
        if lp.is_file() {
            clear_readonly(&lp);
            let _ = fs::remove_file(&lp);
        }
    }
}

pub fn is_auto_update_enabled() -> bool {
    match AUTO_UPDATE_CACHE.load(Ordering::Relaxed) {
        1 => false,
        2 => true,
        _ => {
            let v = load_app_settings().auto_check_updates.unwrap_or(true);
            AUTO_UPDATE_CACHE.store(if v { 2 } else { 1 }, Ordering::Relaxed);
            v
        }
    }
}

pub fn set_auto_update_enabled(enabled: bool) {
    update_app_settings(|s| s.auto_check_updates = Some(enabled));
    AUTO_UPDATE_CACHE.store(if enabled { 2 } else { 1 }, Ordering::Relaxed);
}

pub fn last_update_check_unix() -> u64 {
    load_app_settings().last_update_check_unix.unwrap_or(0)
}

pub fn set_last_update_check_unix(ts: u64) {
    update_app_settings(|s| s.last_update_check_unix = Some(ts));
}

pub fn current_unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg_attr(test, allow(dead_code))]
pub fn update_uninstall_display_version(version: &str) {
    unsafe {
        let mut hkey: HKEY = std::ptr::null_mut();
        let sub_w = to_wide(r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Anti-Deadzone Manager");
        if RegOpenKeyExW(HKEY_CURRENT_USER, sub_w.as_ptr(), 0, KEY_WRITE, &mut hkey) == 0 {
            let name_w = to_wide("DisplayVersion");
            let val_w = to_wide(version);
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

pub fn is_rhi_sync_enabled() -> bool {
    match RHI_SYNC_CACHE.load(Ordering::Relaxed) {
        1 => false,
        2 => true,
        _ => {
            let v = load_app_settings().rhi_sync.unwrap_or(true);
            RHI_SYNC_CACHE.store(if v { 2 } else { 1 }, Ordering::Relaxed);
            v
        }
    }
}

pub fn set_rhi_sync_enabled(enabled: bool) {
    update_app_settings(|s| s.rhi_sync = Some(enabled));
    RHI_SYNC_CACHE.store(if enabled { 2 } else { 1 }, Ordering::Relaxed);
}

pub fn is_rhi_auto_install_enabled() -> bool {
    match RHI_AUTO_INSTALL_CACHE.load(Ordering::Relaxed) {
        1 => false,
        2 => true,
        _ => {
            let v = load_app_settings().rhi_auto_install.unwrap_or(true);
            RHI_AUTO_INSTALL_CACHE.store(if v { 2 } else { 1 }, Ordering::Relaxed);
            v
        }
    }
}

pub fn set_rhi_auto_install_enabled(enabled: bool) {
    update_app_settings(|s| s.rhi_auto_install = Some(enabled));
    RHI_AUTO_INSTALL_CACHE.store(if enabled { 2 } else { 1 }, Ordering::Relaxed);
}

static MANUAL_RHI_CACHE: Mutex<Option<Option<PathBuf>>> = Mutex::new(None);
static RHI_PATH_GEN: AtomicU64 = AtomicU64::new(1);

pub fn rhi_path_generation() -> u64 {
    RHI_PATH_GEN.load(Ordering::Relaxed)
}

pub fn load_manual_rhi_path() -> Option<PathBuf> {
    let mut guard = MANUAL_RHI_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(cached) = guard.as_ref() {
        return cached.as_ref().filter(|p| p.is_file()).cloned();
    }
    let loaded = load_app_settings()
        .rhi_library_path
        .map(PathBuf::from)
        .filter(|p| p.is_file());
    *guard = Some(loaded.clone());
    loaded
}

pub fn save_manual_rhi_path(path: Option<PathBuf>) {
    update_app_settings(|s| {
        s.rhi_library_path = path.as_ref().map(|p| p.to_string_lossy().into_owned());
    });
    let mut guard = MANUAL_RHI_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    *guard = Some(path.filter(|p| p.is_file()));
    RHI_PATH_GEN.fetch_add(1, Ordering::Relaxed);
}

pub fn load_hdr_nits() -> f32 {
    load_app_settings()
        .hdr_nits
        .filter(|v| v.is_finite())
        .map(|v| v.clamp(MIN_HDR_NITS, MAX_HDR_NITS).round())
        .unwrap_or(DEFAULT_HDR_NITS)
}

pub fn save_hdr_nits(nits: f32) {
    update_app_settings(|s| {
        s.hdr_nits = Some(nits.clamp(MIN_HDR_NITS, MAX_HDR_NITS).round());
    });
}

pub fn normalize_overlay_scale(scale: f32) -> f32 {
    if !scale.is_finite() {
        return DEFAULT_OVERLAY_SCALE;
    }
    let clamped = scale.clamp(MIN_OVERLAY_SCALE, MAX_OVERLAY_SCALE);
    ((clamped * 20.0).round() / 20.0).clamp(MIN_OVERLAY_SCALE, MAX_OVERLAY_SCALE)
}

pub fn load_overlay_scale() -> f32 {
    load_app_settings()
        .overlay_scale
        .map(normalize_overlay_scale)
        .unwrap_or(DEFAULT_OVERLAY_SCALE)
}

pub fn save_overlay_scale(scale: f32) {
    update_app_settings(|s| {
        s.overlay_scale = Some(normalize_overlay_scale(scale));
    });
}

/// Checks saved custom path, standard %LOCALAPPDATA%\RHI, and common portable locations (no process scan).
pub fn rhi_library_path_fast() -> PathBuf {
    if let Some(manual) = load_manual_rhi_path() {
        return manual;
    }
    let standard = rhi_data_dir().join("game_library.json");
    if standard.is_file() {
        return standard;
    }
    for cand in [
        r"D:\Programs\RHI\Data\game_library.json",
        r"C:\Programs\RHI\Data\game_library.json",
    ] {
        let p = PathBuf::from(cand);
        if p.is_file() {
            return p;
        }
    }
    standard
}

/// Checks running RHI.exe processes for a portable Data\game_library.json and remembers it permanently.
pub fn discover_running_rhi() -> Option<PathBuf> {
    for (pid, name, _) in process_snapshot() {
        if name.eq_ignore_ascii_case("rhi") {
            if let Some(img) = process_image(pid) {
                if let Some(dir) = img.parent() {
                    for cand in [
                        dir.join("Data").join("game_library.json"),
                        dir.join("game_library.json"),
                    ] {
                        if cand.is_file() {
                            save_manual_rhi_path(Some(cand.clone()));
                            return Some(cand);
                        }
                    }
                }
            }
        }
    }
    None
}

pub fn rhi_library_path() -> PathBuf {
    let fast = rhi_library_path_fast();
    if fast.is_file() {
        return fast;
    }
    if let Some(found) = discover_running_rhi() {
        return found;
    }
    fast
}

pub fn is_rhi_connected() -> bool {
    rhi_library_path_fast().is_file()
}

fn resolve_rhi_library_from_picked_with_standard(
    picked: &Path,
    standard_lib: &Path,
) -> Result<PathBuf, String> {
    if picked
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("json"))
        && picked.is_file()
    {
        return Ok(picked.to_path_buf());
    }
    if let Some(dir) = picked.parent() {
        let portable = dir.join("Data").join("game_library.json");
        if portable.is_file() {
            return Ok(portable);
        }
        let direct = dir.join("game_library.json");
        if direct.is_file() {
            return Ok(direct);
        }
    }
    if standard_lib.is_file() {
        return Ok(standard_lib.to_path_buf());
    }
    Err("No RHI game library found — open RHI at least once, then try again.".to_string())
}

/// Resolves a user-picked `RHI.exe` (or fallback `game_library.json`) into the actual library path.
pub fn resolve_rhi_library_from_picked(picked: &Path) -> Result<PathBuf, String> {
    let standard = rhi_data_dir().join("game_library.json");
    resolve_rhi_library_from_picked_with_standard(picked, &standard)
}

/// Derives a friendly game name from a chosen executable path, skipping generic subfolders.
pub fn friendly_game_name_from_exe(exe: &Path) -> String {
    let skip = [
        "game", "bin", "binaries", "win64", "win32", "x64", "x86", "retail", "shipping", "release",
        "build", "engine", "dx11", "dx12", "griffin", "gtaiv", "shproto", "stalker2", "townfall",
        "asc", "squirrelgun", "atomicheart", "legobatmanlotdk",
    ];
    if let Some(parent) = exe.parent() {
        for comp in parent.components().rev() {
            let s = comp.as_os_str().to_string_lossy();
            if s.len() <= 3 && s.ends_with(':') {
                break;
            }
            if !skip.contains(&s.to_lowercase().as_str()) {
                let clean = s.trim().trim_end_matches('.');
                if !clean.is_empty() && clean != "\\" && clean != "/" {
                    return clean.to_string();
                }
            }
        }
    }
    exe.file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Game")
        .to_string()
}

fn load_manual_entries(path: &Path) -> Vec<GameEntry> {
    let Ok(text) = fs::read_to_string(path) else {
        return Vec::new();
    };
    serde_json::from_str::<Vec<GameEntry>>(text.trim_start_matches('\u{feff}')).unwrap_or_default()
}

fn save_manual_entries(entries: &[GameEntry]) {
    if let Ok(json) = serde_json::to_string_pretty(entries) {
        let _ = atomic_write(&manual_db_path(), json.as_bytes());
    }
}

/// Lightweight heuristic to detect whether a manually selected `.exe` looks like a game.
/// Zero idle/in-game cost (called once when the user picks a file via `+`).
pub fn looks_like_game_exe(exe: &Path) -> bool {
    let path_lc = exe.to_string_lossy().replace('/', "\\").to_lowercase();
    for marker in [
        r"\steamapps\common\",
        r"\xboxgames\",
        r"\epic games\",
        r"\gog galaxy\games\",
        r"\ubisoft game launcher\games\",
        r"\ea games\",
        r"\origin games\",
    ] {
        if path_lc.contains(marker) {
            return true;
        }
    }
    for dll in read_pe_imported_dlls(exe) {
        let dl = dll.to_lowercase();
        for prefix in [
            "xinput",
            "dinput",
            "windows.gaming.input",
            "sdl2",
            "sdl3",
            "d3d9",
            "d3d10",
            "d3d11",
            "d3d12",
            "dxgi",
            "vulkan-1",
            "opengl32",
            "xaudio",
            "openal",
            "fmod",
            "bink",
            "steam_api",
            "eossdk",
            "unityplayer",
            "physx",
            "nvngx",
            "amd_ags",
        ] {
            if dl.starts_with(prefix) {
                return true;
            }
        }
    }
    if let Some(dir) = exe.parent() {
        if let Ok(rd) = fs::read_dir(dir) {
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().to_lowercase();
                if !name.ends_with(".dll") {
                    continue;
                }
                for prefix in [
                    "unityplayer.dll",
                    "gameassembly.dll",
                    "sdl2.dll",
                    "sdl3.dll",
                    "steam_api",
                    "eossdk",
                    "fmod",
                    "bink",
                    "xinput",
                    "physx",
                    "oo2core",
                    "nvngx_dlss",
                    "d3dcompiler",
                ] {
                    if name.starts_with(prefix) {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// Adds or updates a manually selected game executable in data\games.json.
/// Works accurately even in folders with multiple executables.
pub fn add_manual_game_exe(exe: &Path) -> Result<GameEntry, String> {
    if !exe.is_file() || !exe.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")) {
        return Err("Please select a valid .exe file.".to_string());
    }
    let dir = exe
        .parent()
        .ok_or_else(|| "Could not determine game folder.".to_string())?;
    let lib_dir = trim_end_slash(&dir.to_string_lossy());
    let lib_lower = lib_dir.to_lowercase();
    if lib_lower.contains(r"\windowsapps\") {
        return Err("Cannot write into WindowsApps — pick the game's folder under C:\\XboxGames\\ instead.".to_string());
    }
    if lib_lower.contains(r"\windows\") || lib_lower.starts_with(r"c:\windows") {
        return Err("Cannot add system executables from the Windows folder.".to_string());
    }
    if let Ok(cur_exe) = std::env::current_exe() {
        if let Some(self_dir) = cur_exe.parent() {
            let self_lc = trim_end_slash(&self_dir.to_string_lossy()).to_lowercase();
            if lib_lower == self_lc {
                return Err("Cannot add Anti-Deadzone Manager itself.".to_string());
            }
        }
    }
    let name = friendly_game_name_from_exe(exe);

    let mut entry = GameEntry {
        name,
        install_path: lib_dir.clone(),
        library_path: lib_dir.clone(),
        source: "Manual".to_string(),
        from_rhi: false,
        launch_exe: Some(exe.to_path_buf()),
        ..Default::default()
    };
    entry.resolve_launch(Some(exe.to_path_buf()));

    let mut list = load_manual_entries(&manual_db_path());
    let target_lower = entry.install_path.to_lowercase();
    let mut updated = false;
    for existing in &mut list {
        let ex_clean = runtime_dir(&existing.install_path).to_lowercase();
        if ex_clean == target_lower || existing.install_path.eq_ignore_ascii_case(&lib_dir) {
            existing.install_path = entry.install_path.clone();
            existing.launch_exe = Some(exe.to_path_buf());
            existing.name = entry.name.clone();
            updated = true;
            break;
        }
    }
    if !updated {
        list.push(GameEntry {
            name: entry.name.clone(),
            install_path: lib_dir,
            source: "Manual".to_string(),
            from_rhi: false,
            launch_exe: Some(exe.to_path_buf()),
            ..Default::default()
        });
    }
    save_manual_entries(&list);
    Ok(entry)
}

pub fn remove_manual_game(entry: &GameEntry) {
    let mut list = load_manual_entries(&manual_db_path());
    let target = entry.install_path.to_lowercase();
    let lib = entry.library_path.to_lowercase();
    let before = list.len();
    list.retain(|g| {
        let gp = trim_end_slash(&g.install_path).to_lowercase();
        let gr = runtime_dir(&g.install_path).to_lowercase();
        gp != target && gr != target && (lib.is_empty() || (gp != lib && gr != lib))
    });
    if list.len() != before {
        save_manual_entries(&list);
    }
}

fn manual_db_path() -> PathBuf {
    data_dir().join("games.json")
}

fn excluded_db_path() -> PathBuf {
    data_dir().join("excluded.json")
}

pub fn trim_end_slash(p: &str) -> String {
    p.replace('/', "\\").trim_end_matches('\\').to_string()
}

// Organized RecompLauncher packages ship a launcher and a same-named stub
// at the root. Only redirect when the nested runtime has a matching stub.
fn runtime_dir(path: &str) -> String {
    let clean = trim_end_slash(path);
    let root = Path::new(&clean);
    if root.is_absolute() && root.join("recomplauncher.json").is_file() {
        let game = root.join("game");
        if let Some(exe) = game.to_str().and_then(find_main_exe) {
            if exe.file_name().is_some_and(|name| root.join(name).is_file()) {
                return game.to_string_lossy().into_owned();
            }
        }
    }
    clean
}

fn launcher_root(dir: &str) -> Option<&str> {
    let path = Path::new(dir);
    if !path.file_name()?.to_str()?.eq_ignore_ascii_case("game") {
        return None;
    }
    let root = path.parent()?.to_str()?;
    runtime_dir(root).eq_ignore_ascii_case(dir).then_some(root)
}

pub fn load_excluded() -> HashSet<String> {
    let p = excluded_db_path();
    let Ok(text) = fs::read_to_string(p) else {
        return HashSet::new();
    };
    let clean = text.trim_start_matches('\u{feff}');
    let Ok(list) = serde_json::from_str::<Vec<String>>(clean) else {
        return HashSet::new();
    };
    list.into_iter()
        .map(|s| runtime_dir(&s).to_lowercase())
        .collect()
}

fn save_excluded(set: &HashSet<String>) {
    let mut list: Vec<String> = set.iter().cloned().collect();
    list.sort();
    if let Ok(json) = serde_json::to_string_pretty(&list) {
        let _ = atomic_write(&excluded_db_path(), json.as_bytes());
    }
}

pub fn add_excluded(install_path: &str) {
    let mut set = load_excluded();
    if set.insert(trim_end_slash(install_path).to_lowercase()) {
        save_excluded(&set);
    }
}

pub fn remove_excluded(install_path: &str) {
    let mut set = load_excluded();
    if set.remove(&trim_end_slash(install_path).to_lowercase()) {
        save_excluded(&set);
    }
}

fn game_hidden_keys(entry: &GameEntry) -> Vec<String> {
    let mut keys = Vec::with_capacity(3);
    let primary = trim_end_slash(&entry.exclusion_key()).to_lowercase();
    if !primary.is_empty() {
        keys.push(primary);
    }
    let install = trim_end_slash(&entry.install_path).to_lowercase();
    if !install.is_empty() && !keys.contains(&install) {
        keys.push(install);
    }
    if !entry.library_path.is_empty() {
        let lib = trim_end_slash(&entry.library_path).to_lowercase();
        if !lib.is_empty() && !keys.contains(&lib) {
            keys.push(lib);
        }
    }
    keys
}

fn normalize_hidden_set(list: &[String]) -> HashSet<String> {
    list.iter()
        .map(|s| trim_end_slash(s).to_lowercase())
        .filter(|s| !s.is_empty())
        .collect()
}

fn hide_key_in_settings(s: &mut AppSettings, key: &str, was_installed: bool) -> bool {
    let norm = trim_end_slash(key).to_lowercase();
    if norm.is_empty() {
        return false;
    }
    let mut changed = false;
    if !s.hidden_games.iter().any(|k| trim_end_slash(k).to_lowercase() == norm) {
        s.hidden_games.push(norm.clone());
        changed = true;
    }
    if was_installed {
        if !s
            .hidden_was_installed
            .iter()
            .any(|k| trim_end_slash(k).to_lowercase() == norm)
        {
            s.hidden_was_installed.push(norm);
            s.hidden_was_installed.sort();
            s.hidden_was_installed.dedup();
            changed = true;
        }
    } else {
        let before = s.hidden_was_installed.len();
        s.hidden_was_installed
            .retain(|k| trim_end_slash(k).to_lowercase() != norm);
        if s.hidden_was_installed.len() != before {
            changed = true;
        }
    }
    if changed {
        s.hidden_games.sort();
        s.hidden_games.dedup();
    }
    changed
}

fn unhide_keys_in_settings(s: &mut AppSettings, keys: &[String]) -> (bool, bool) {
    let before = s.hidden_games.len();
    s.hidden_games.retain(|existing| {
        let norm = trim_end_slash(existing).to_lowercase();
        !keys.iter().any(|k| k == &norm)
    });
    let changed = s.hidden_games.len() != before;
    let before_inst = s.hidden_was_installed.len();
    s.hidden_was_installed.retain(|existing| {
        let norm = trim_end_slash(existing).to_lowercase();
        !keys.iter().any(|k| k == &norm)
    });
    let was_installed = s.hidden_was_installed.len() != before_inst;
    (changed || was_installed, was_installed)
}

fn restore_all_in_settings(s: &mut AppSettings) -> (usize, HashSet<String>) {
    let count = normalize_hidden_set(&s.hidden_games).len();
    let was_inst = normalize_hidden_set(&s.hidden_was_installed);
    if !s.hidden_games.is_empty() {
        s.hidden_games.clear();
    }
    if !s.hidden_was_installed.is_empty() {
        s.hidden_was_installed.clear();
    }
    (count, was_inst)
}

pub fn load_hidden_games() -> HashSet<String> {
    normalize_hidden_set(&load_app_settings().hidden_games)
}

pub fn is_game_hidden(hidden: &HashSet<String>, entry: &GameEntry) -> bool {
    if hidden.is_empty() {
        return false;
    }
    game_hidden_keys(entry).iter().any(|k| hidden.contains(k))
}

pub fn hide_game(entry: &GameEntry, was_installed: bool) {
    let key = entry.exclusion_key();
    {
        let _guard = SETTINGS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut s = load_app_settings();
        if hide_key_in_settings(&mut s, &key, was_installed) {
            save_app_settings(&s);
        }
    }
    add_excluded(&key);
}

pub fn unhide_game(entry: &GameEntry) -> bool {
    let keys = game_hidden_keys(entry);
    if keys.is_empty() {
        return false;
    }
    let _guard = SETTINGS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut s = load_app_settings();
    let (changed, was_installed) = unhide_keys_in_settings(&mut s, &keys);
    if changed {
        save_app_settings(&s);
    }
    was_installed
}

pub fn restore_all_hidden_games() -> (usize, HashSet<String>) {
    let _guard = SETTINGS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut s = load_app_settings();
    let (count, was_inst) = restore_all_in_settings(&mut s);
    if count > 0 || !was_inst.is_empty() {
        save_app_settings(&s);
    }
    (count, was_inst)
}

pub fn load_dxvk_blacklist() -> HashSet<String> {
    let mut names = HashSet::new();
    let path = rhi_files()[2].clone();
    let Ok(text) = fs::read_to_string(path) else {
        return names;
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(text.trim_start_matches('\u{feff}'))
    else {
        return names;
    };
    if let Some(arr) = val.get("dxvkBlacklist").and_then(|v| v.as_array()) {
        for el in arr {
            if let Some(s) = el.as_str() {
                if !s.trim().is_empty() {
                    names.insert(s.to_lowercase());
                }
            }
        }
    }
    names
}

pub fn load_rhi_blacklist() -> (HashSet<String>, Vec<String>) {
    let mut names = HashSet::new();
    let mut prefixes = Vec::new();
    let path = rhi_files()[2].clone();
    let Ok(text) = fs::read_to_string(path) else {
        return (names, prefixes);
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(text.trim_start_matches('\u{feff}'))
    else {
        return (names, prefixes);
    };
    for key in ["blacklist", "dxvkBlacklist"] {
        if let Some(arr) = val.get(key).and_then(|v| v.as_array()) {
            for el in arr {
                if let Some(s) = el.as_str() {
                    if !s.trim().is_empty() {
                        names.insert(s.to_lowercase());
                    }
                }
            }
        }
    }
    if let Some(arr) = val.get("blacklistPrefixes").and_then(|v| v.as_array()) {
        for el in arr {
            if let Some(s) = el.as_str() {
                if !s.trim().is_empty() {
                    prefixes.push(s.to_lowercase());
                }
            }
        }
    }
    (names, prefixes)
}

const STARTUP_TASK_NAME: &str = "Anti-Deadzone Manager";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
static STARTUP_CACHE: std::sync::atomic::AtomicI8 = std::sync::atomic::AtomicI8::new(-1);

fn run_key_enabled() -> bool {
    unsafe {
        let mut hkey: HKEY = std::ptr::null_mut();
        let sub = to_wide(RUN_KEY_PATH);
        if RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, KEY_READ, &mut hkey) != 0 {
            return false;
        }
        let val_name = to_wide(RUN_VALUE_NAME);
        let mut size: u32 = 0;
        let mut kind: u32 = 0;
        let ok = RegQueryValueExW(
            hkey,
            val_name.as_ptr(),
            std::ptr::null_mut(),
            &mut kind,
            std::ptr::null_mut(),
            &mut size,
        ) == 0
            && size > 2;
        RegCloseKey(hkey);
        ok
    }
}

fn set_run_key(enabled: bool) {
    unsafe {
        let mut hkey: HKEY = std::ptr::null_mut();
        let sub = to_wide(RUN_KEY_PATH);
        let mut disp: u32 = 0;
        if RegCreateKeyExW(
            HKEY_CURRENT_USER,
            sub.as_ptr(),
            0,
            std::ptr::null(),
            0,
            KEY_WRITE,
            std::ptr::null(),
            &mut hkey,
            &mut disp,
        ) != 0
        {
            return;
        }
        let val_name = to_wide(RUN_VALUE_NAME);
        if enabled {
            if let Ok(exe) = std::env::current_exe() {
                let cmd = format!("\"{}\" --tray", exe.display());
                let w = to_wide(&cmd);
                RegSetValueExW(
                    hkey,
                    val_name.as_ptr(),
                    0,
                    REG_SZ,
                    w.as_ptr() as *const u8,
                    (w.len() * 2) as u32,
                );
            }
        } else {
            RegDeleteValueW(hkey, val_name.as_ptr());
        }
        RegCloseKey(hkey);
    }
}

pub fn is_process_elevated() -> bool {
    #[link(name = "advapi32")]
    extern "system" {
        fn OpenProcessToken(process: isize, access: u32, token: *mut isize) -> i32;
        fn GetTokenInformation(
            token: isize,
            class: u32,
            info: *mut u32,
            len: u32,
            ret_len: *mut u32,
        ) -> i32;
    }
    unsafe {
        let mut token: isize = 0;
        if OpenProcessToken(-1isize /* GetCurrentProcess() */, 0x0008 /* TOKEN_QUERY */, &mut token) == 0 {
            return false;
        }
        let mut elev: u32 = 0;
        let mut ret: u32 = 0;
        let ok = GetTokenInformation(token, 20 /* TokenElevation */, &mut elev, 4, &mut ret) != 0;
        CloseHandle(token as _);
        ok && elev != 0
    }
}

fn startup_task_exists() -> bool {
    use std::os::windows::process::CommandExt;
    std::process::Command::new("schtasks.exe")
        .args(["/Query", "/TN", STARTUP_TASK_NAME])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn run_ps_elevated_if_needed(script: &str) -> bool {
    use std::os::windows::process::CommandExt;
    let encoded = encode_ps_utf16_b64(script);
    if is_process_elevated() {
        return std::process::Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-WindowStyle",
                "Hidden",
                "-EncodedCommand",
                &encoded,
            ])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
    }
    #[repr(C)]
    struct ShellExecuteInfoW {
        cb_size: u32,
        f_mask: u32,
        hwnd: isize,
        lp_verb: *const u16,
        lp_file: *const u16,
        lp_parameters: *const u16,
        lp_directory: *const u16,
        n_show: i32,
        h_inst_app: isize,
        lp_id_list: *mut std::ffi::c_void,
        lp_class: *const u16,
        hkey_class: isize,
        dw_hot_key: u32,
        h_icon_or_monitor: isize,
        h_process: isize,
    }
    #[link(name = "shell32")]
    extern "system" {
        fn ShellExecuteExW(p_exec_info: *mut ShellExecuteInfoW) -> i32;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn WaitForSingleObject(h_handle: isize, dw_milliseconds: u32) -> u32;
    }
    let op = to_wide("runas");
    let file = to_wide("powershell.exe");
    let params = to_wide(&format!(
        "-NoProfile -NonInteractive -WindowStyle Hidden -EncodedCommand {encoded}"
    ));
    let mut sei: ShellExecuteInfoW = unsafe { std::mem::zeroed() };
    sei.cb_size = std::mem::size_of::<ShellExecuteInfoW>() as u32;
    sei.f_mask = 0x0000_0040; // SEE_MASK_NOCLOSEPROCESS
    sei.lp_verb = op.as_ptr();
    sei.lp_file = file.as_ptr();
    sei.lp_parameters = params.as_ptr();
    sei.n_show = 0; // SW_HIDE
    let ok = unsafe { ShellExecuteExW(&mut sei) };
    if ok == 0 {
        return false;
    }
    if sei.h_process != 0 {
        unsafe {
            WaitForSingleObject(sei.h_process, 15_000);
            CloseHandle(sei.h_process as _);
        }
    }
    true
}

static STARTUP_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Queries startup task status off-thread so WM_PAINT / tray menu never spawn schtasks.exe on UI thread.
pub fn prime_startup_mode() -> i8 {
    use std::sync::atomic::Ordering;
    let cached = STARTUP_CACHE.load(Ordering::Relaxed);
    if cached >= 0 {
        return cached;
    }
    let mode = if startup_task_exists() {
        1
    } else if run_key_enabled() {
        2
    } else {
        0
    };
    STARTUP_CACHE.store(mode, Ordering::Relaxed);
    mode
}

/// Non-blocking UI getter: returns cached value (falls back to fast Registry Run check until primed).
pub fn get_startup_mode() -> i8 {
    use std::sync::atomic::Ordering;
    let cached = STARTUP_CACHE.load(Ordering::Relaxed);
    if cached >= 0 {
        cached
    } else if run_key_enabled() {
        2
    } else {
        0
    }
}

pub fn get_start_with_windows() -> bool {
    get_startup_mode() != 0
}

pub fn set_start_with_windows_async(
    enabled: bool,
    relaunch_show_window: Option<bool>,
    on_done: impl FnOnce(bool) + Send + 'static,
) {
    use std::sync::atomic::Ordering;
    // Flip UI toggle immediately (0 ms perceived latency).
    STARTUP_CACHE.store(if enabled { 1 } else { 0 }, Ordering::Relaxed);
    std::thread::spawn(move || {
        let _guard = STARTUP_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let did_relaunch = set_start_with_windows_inner(enabled, relaunch_show_window);
        on_done(did_relaunch);
    });
}

fn set_start_with_windows_inner(enabled: bool, relaunch_show_window: Option<bool>) -> bool {
    use std::sync::atomic::Ordering;
    if enabled {
        if let Ok(exe) = std::env::current_exe() {
            let exe_s = exe.to_string_lossy().replace('\'', "''");
            let dir_s = exe
                .parent()
                .map(|d| d.to_string_lossy().replace('\'', "''"))
                .unwrap_or_else(|| ".".to_string());
            let task_s = STARTUP_TASK_NAME.replace('\'', "''");
            let relaunch_cmd = match relaunch_show_window {
                Some(true) if !is_process_elevated() => format!(
                    "; if ($?) {{ Start-Process -FilePath '{exe_s}' -ArgumentList '--wait-mutex' -WorkingDirectory '{dir_s}' }}"
                ),
                Some(false) if !is_process_elevated() => format!(
                    "; if ($?) {{ Start-Process -FilePath '{exe_s}' -ArgumentList '--tray','--wait-mutex' -WorkingDirectory '{dir_s}' }}"
                ),
                _ => String::new(),
            };
            let will_relaunch = !relaunch_cmd.is_empty();
            let ps = format!(
                "$a=New-ScheduledTaskAction -Execute '{exe_s}' -Argument '--tray' -WorkingDirectory '{dir_s}';\
                 $t=New-ScheduledTaskTrigger -AtLogOn -User $env:USERNAME;\
                 $p=New-ScheduledTaskPrincipal -UserId $env:USERNAME -LogonType Interactive -RunLevel Highest;\
                 $s=New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit ([TimeSpan]::Zero);\
                 Register-ScheduledTask -TaskName '{task_s}' -Action $a -Trigger $t -Principal $p -Settings $s -Force | Out-Null{relaunch_cmd}"
            );
            let ok = run_ps_elevated_if_needed(&ps);
            if startup_task_exists() {
                set_run_key(false);
                STARTUP_CACHE.store(1, Ordering::Relaxed);
                return ok && will_relaunch;
            }
        }
        set_run_key(true);
        STARTUP_CACHE.store(if run_key_enabled() { 2 } else { 0 }, Ordering::Relaxed);
        false
    } else {
        set_run_key(false);
        if startup_task_exists() {
            let task_s = STARTUP_TASK_NAME.replace('\'', "''");
            let ps = format!("Unregister-ScheduledTask -TaskName '{task_s}' -Confirm:$false -ErrorAction SilentlyContinue");
            let _ = run_ps_elevated_if_needed(&ps);
        }
        let mode = if startup_task_exists() {
            1
        } else if run_key_enabled() {
            2
        } else {
            0
        };
        STARTUP_CACHE.store(mode, Ordering::Relaxed);
        false
    }
}

pub fn rhi_files() -> [PathBuf; 3] {
    let library = rhi_library_path();
    let dir = library.parent().unwrap_or_else(|| Path::new(".")).to_path_buf();
    let current = dir.join("manifest-v2.json");
    let manifest = if current.is_file() { current } else { dir.join("manifest.json") };
    [library, dir.join("settings.json"), manifest]
}

pub fn overrides(path: &Path) -> HashMap<String, String> {
    let Ok(text) = fs::read_to_string(path) else { return HashMap::new() };
    let Ok(json) = serde_json::from_str::<serde_json::Value>(text.trim_start_matches('\u{feff}'))
        else { return HashMap::new() };
    let Some(value) = json.get("LaunchExeOverrides").or_else(|| json.get("launchExeOverrides"))
        else { return HashMap::new() };
    // GameNameService saves its dictionary as a JSON string inside settings.json.
    let parsed;
    let map = if let Some(inner) = value.as_str() {
        parsed = serde_json::from_str::<serde_json::Value>(inner).unwrap_or_default();
        &parsed
    } else {
        value
    };
    map.as_object().into_iter().flatten().filter_map(|(name, path)| {
        let path = path.as_str()?.trim().trim_matches('"');
        (!path.is_empty()).then(|| (name.to_lowercase(), path.replace('/', "\\")))
    }).collect()
}

fn launch_choice(
    name: &str, dir: &Path, user: &HashMap<String, String>, manifest: &HashMap<String, String>,
) -> Option<PathBuf> {
    let key = name.to_lowercase();
    user.get(&key).map(PathBuf::from).filter(|p| p.is_absolute() && p.is_file())
        .or_else(|| {
            let path = Path::new(manifest.get(&key)?);
            if path.components().any(|c| !matches!(c, std::path::Component::Normal(_) | std::path::Component::CurDir)) {
                return None;
            }
            let full = dir.join(path);
            full.is_file().then_some(full)
        })
}

fn same_path(a: &Path, b: &Path) -> bool {
    let mut parts = b.iter();
    a.iter().all(|x| parts.next().is_some_and(|y| x.eq_ignore_ascii_case(y))) && parts.next().is_none()
}

pub fn system_xinput_path() -> PathBuf {
    let root = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    root.join("System32").join("xinput1_4.dll")
}

impl GameEntry {
    fn resolve_launch(&mut self, choice: Option<PathBuf>) {
        // RHI can register the runtime directory directly while retaining
        // the launcher in its parent as the explicit launch override.
        let package = launcher_root(&self.library_path).unwrap_or(&self.library_path);
        let root = Path::new(package);
        let auto_dir = runtime_dir(&self.library_path);
        self.install_path = auto_dir.clone();
        self.launch_exe = choice;
        self.runtime_exe = None;
        let Some(exe) = self.launch_exe.as_ref() else { return };
        // A script can start a game, but is not itself a Windows game process.
        if !exe.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")) {
            return;
        }
        let Some(dir) = exe.parent() else { return };
        let mut target = exe.clone();
        if same_path(dir, root) && !same_path(Path::new(&auto_dir), root) {
            if let Some(fname) = exe.file_name() {
                let nested = Path::new(&auto_dir).join(fname);
                if nested.is_file() {
                    target = nested;
                } else if find_main_exe(package).as_deref().is_some_and(|p| same_path(p, exe)) {
                    if let Some(runtime) = find_main_exe(&auto_dir) {
                        target = runtime;
                    }
                }
            } else if find_main_exe(package).as_deref().is_some_and(|p| same_path(p, exe)) {
                if let Some(runtime) = find_main_exe(&auto_dir) {
                    target = runtime;
                }
            }
        }
        if let Some(parent) = target.parent() {
            self.install_path = parent.to_string_lossy().into_owned();
        }
        self.runtime_exe = Some(target);
    }

    fn executable(&self) -> Option<PathBuf> {
        match &self.runtime_exe {
            Some(p) => p.is_file().then(|| p.clone()),
            None => find_main_exe(&self.install_path),
        }
    }

    pub fn has_executable(&self) -> bool {
        Path::new(&self.install_path).is_dir() && self.executable().is_some()
    }

    pub fn exclusion_key(&self) -> String {
        if self.library_path.is_empty() { self.install_path.clone() } else { runtime_dir(&self.library_path) }
    }

    pub fn has_anticheat(&self) -> bool {
        has_anticheat_files(&self.install_path) ||
            (!self.library_path.is_empty() && self.library_path != self.install_path &&
             has_anticheat_files(&self.library_path))
    }

    pub fn settings(&self) -> AntiDeadzoneSettings {
        if self.library_path != self.install_path && !self.library_path.is_empty()
            && !profile_ini_path(&self.install_path).is_file()
            && !Path::new(&self.install_path).join(CONFIG_FILE_NAME).is_file() {
            return read_config(&self.library_path);
        }
        read_config(&self.install_path)
    }
}

pub fn load_all_games() -> Vec<GameEntry> {
    if !is_rhi_sync_enabled() {
        return load_games_from(
            Path::new(""),
            Path::new(""),
            Path::new(""),
            &manual_db_path(),
        );
    }
    let [library, settings, manifest] = rhi_files();
    let mut games = load_games_from(&library, &settings, &manifest, &manual_db_path());
    tracking::apply(&mut games);
    games
}

fn load_games_from(library: &Path, settings: &Path, manifest: &Path, manual: &Path) -> Vec<GameEntry> {
    let user = overrides(settings);
    let defaults = overrides(manifest);
    let mut results = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    // 1. Read RHI's game_library.json (read-only; strip optional UTF-8 BOM from .NET writers)
    if let Ok(text) = fs::read_to_string(library) {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(text.trim_start_matches('\u{feff}')) {
            let mut resolved: HashMap<String, String> = HashMap::new();
            if let Some(obj) = val.get("ResolvedPathCache").and_then(|v| v.as_object()) {
                for (k, v) in obj {
                    if let Some(s) = v.as_str() {
                        if !s.trim().is_empty() {
                            resolved.insert(trim_end_slash(k).to_lowercase(), trim_end_slash(s));
                        }
                    }
                }
            }
            for list_name in ["Games", "ManualGames"] {
                if let Some(arr) = val.get(list_name).and_then(|v| v.as_array()) {
                    for item in arr {
                        let name = item
                            .get("Name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let mut path = item
                            .get("InstallPath")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let src = item
                            .get("Source")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        if name.trim().is_empty() {
                            continue;
                        }
                        let k0 = trim_end_slash(&path).to_lowercase();
                        let k1 = format!("{}|{}", name, src).to_lowercase();
                        let k2 = name.to_lowercase();
                        if let Some(r0) = resolved.get(&k0) {
                            if Path::new(r0).is_dir() {
                                path = r0.clone();
                            }
                        } else if let Some(r1) = resolved.get(&k1) {
                            if Path::new(r1).is_dir() {
                                path = r1.clone();
                            }
                        } else if let Some(r2) = resolved.get(&k2) {
                            if Path::new(r2).is_dir() {
                                path = r2.clone();
                            }
                        }
                        let clean = trim_end_slash(&path);
                        if clean.is_empty() {
                            continue;
                        }
                        let steam_app_id = item
                            .get("SteamAppId")
                            .and_then(|v| v.as_u64())
                            .filter(|&id| id > 0 && id <= u32::MAX as u64)
                            .map(|id| id as u32);
                        if seen.insert(clean.to_lowercase()) {
                            let choice = launch_choice(&name, Path::new(&clean), &user, &defaults);
                            let mut entry = GameEntry {
                                name,
                                library_path: clean,
                                source: src,
                                from_rhi: true,
                                steam_app_id,
                                ..Default::default()
                            };
                            entry.resolve_launch(choice);
                            results.push(entry);
                        }
                    }
                }
            }
        }
    }

    // 2. Also include manual entries in data\games.json (preserving chosen LaunchExe!)
    for g in load_manual_entries(manual) {
        let raw_dir = trim_end_slash(&g.install_path);
        if raw_dir.is_empty() || g.name.trim().is_empty() {
            continue;
        }
        let chosen = g
            .launch_exe
            .clone()
            .filter(|p| p.is_absolute() && p.is_file());
        let mut entry = GameEntry {
            name: g.name,
            library_path: raw_dir,
            source: "Manual".to_string(),
            from_rhi: false,
            steam_app_id: g.steam_app_id,
            ..Default::default()
        };
        entry.resolve_launch(chosen);
        if !seen.contains(&entry.library_path.to_lowercase())
            && seen.insert(entry.install_path.to_lowercase())
        {
            results.push(entry);
        }
    }

    results.sort_by_key(|a| a.name.to_lowercase());
    results
}

fn process_snapshot() -> Vec<(u32, String, u32)> {
    let mut out = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE || snap.is_null() {
            return out;
        }
        let mut pe: PROCESSENTRY32W = std::mem::zeroed();
        pe.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(snap, &mut pe) != 0 {
            loop {
                let mut name = from_wide_nul(&pe.szExeFile);
                let len = name.len();
                if len >= 4 && name.as_bytes()[len - 4..].eq_ignore_ascii_case(b".exe") {
                    name.truncate(len - 4);
                }
                out.push((pe.th32ProcessID, name, pe.th32ParentProcessID));
                if Process32NextW(snap, &mut pe) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
    }
    out
}

fn process_image(pid: u32) -> Option<PathBuf> {
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return None;
        }
        let mut stack_buf = [0u16; 512];
        let mut len = stack_buf.len() as u32;
        let ok = QueryFullProcessImageNameW(handle, 0, stack_buf.as_mut_ptr(), &mut len);
        let raw = if ok != 0 {
            Some(String::from_utf16_lossy(&stack_buf[..len as usize]))
        } else if windows_sys::Win32::Foundation::GetLastError() == 122 /* ERROR_INSUFFICIENT_BUFFER */ {
            let mut heap_buf = vec![0u16; 32768];
            let mut hlen = heap_buf.len() as u32;
            let ok2 = QueryFullProcessImageNameW(handle, 0, heap_buf.as_mut_ptr(), &mut hlen);
            (ok2 != 0).then(|| String::from_utf16_lossy(&heap_buf[..hlen as usize]))
        } else {
            None
        };
        CloseHandle(handle);
        let path_str = raw?;
        // For Xbox/MSIX games running under C:\Program Files\WindowsApps\..., resolve the junction
        // back to the real folder (e.g. C:\XboxGames\...) so it matches RHI's install_path.
        if path_str.to_ascii_lowercase().contains(r"\windowsapps\") {
            if let Ok(canon) = fs::canonicalize(&path_str) {
                let s = canon.to_string_lossy();
                if let Some(stripped) = s.strip_prefix(r"\\?\") {
                    return Some(PathBuf::from(stripped));
                }
                return Some(canon);
            }
        }
        Some(PathBuf::from(path_str))
    }
}

fn game_for_image<'a>(games: &'a [GameEntry], image: &Path) -> Option<&'a GameEntry> {
    let dir = image.parent()?.to_str()?;
    games.iter().find(|g| g.runtime_exe.as_deref().is_some_and(|p| same_path(p,image)))
        .or_else(|| games.iter().find(|g| g.launch_exe.as_deref().is_some_and(|p| same_path(p,image))))
        .or_else(|| games.iter().find(|g| g.runtime_exe.is_none() && same_path(Path::new(&g.install_path), Path::new(dir))))
}

pub fn game_for_pid(games: &[GameEntry], pid: u32) -> Option<&GameEntry> {
    if let Some(image) = process_image(pid) {
        return game_for_image(games, &image);
    }
    // Keep best-effort name matching for processes that deny image queries.
    let (_, name, _) = process_snapshot().into_iter().find(|(p, _, _)| *p == pid)?;
    let exe = format!("{name}.exe");
    games.iter().find(|g| match &g.runtime_exe {
        Some(p) => p.file_name().is_some_and(|f| f.eq_ignore_ascii_case(&exe)),
        None => Path::new(&g.install_path).join(&exe).is_file(),
    })
}

pub fn find_active_game(games: &[GameEntry]) -> Option<GameEntry> {
    if games.is_empty() {
        return None;
    }
    // Resolve the foreground process first, without enumerating every game folder.
    unsafe {
        let hwnd = GetForegroundWindow();
        if !hwnd.is_null() {
            let mut pid = 0;
            GetWindowThreadProcessId(hwnd, &mut pid);
            if pid != 0 {
                if let Some(game) = game_for_pid(games, pid) {
                    return Some(game.clone());
                }
            }
        }
    }

    // Match running process image paths directly before scanning any game directories on disk.
    let procs = process_snapshot();
    if procs.is_empty() {
        return None;
    }
    let mut first: Option<GameEntry> = None;
    let mut unresolved: Vec<String> = Vec::new();
    for (pid, name, _) in &procs {
        match process_image(*pid) {
            Some(image) => {
                if let Some(g) = game_for_image(games, &image) {
                    if find_installed_dll(&g.install_path).is_some() {
                        return Some(g.clone());
                    }
                    if first.is_none() {
                        first = Some(g.clone());
                    }
                }
            }
            None => {
                unresolved.push(name.to_lowercase());
            }
        }
    }
    if first.is_some() || unresolved.is_empty() {
        return first;
    }

    // Only build the exe stem map (which reads game folders) if protected processes denied image lookup.
    let mut by_exe: HashMap<String, &GameEntry> = HashMap::new();
    for g in games {
        if !Path::new(&g.install_path).is_dir() {
            continue;
        }
        if let Some(exe) = g.executable() {
            if let Some(stem) = exe.file_stem().and_then(|s| s.to_str()) {
                by_exe.entry(stem.to_lowercase()).or_insert(g);
            }
        }
    }
    for name in unresolved {
        if let Some(&g) = by_exe.get(&name) {
            if find_installed_dll(&g.install_path).is_some() {
                return Some(g.clone());
            }
            if first.is_none() {
                first = Some(g.clone());
            }
        }
    }
    first
}

const NON_GAME_EXE_PATTERNS: &[&str] = &[
    "unins",
    "crash",
    "createdump",
    "bugsplat",
    "setup",
    "redist",
    "dxsetup",
    "vcredist",
    "vc_redist",
    "prereq",
    "updater",
    "easyanticheat",
    "battleye",
];

pub fn find_main_exe(game_dir: &str) -> Option<PathBuf> {
    let dir = Path::new(game_dir);
    let entries = fs::read_dir(dir).ok()?;
    let mut best: Option<(u64, PathBuf)> = None;
    let mut fallback: Option<(u64, PathBuf)> = None;
    for e in entries.flatten() {
        let p = e.path();
        if !p.is_file() {
            continue;
        }
        let ext = p
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_lowercase();
        if ext != "exe" {
            continue;
        }
        let size = e.metadata().map(|m| m.len()).unwrap_or(0);
        let name = p
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_lowercase();
        if NON_GAME_EXE_PATTERNS.iter().any(|ig| name.contains(ig)) {
            continue;
        }
        if fallback.as_ref().map(|(s, _)| size > *s).unwrap_or(true) {
            fallback = Some((size, p.clone()));
        }
        if name.contains("launcher") {
            continue;
        }
        if best.as_ref().map(|(s, _)| size > *s).unwrap_or(true) {
            best = Some((size, p));
        }
    }
    best.or(fallback).map(|(_, p)| p)
}

pub fn find_bundled_dll(is_32bit: bool) -> Option<PathBuf> {
    let base = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."));
    let name = if is_32bit {
        "AntiDeadzone.x86.dll"
    } else {
        "AntiDeadzone.x64.dll"
    };
    let c1 = base.join("dlls").join(name);
    if c1.is_file() {
        return Some(c1);
    }
    let c2 = base.join(name);
    if c2.is_file() {
        return Some(c2);
    }
    None
}

pub fn find_bundled_dll_for(dll_name: &str, is_32bit: bool) -> Option<PathBuf> {
    if dll_name.eq_ignore_ascii_case(WGI_DLL_NAME) {
        find_bundled_wgi_dll(is_32bit)
    } else if dll_name.eq_ignore_ascii_case(DINPUT8_DLL_NAME)
        || dll_name.eq_ignore_ascii_case("dinput8_orig.dll")
    {
        find_bundled_dinput8_dll(is_32bit)
    } else if dll_name.eq_ignore_ascii_case("xinput9_1_0.dll")
        || dll_name.eq_ignore_ascii_case("xinput9_1_0_orig.dll")
    {
        find_bundled_xinput910_dll(is_32bit)
    } else {
        find_bundled_dll(is_32bit)
    }
}

pub fn find_bundled_xinput910_dll(is_32bit: bool) -> Option<PathBuf> {
    let base = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."));
    let name = if is_32bit {
        "AntiDeadzone.XInput910.x86.dll"
    } else {
        "AntiDeadzone.XInput910.x64.dll"
    };
    let c1 = base.join("dlls").join(name);
    if c1.is_file() {
        return Some(c1);
    }
    let c2 = base.join(name);
    if c2.is_file() {
        return Some(c2);
    }
    find_bundled_dll(is_32bit)
}

pub fn find_bundled_dinput8_dll(is_32bit: bool) -> Option<PathBuf> {
    let base = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."));
    let name = if is_32bit {
        "AntiDeadzone.DInput8.x86.dll"
    } else {
        "AntiDeadzone.DInput8.x64.dll"
    };
    let c1 = base.join("dlls").join(name);
    if c1.is_file() {
        return Some(c1);
    }
    let c2 = base.join(name);
    if c2.is_file() {
        return Some(c2);
    }
    None
}

pub fn find_bundled_wgi_dll(is_32bit: bool) -> Option<PathBuf> {
    let base = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."));
    let name = if is_32bit {
        "AntiDeadzone.WGI.x86.dll"
    } else {
        "AntiDeadzone.WGI.x64.dll"
    };
    let c1 = base.join("dlls").join(name);
    if c1.is_file() {
        return Some(c1);
    }
    let c2 = base.join(name);
    if c2.is_file() {
        return Some(c2);
    }
    None
}

pub fn get_pe_product_name(path: &Path) -> Option<String> {
    let wpath = to_wide(&path.to_string_lossy());
    unsafe {
        let mut handle: u32 = 0;
        let sz = GetFileVersionInfoSizeW(wpath.as_ptr(), &mut handle);
        if sz == 0 {
            return None;
        }
        let mut buf = vec![0u8; sz as usize];
        if GetFileVersionInfoW(wpath.as_ptr(), 0, sz, buf.as_mut_ptr()) == 0 {
            return None;
        }
        // Query Translation table first
        let trans_q = to_wide(r"\VarFileInfo\Translation");
        let mut ptr: *const u8 = std::ptr::null();
        let mut len: u32 = 0;
        let mut lang_cp = vec![(0x0409u16, 0x04B0u16), (0x0409u16, 0x04E4u16)];
        if VerQueryValueW(buf.as_ptr(), trans_q.as_ptr(), &mut ptr, &mut len) != 0 && len >= 4 {
            let pairs = (len as usize) / 4;
            let raw = std::slice::from_raw_parts(ptr as *const u16, pairs * 2);
            for i in 0..pairs {
                lang_cp.insert(0, (raw[i * 2], raw[i * 2 + 1]));
            }
        }
        for (lang, cp) in lang_cp {
            let q = to_wide(&format!(
                "\\StringFileInfo\\{:04x}{:04x}\\ProductName",
                lang, cp
            ));
            let mut vptr: *const u8 = std::ptr::null();
            let mut vlen: u32 = 0;
            if VerQueryValueW(buf.as_ptr(), q.as_ptr(), &mut vptr, &mut vlen) != 0
                && !vptr.is_null()
                && vlen > 0
            {
                let sl = std::slice::from_raw_parts(vptr as *const u16, vlen as usize);
                return Some(from_wide_nul(sl).trim().to_string());
            }
        }
    }
    None
}

pub fn is_anti_deadzone_dll(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    get_pe_product_name(path)
        .map(|n| n.eq_ignore_ascii_case(PRODUCT_NAME))
        .unwrap_or(false)
}

pub fn find_installed_dlls(game_dir: &str) -> Vec<String> {
    let mut out = Vec::new();
    let d = Path::new(game_dir);
    if !d.is_dir() {
        return out;
    }
    for name in ALL_DLL_NAMES {
        if is_anti_deadzone_dll(&d.join(name)) {
            out.push((*name).to_string());
        }
    }
    for alias in XINPUT_ORIG_ALIASES {
        if is_anti_deadzone_dll(&d.join(alias)) {
            out.push((*alias).to_string());
        }
    }
    out
}

pub fn find_installed_dll(game_dir: &str) -> Option<String> {
    let d = Path::new(game_dir);
    if !d.is_dir() {
        return None;
    }
    for name in ALL_DLL_NAMES.iter().chain(XINPUT_ORIG_ALIASES.iter()) {
        if is_anti_deadzone_dll(&d.join(name)) {
            return Some((*name).to_string());
        }
    }
    None
}

pub fn is_pe_32bit(path: &Path) -> bool {
    let Ok(mut f) = File::open(path) else {
        return false;
    };
    let mut dos = [0u8; 0x40];
    if f.read_exact(&mut dos).is_err() || dos[0..2] != *b"MZ" {
        return false;
    }
    let pe_off = u32::from_le_bytes([dos[0x3C], dos[0x3D], dos[0x3E], dos[0x3F]]) as u64;
    if f.seek(SeekFrom::Start(pe_off)).is_err() {
        return false;
    }
    let mut hdr = [0u8; 6];
    if f.read_exact(&mut hdr).is_err() || hdr[0..4] != [b'P', b'E', 0, 0] {
        return false;
    }
    let machine = u16::from_le_bytes([hdr[4], hdr[5]]);
    machine == 0x014C
}

fn detect_is_32bit(g: &GameEntry) -> bool {
    if let Some(exe) = &g.runtime_exe { return is_pe_32bit(exe); }
    let game_dir = &g.install_path;
    let unity = Path::new(game_dir).join("UnityPlayer.dll");
    if unity.is_file() {
        return is_pe_32bit(&unity);
    }
    find_main_exe(game_dir)
        .map(|p| is_pe_32bit(&p))
        .unwrap_or(false)
}

fn read_pe_imported_dlls(exe_path: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let Ok(mut f) = File::open(exe_path) else {
        return out;
    };
    let Ok(meta) = f.metadata() else {
        return out;
    };
    let file_len = meta.len();
    if file_len < 0x100 {
        return out;
    }
    let mut dos = [0u8; 0x40];
    if f.read_exact(&mut dos).is_err() || dos[0..2] != *b"MZ" {
        return out;
    }
    let pe_off = u32::from_le_bytes([dos[0x3C], dos[0x3D], dos[0x3E], dos[0x3F]]) as u64;
    if pe_off + 24 > file_len {
        return out;
    }
    let _ = f.seek(SeekFrom::Start(pe_off));
    let mut pe = [0u8; 24];
    if f.read_exact(&mut pe).is_err() || pe[0..4] != [b'P', b'E', 0, 0] {
        return out;
    }
    let num_sec = (u16::from_le_bytes([pe[6], pe[7]]) as usize).min(128);
    let opt_size = u16::from_le_bytes([pe[20], pe[21]]) as usize;
    if opt_size < 0x70 || pe_off + 24 + opt_size as u64 > file_len {
        return out;
    }
    let mut opt = vec![0u8; opt_size];
    if f.read_exact(&mut opt).is_err() {
        return out;
    }
    let magic = u16::from_le_bytes([opt[0], opt[1]]);
    let (dirs_off, imp_off) = if magic == 0x20B { (108, 120) } else { (92, 104) };
    if imp_off + 4 > opt.len() {
        return out;
    }
    let num_dirs = u32::from_le_bytes([
        opt[dirs_off],
        opt[dirs_off + 1],
        opt[dirs_off + 2],
        opt[dirs_off + 3],
    ]);
    if num_dirs < 2 {
        return out;
    }
    let imp_rva = u32::from_le_bytes([
        opt[imp_off],
        opt[imp_off + 1],
        opt[imp_off + 2],
        opt[imp_off + 3],
    ]);
    if imp_rva == 0 {
        return out;
    }
    let mut secs = Vec::with_capacity(num_sec);
    for _ in 0..num_sec {
        let mut sh = [0u8; 40];
        if f.read_exact(&mut sh).is_err() {
            break;
        }
        let vs = u32::from_le_bytes([sh[8], sh[9], sh[10], sh[11]]);
        let va = u32::from_le_bytes([sh[12], sh[13], sh[14], sh[15]]);
        let rs = u32::from_le_bytes([sh[16], sh[17], sh[18], sh[19]]);
        let ro = u32::from_le_bytes([sh[20], sh[21], sh[22], sh[23]]);
        secs.push((va, vs.max(rs), ro));
    }
    let rva_to_off = |rva: u32| -> Option<u64> {
        for &(va, sz, ro) in &secs {
            if rva >= va && rva < va.saturating_add(sz) {
                return Some((rva - va) as u64 + ro as u64);
            }
        }
        None
    };
    let Some(mut cur) = rva_to_off(imp_rva) else {
        return out;
    };
    for _ in 0..512 {
        if cur + 20 > file_len {
            break;
        }
        let _ = f.seek(SeekFrom::Start(cur));
        let mut desc = [0u8; 20];
        if f.read_exact(&mut desc).is_err() {
            break;
        }
        let name_rva = u32::from_le_bytes([desc[12], desc[13], desc[14], desc[15]]);
        if name_rva == 0 {
            break;
        }
        if let Some(no) = rva_to_off(name_rva) {
            if no < file_len {
                let _ = f.seek(SeekFrom::Start(no));
                let mut nbuf = [0u8; 128];
                if let Ok(n) = f.read(&mut nbuf) {
                    let end = nbuf[..n].iter().position(|&b| b == 0).unwrap_or(n);
                    let s = String::from_utf8_lossy(&nbuf[..end]).to_string();
                    out.push(s);
                }
            }
        }
        cur += 20;
    }
    out
}

fn contains_bytes_icase(hay: &[u8], needle_lower: &[u8]) -> bool {
    let nlen = needle_lower.len();
    if nlen == 0 || hay.len() < nlen {
        return false;
    }
    let first = needle_lower[0];
    let first_up = first.to_ascii_uppercase();
    let end = hay.len() - nlen;
    let mut i = 0;
    while i <= end {
        let b = hay[i];
        if (b == first || b == first_up)
            && hay[i + 1..i + nlen]
                .iter()
                .zip(&needle_lower[1..])
                .all(|(&a, &c)| a.to_ascii_lowercase() == c)
        {
            return true;
        }
        i += 1;
    }
    false
}

fn contains_utf16_icase(hay: &[u8], needle_lower: &[u8]) -> bool {
    let nlen = needle_lower.len();
    let byte_len = nlen * 2;
    if nlen == 0 || hay.len() < byte_len {
        return false;
    }
    let first = needle_lower[0];
    let first_up = first.to_ascii_uppercase();
    let end = hay.len() - byte_len;
    let mut i = 0;
    while i <= end {
        let b = hay[i];
        if (b == first || b == first_up)
            && hay[i + 1] == 0
            && (1..nlen).all(|k| {
                hay[i + k * 2].to_ascii_lowercase() == needle_lower[k]
                    && hay[i + k * 2 + 1] == 0
            })
        {
            return true;
        }
        i += 1;
    }
    false
}

#[derive(Serialize, Deserialize)]
struct WgiCacheEntry {
    size: u64,
    mtime: u64,
    wgi: bool,
}

fn wgi_cache_path() -> PathBuf {
    data_dir().join("wgi_cache.json")
}

fn load_wgi_cache() -> HashMap<String, WgiCacheEntry> {
    let Ok(text) = fs::read_to_string(wgi_cache_path()) else {
        return HashMap::new();
    };
    serde_json::from_str::<HashMap<String, WgiCacheEntry>>(text.trim_start_matches('\u{feff}'))
        .unwrap_or_default()
}

fn save_wgi_cache(map: &mut HashMap<String, WgiCacheEntry>) {
    // Prune entries whose executable no longer exists on disk so wgi_cache.json stays lean.
    map.retain(|k, _| Path::new(k).is_file());
    if let Ok(json) = serde_json::to_string_pretty(map) {
        let _ = atomic_write(&wgi_cache_path(), json.as_bytes());
    }
}

fn file_sig(meta: &fs::Metadata) -> (u64, u64) {
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    (meta.len(), mtime)
}

/// Scans an executable of ANY size for Windows.Gaming.Input references with early exit.
/// Uses caller-provided `wgi_cache` when available so syncs read/write `wgi_cache.json` once.
fn exe_references_wgi_cached(
    exe_path: &Path,
    cache: &mut HashMap<String, WgiCacheEntry>,
    dirty: &mut bool,
) -> bool {
    let Ok(meta) = fs::metadata(exe_path) else {
        return false;
    };
    let (size, mtime) = file_sig(&meta);
    let key = trim_end_slash(&exe_path.to_string_lossy()).to_lowercase();
    if let Some(entry) = cache.get(&key) {
        if entry.size == size && entry.mtime == mtime {
            return entry.wgi;
        }
    }
    let found = scan_file_for_wgi(exe_path);
    cache.insert(key, WgiCacheEntry { size, mtime, wgi: found });
    *dirty = true;
    found
}

fn exe_references_wgi(exe_path: &Path) -> bool {
    let mut cache = load_wgi_cache();
    let mut dirty = false;
    let found = exe_references_wgi_cached(exe_path, &mut cache, &mut dirty);
    if dirty {
        save_wgi_cache(&mut cache);
    }
    found
}

fn scan_file_for_wgi(exe_path: &Path) -> bool {
    let Ok(mut f) = File::open(exe_path) else {
        return false;
    };
    const CHUNK: usize = 8 * 1024 * 1024;
    const OVERLAP: usize = 64;
    let needle_a = b"windows.gaming.input";
    let needle_b = b"sdl_joystick_wgi";
    let mut buf = vec![0u8; CHUNK + OVERLAP];
    let mut carry = 0usize;
    loop {
        let Ok(n) = f.read(&mut buf[carry..carry + CHUNK]) else {
            return false;
        };
        if n == 0 {
            return false;
        }
        let total = carry + n;
        let sl = &buf[..total];
        if contains_bytes_icase(sl, needle_a)
            || contains_utf16_icase(sl, needle_a)
            || contains_bytes_icase(sl, needle_b)
        {
            return true;
        }
        carry = total.min(OVERLAP);
        let start = total - carry;
        buf.copy_within(start..total, 0);
    }
}

fn uses_wgi_with_cache(
    g: &GameEntry,
    cache: Option<(&mut HashMap<String, WgiCacheEntry>, &mut bool)>,
) -> bool {
    let game_dir = &g.install_path;
    let dir = Path::new(game_dir);
    if dir.join("UnityPlayer.dll").is_file() {
        return true;
    }
    // Standalone SDL2/SDL3/PlayStation HID libraries keep WGI or RawInput/HID inside those DLLs.
    let ps_dll_names = ["SDL2.dll", "SDL3.dll", "hidapi.dll", "libScePad.dll", "libScePad_x64.dll"];
    let companion_dlls: Vec<PathBuf> = ps_dll_names
        .iter()
        .map(|n| dir.join(n))
        .filter(|p| p.is_file())
        .collect();
    let has_companion = !companion_dlls.is_empty();
    if let Some(exe) = g.executable() {
        let imports = read_pe_imported_dlls(&exe);
        if imports
            .iter()
            .any(|d| d.eq_ignore_ascii_case("windows.gaming.input.dll"))
        {
            return true;
        }
        let exe_imports_ver = imports.iter().any(|d| d.eq_ignore_ascii_case(WGI_DLL_NAME));
        let exe_imports_ps = imports.iter().any(|d| {
            d.eq_ignore_ascii_case("hid.dll")
                || ps_dll_names.iter().any(|n| d.eq_ignore_ascii_case(n))
        });
        if (has_companion || exe_imports_ps)
            && (exe_imports_ver
                || companion_dlls.iter().any(|p| {
                    read_pe_imported_dlls(p)
                        .iter()
                        .any(|d| d.eq_ignore_ascii_case(WGI_DLL_NAME))
                }))
        {
            return true;
        }
        // SDL2/SDL3 statically linked and other WinRT apps load Windows.Gaming.Input.dll dynamically.
        // Only install the version.dll proxy when the executable actually imports version.dll.
        if exe_imports_ver {
            let refs = match cache {
                Some((c, dirty)) => exe_references_wgi_cached(&exe, c, dirty),
                None => exe_references_wgi(&exe),
            };
            if refs {
                return true;
            }
        }
    }
    false
}

fn uses_wgi(g: &GameEntry) -> bool {
    uses_wgi_with_cache(g, None)
}

fn detect_direct_xinput_dll_names(g: &GameEntry) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    if let Some(exe) = g.executable() {
        for dll in read_pe_imported_dlls(&exe) {
            if let Some(m) = DLL_NAMES.iter().find(|n| n.eq_ignore_ascii_case(&dll)) {
                if !found.iter().any(|x| x.eq_ignore_ascii_case(m)) {
                    found.push((*m).to_string());
                }
            }
        }
        if found.is_empty() {
            if let Ok(mut f) = File::open(&exe) {
                if let Ok(meta) = f.metadata() {
                    let flen = meta.len();
                    const CHUNK: u64 = 4 * 1024 * 1024;
                    let mut ranges = vec![(0u64, flen.min(CHUNK) as usize)];
                    if flen > CHUNK {
                        let tail = CHUNK.max(flen - CHUNK);
                        ranges.push((tail, (flen - tail) as usize));
                    }
                    for (off, len) in ranges {
                        let _ = f.seek(SeekFrom::Start(off));
                        let mut buf = vec![0u8; len];
                        if let Ok(read) = f.read(&mut buf) {
                            let sl = &buf[..read];
                            for name in DLL_NAMES {
                                if !found.iter().any(|x| x.eq_ignore_ascii_case(name))
                                    && (contains_bytes_icase(sl, name.as_bytes())
                                        || contains_utf16_icase(sl, name.as_bytes()))
                                {
                                    found.push((*name).to_string());
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    // Companion engine/input DLLs (UnityPlayer.dll, SDL2.dll, SDL3.dll) often import XInput
    // while a tiny stub EXE does not.
    let dir = Path::new(&g.install_path);
    for comp in ["UnityPlayer.dll", "SDL2.dll", "SDL3.dll"] {
        let comp_path = dir.join(comp);
        if comp_path.is_file() {
            for dll in read_pe_imported_dlls(&comp_path) {
                if let Some(m) = DLL_NAMES.iter().find(|n| n.eq_ignore_ascii_case(&dll)) {
                    if !found.iter().any(|x| x.eq_ignore_ascii_case(m)) {
                        found.push((*m).to_string());
                    }
                }
            }
        }
    }
    found
}

fn uses_dinput8(g: &GameEntry) -> bool {
    if let Some(exe) = g.executable() {
        return read_pe_imported_dlls(&exe)
            .iter()
            .any(|d| d.eq_ignore_ascii_case(DINPUT8_DLL_NAME));
    }
    false
}

fn detect_target_dll_names(g: &GameEntry) -> Vec<String> {
    let mut found = detect_direct_xinput_dll_names(g);
    let want_wgi = uses_wgi(g);
    let want_di8 = found.is_empty() && uses_dinput8(g);
    if want_di8 {
        found.push(DINPUT8_DLL_NAME.to_string());
    } else if found.is_empty() {
        found.push("xinput1_4.dll".to_string());
        found.push("xinput1_3.dll".to_string());
        found.push("xinput9_1_0.dll".to_string());
    }
    if want_wgi && !found.iter().any(|x| x.eq_ignore_ascii_case(WGI_DLL_NAME)) {
        found.push(WGI_DLL_NAME.to_string());
    }
    found
}

fn file_fingerprint(path: &Path) -> Option<(u64, u64)> {
    let mut f = File::open(path).ok()?;
    let mut h: u64 = 0xcbf29ce484222325;
    let mut total: u64 = 0;
    let mut buf = [0u8; 65536];
    loop {
        let n = f.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        total += n as u64;
        for &b in &buf[..n] {
            h ^= b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
    }
    Some((total, h))
}

fn clear_readonly(path: &Path) {
    if let Ok(meta) = fs::metadata(path) {
        let mut perms = meta.permissions();
        if perms.readonly() {
            perms.set_readonly(false);
            let _ = fs::set_permissions(path, perms);
        }
    }
}

pub fn install_auto(g: &GameEntry, settings: &AntiDeadzoneSettings) -> Result<Vec<String>, String> {
    let game_dir = &g.install_path;
    if g.tracked && (!inside_game(Path::new(game_dir), Path::new(&g.library_path)) || g.has_anticheat()) {
        return Err("Select the game executable explicitly before installing here.".into());
    }
    if g.runtime_exe.as_ref().is_some_and(|p| !p.is_file()) {
        return Err("The selected executable is missing. Refresh the game list.".into());
    }
    let dir = Path::new(game_dir);
    if !dir.is_dir() {
        return Err("Game folder does not exist.".to_string());
    }
    if game_dir.to_lowercase().contains(r"\windowsapps\") {
        return Err("Cannot write into protected WindowsApps folders.".to_string());
    }
    let targets = detect_target_dll_names(g);
    let is_32 = detect_is_32bit(g);
    if find_bundled_dll(is_32).is_none() {
        return Err(format!("Missing bundled {} DLL.", if is_32 { "x86" } else { "x64" }));
    }
    if targets.iter().any(|t| t.eq_ignore_ascii_case(DINPUT8_DLL_NAME))
        && find_bundled_dinput8_dll(is_32).is_none()
    {
        return Err("Missing bundled DirectInput 8 DLL — run Setup.exe to add DirectInput 8 support.".to_string());
    }

    for old in find_installed_dlls(game_dir) {
        let keep_orig_alias = XINPUT_ORIG_ALIASES.contains(&old.as_str())
            && targets.iter().any(|t| xinput_orig_alias(t) == Some(old.as_str()));
        if !keep_orig_alias && !targets.iter().any(|t| t.eq_ignore_ascii_case(&old)) {
            let _ = remove_dll(game_dir, &old);
        }
    }

    for dll_name in &targets {
        let Some(src) = find_bundled_dll_for(dll_name, is_32) else {
            continue;
        };
        let mut dest = dir.join(dll_name);
        // If a third-party XInput wrapper natively chains to xinput*_orig.dll (e.g. VISE),
        // install cleanly into that chain slot instead of overwriting the wrapper.
        if dest.is_file()
            && !is_anti_deadzone_dll(&dest)
            && !is_microsoft_dll(&dest)
        {
            if let Some(alias) = detect_orig_chain_alias(&dest, dll_name) {
                dest = dir.join(alias);
                clear_readonly(&dest);
                let tmp = dir.join(format!("{}.adz-tmp", alias));
                fs::copy(&src, &tmp).map_err(|e| e.to_string())?;
                if let Err(e) = fs::rename(&tmp, &dest) {
                    let _ = fs::remove_file(&tmp);
                    return Err(e.to_string());
                }
                continue;
            }
        }
        let backup = dir.join(format!("{}.original", dll_name));

        if backup.is_file() && backup.metadata().map(|m| m.len()).unwrap_or(1) == 0 {
            clear_readonly(&backup);
            let _ = fs::remove_file(&backup);
        }
        if dest.is_file() && !is_anti_deadzone_dll(&dest) && !backup.exists() {
            fs::copy(&dest, &backup).map_err(|e| e.to_string())?;
        }
        clear_readonly(&dest);
        let tmp = dir.join(format!("{}.adz-tmp", dll_name));
        fs::copy(&src, &tmp).map_err(|e| e.to_string())?;
        if let Err(e) = fs::rename(&tmp, &dest) {
            let _ = fs::remove_file(&tmp);
            return Err(e.to_string());
        }
    }

    write_config(game_dir, settings);
    Ok(targets)
}

/// Removes all installed AntiDeadzone proxy DLLs (and leftover `.adz-old`/`.adz-tmp` files)
/// from `game_dir`, restoring valid `.original` backups. Returns `true` if no proxy DLLs remain.
pub fn uninstall(game_dir: &str) -> bool {
    uninstall_inner(game_dir, true)
}

/// Inner uninstall helper allowing `perform_full_uninstall(true)` to preserve legacy `antideadzone.ini`.
pub fn uninstall_inner(game_dir: &str, remove_local_ini: bool) -> bool {
    let dir = Path::new(game_dir);
    let mut all_ok = true;
    let mut touched = false;
    for name in ALL_DLL_NAMES {
        let p = dir.join(name);
        let backup = dir.join(format!("{}.original", name));
        if is_anti_deadzone_dll(&p) || backup.exists() {
            touched = true;
            if !remove_dll(game_dir, name) {
                all_ok = false;
            }
        }
    }
    for alias in XINPUT_ORIG_ALIASES {
        let p = dir.join(alias);
        if is_anti_deadzone_dll(&p) {
            touched = true;
            clear_readonly(&p);
            if fs::remove_file(&p).is_err() {
                all_ok = false;
            }
        }
    }
    if let Ok(rd) = fs::read_dir(dir) {
        for entry in rd.flatten() {
            let p = entry.path();
            let low = entry.file_name().to_string_lossy().to_lowercase();
            if low.ends_with(".adz-old") || low.ends_with(".adz-tmp") {
                clear_readonly(&p);
                let _ = fs::remove_file(&p);
            }
        }
    }
    if remove_local_ini {
        let ini = dir.join(CONFIG_FILE_NAME);
        if ini.exists() {
            touched = true;
            clear_readonly(&ini);
            let _ = fs::remove_file(ini);
        }
    }
    if touched {
        bump_global_config_gen();
    }
    all_ok && find_installed_dll(game_dir).is_none()
}

fn remove_dll(game_dir: &str, dll_name: &str) -> bool {
    let dir = Path::new(game_dir);
    let dest = dir.join(dll_name);
    let backup = dir.join(format!("{}.original", dll_name));
    if backup.exists() {
        clear_readonly(&backup);
        clear_readonly(&dest);
        if backup.metadata().map(|m| m.len()).unwrap_or(1) == 0 {
            let ok = if is_anti_deadzone_dll(&dest) {
                fs::remove_file(&dest).is_ok()
            } else {
                true
            };
            let _ = fs::remove_file(&backup);
            ok
        } else if !dest.exists() || is_anti_deadzone_dll(&dest) {
            fs::rename(&backup, &dest).is_ok()
        } else {
            // Destination is no longer our DLL (e.g. overwritten by a game update or newer mod):
            // do NOT clobber it with a stale backup; just clean up the obsolete .original file.
            let _ = fs::remove_file(&backup);
            true
        }
    } else if is_anti_deadzone_dll(&dest) {
        clear_readonly(&dest);
        fs::remove_file(&dest).is_ok()
    } else {
        true
    }
}

pub fn has_anticheat_files(game_dir: &str) -> bool {
    let dir = Path::new(launcher_root(game_dir).unwrap_or(game_dir));
    let dir_sigs = [
        "easyanticheat",
        "battleye",
        "gameguard",
        "nprotect",
        "xigncode",
        "hackshield",
        "anticheatexpert",
        "eaanticheat",
        "vanguard",
        "ricochet",
        "equ8",
        "faceit",
        "denuvo-anti-cheat",
        "anti-cheat",
        "anti_cheat",
        "anticheat",
    ];
    let file_sigs = [
        "easyanticheat",
        "start_protected_game.exe",
        "battleye",
        "beservice",
        "beclient",
        "eaanticheat",
        "vgk.sys",
        "randgrid.sys",
        "pnkbstr",
        "punkbuster",
        "pbcl.dll",
        "pbcls.dll",
        "pbsv.dll",
        "pbag.dll",
        "pbags.dll",
        "gameguard",
        "nprotect",
        "xigncode",
        "x3.xem",
        "ehsvc.dll",
        "denuvo-anti-cheat",
        "ace-base",
        "ace-drv",
        "anticheatexpert",
        "equ8",
        "mhyprot",
        "hoyokprotect",
        "neacsafe",
        "tenprotect",
        "sguard64.exe",
        "sguard32.exe",
        "faceitclient",
        "anticheat",
        "anti-cheat",
        "anti_cheat",
    ];
    let code_exts = ["exe", "dll", "sys", "xem", "so", "dat"];
    let mut stack = vec![(dir.to_path_buf(), 0usize)];
    while let Some((cur, lvl)) = stack.pop() {
        let Ok(rd) = fs::read_dir(&cur) else {
            continue;
        };
        for e in rd.flatten() {
            let path = e.path();
            let name = e.file_name().to_string_lossy().to_lowercase();
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                if dir_sigs.iter().any(|s| name.contains(s)) {
                    return true;
                }
                if lvl < 3 {
                    stack.push((path, lvl + 1));
                }
            } else {
                let is_code = path
                    .extension()
                    .and_then(|x| x.to_str())
                    .map(|x| code_exts.iter().any(|ext| x.eq_ignore_ascii_case(ext)))
                    .unwrap_or(false);
                if is_code && file_sigs.iter().any(|s| name.contains(s)) {
                    return true;
                }
            }
        }
    }
    false
}

fn inside_game(dir: &Path, root: &Path) -> bool {
    let (Ok(dir), Ok(root)) = (dir.canonicalize(), root.canonicalize()) else { return false };
    dir.ancestors().any(|p| same_path(p, &root))
}

fn is_superseded_root(games: &[GameEntry], path: &str) -> bool {
    let prefix = format!("{}\\", trim_end_slash(path).to_lowercase());
    let has_child_entry = games.iter().any(|other| {
        trim_end_slash(&other.install_path).to_lowercase().starts_with(&prefix)
    });
    if !has_child_entry {
        return false;
    }
    // Only treat as a superseded wrapper root if it has no real game .exe directly inside it
    // (ignoring uninstaller/crash/setup/launcher helpers like unins000.exe).
    let Ok(rd) = fs::read_dir(path) else {
        return false;
    };
    !rd.flatten().any(|e| {
        let p = e.path();
        if !p.is_file() || !p.extension().is_some_and(|x| x.eq_ignore_ascii_case("exe")) {
            return false;
        }
        let name = p.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
        !NON_GAME_EXE_PATTERNS.iter().any(|ig| name.contains(ig)) && !name.contains("launcher")
    })
}

#[cfg(test)]
pub fn auto_install_missing(
    games: &[GameEntry],
    ac_cache: &mut HashMap<String, bool>,
) -> (usize, usize, usize) {
    crate::anticheat::maybe_refresh_awacy_async();
    let awacy = crate::anticheat::load_awacy_cache();
    let bl = load_rhi_blacklist();
    let vac_ids: HashSet<u32> = if is_rhi_sync_enabled() && is_rhi_auto_install_enabled() {
        games
            .iter()
            .filter(|g| g.from_rhi)
            .filter_map(|g| g.steam_app_id)
            .collect()
    } else {
        HashSet::new()
    };
    let vac_map = if !vac_ids.is_empty() {
        crate::anticheat::steam_appinfo_path()
            .map(|p| crate::anticheat::read_steam_vac_map(&p, &vac_ids))
            .unwrap_or_default()
    } else {
        HashMap::new()
    };
    let hidden = load_hidden_games();
    let exists_flags: Vec<bool> = games.iter().map(|g| g.has_executable()).collect();
    auto_install_missing_with(games, ac_cache, &awacy, &bl, &vac_map, &hidden, &exists_flags)
}

/// Returns `(installed, upgraded, pending)`.
/// Only counts transient file-lock failures as `pending` (never missing/uninstalled folders),
/// reuses caller-loaded `awacy`/`bl`/`vac_map`/`hidden`/`exists_flags` & `ac_cache` and loads `wgi_cache.json` once.
#[cfg(test)]
pub fn auto_install_missing_with(
    games: &[GameEntry],
    ac_cache: &mut HashMap<String, bool>,
    awacy: &crate::anticheat::AwacyCache,
    bl: &(HashSet<String>, Vec<String>),
    vac_map: &HashMap<u32, bool>,
    hidden: &HashSet<String>,
    exists_flags: &[bool],
) -> (usize, usize, usize) {
    let (inst, upg, pend, _) =
        auto_install_missing_with_status(games, ac_cache, awacy, bl, vac_map, hidden, exists_flags);
    (inst, upg, pend)
}

pub fn auto_install_missing_with_status(
    games: &[GameEntry],
    ac_cache: &mut HashMap<String, bool>,
    awacy: &crate::anticheat::AwacyCache,
    bl: &(HashSet<String>, Vec<String>),
    vac_map: &HashMap<u32, bool>,
    hidden: &HashSet<String>,
    exists_flags: &[bool],
) -> (usize, usize, usize, Vec<bool>) {
    let excluded = load_excluded();
    let (bl_names, bl_prefixes) = bl;
    let mut wgi_cache = load_wgi_cache();
    let mut wgi_dirty = false;
    let mut installed = 0usize;
    let mut upgraded = 0usize;
    let mut pending = 0usize;
    let mut installed_out = vec![false; games.len()];

    let src64 = find_bundled_dll(false);
    let src86 = find_bundled_dll(true);
    let hash64 = src64.as_deref().and_then(file_fingerprint);
    let hash86 = src86.as_deref().and_then(file_fingerprint);
    let wgi64 = find_bundled_wgi_dll(false);
    let wgi86 = find_bundled_wgi_dll(true);
    let whash64 = wgi64.as_deref().and_then(file_fingerprint);
    let whash86 = wgi86.as_deref().and_then(file_fingerprint);
    let di64 = find_bundled_dinput8_dll(false);
    let di86 = find_bundled_dinput8_dll(true);
    let dhash64 = di64.as_deref().and_then(file_fingerprint);
    let dhash86 = di86.as_deref().and_then(file_fingerprint);
    let x910_64 = find_bundled_xinput910_dll(false);
    let x910_86 = find_bundled_xinput910_dll(true);
    let x910_hash64 = x910_64.as_deref().and_then(file_fingerprint);
    let x910_hash86 = x910_86.as_deref().and_then(file_fingerprint);

    for (i, g) in games.iter().enumerate() {
        let path = trim_end_slash(&g.install_path);
        if path.is_empty() {
            continue;
        }
        let plower = path.to_lowercase();
        if plower.contains(r"\windowsapps\") {
            continue;
        }
        // Never mark uninstalled/missing directories or exe-less folders as `pending`:
        // RHI watcher triggers a fresh sync automatically if the game is installed later.
        if !exists_flags.get(i).copied().unwrap_or(false) {
            continue;
        }
        let dir = Path::new(&path);

        if g.from_rhi && is_superseded_root(games, &path) {
            if !find_installed_dlls(&path).is_empty() {
                let _ = uninstall(&path);
            }
            continue;
        }

        let existing = find_installed_dlls(&path);
        if !existing.is_empty() {
            installed_out[i] = true;
            let want_32 = detect_is_32bit(g);
            // Upgrade already-installed proxy DLLs on BOTH RHI and manual games without
            // calling uncached uses_wgi(g) (WGI & DInput8 upgrades run with cached checks below).
            if g.runtime_exe.is_some() {
                let has_di8 = existing.iter().any(|x| {
                    x.eq_ignore_ascii_case(DINPUT8_DLL_NAME)
                        || x.eq_ignore_ascii_case("dinput8_orig.dll")
                });
                let all_xinput_present = DLL_NAMES.iter().all(|name| {
                    dir.join(name).exists()
                        || xinput_orig_alias(name).is_some_and(|a| dir.join(a).exists())
                });
                if !has_di8 && !all_xinput_present {
                    let mut targets = detect_direct_xinput_dll_names(g);
                    if targets.is_empty() && !uses_dinput8(g) {
                        for name in DLL_NAMES {
                            targets.push((*name).to_string());
                        }
                    }
                    for name in targets {
                        if !DLL_NAMES.contains(&name.as_str()) || dir.join(&name).exists() {
                            continue;
                        }
                        if xinput_orig_alias(&name).is_some_and(|a| dir.join(a).exists()) {
                            continue;
                        }
                        let Some(src) = find_bundled_dll_for(&name, want_32) else { continue };
                        let tmp = dir.join(format!("{name}.adz-tmp"));
                        if fs::copy(src, &tmp).is_ok() && fs::rename(&tmp, dir.join(&name)).is_ok() {
                            installed += 1;
                        } else {
                            let _ = fs::remove_file(tmp);
                            pending += 1;
                        }
                    }
                }
            }
            // Clean up leftover .adz-old files once unlocked
            if let Ok(rd) = fs::read_dir(dir) {
                for entry in rd.flatten() {
                    let p = entry.path();
                    if p.to_string_lossy().to_lowercase().ends_with(".adz-old") {
                        clear_readonly(&p);
                        let _ = fs::remove_file(&p);
                    }
                }
            }
            // Auto-repair if a third-party XInput/DInput8 wrapper/mod loader overwrote our DLL after install.
            for name in ["xinput1_4.dll", "xinput1_3.dll", "xinput9_1_0.dll", "dinput8.dll"] {
                let is_di = name.eq_ignore_ascii_case(DINPUT8_DLL_NAME);
                let is_910 = name.eq_ignore_ascii_case("xinput9_1_0.dll");
                if is_di && !existing.iter().any(|e| e.eq_ignore_ascii_case(DINPUT8_DLL_NAME) || e.eq_ignore_ascii_case("dinput8_orig.dll")) {
                    continue;
                }
                let full = dir.join(name);
                if !full.is_file() || is_anti_deadzone_dll(&full) || is_microsoft_dll(&full) {
                    continue;
                }
                let Some(src) = (match (is_di, is_910, want_32) {
                    (true, _, true) => di86.as_deref(),
                    (true, _, false) => di64.as_deref(),
                    (_, true, true) => x910_86.as_deref(),
                    (_, true, false) => x910_64.as_deref(),
                    (false, false, true) => src86.as_deref(),
                    (false, false, false) => src64.as_deref(),
                }) else {
                    continue;
                };
                let Some(expected) = (match (is_di, is_910, want_32) {
                    (true, _, true) => dhash86,
                    (true, _, false) => dhash64,
                    (_, true, true) => x910_hash86,
                    (_, true, false) => x910_hash64,
                    (false, false, true) => hash86,
                    (false, false, false) => hash64,
                }) else {
                    continue;
                };
                if let Some(alias) = detect_orig_chain_alias(&full, name) {
                    let adest = dir.join(alias);
                    let up_to_date = file_fingerprint(&adest) == Some(expected);
                    if !up_to_date {
                        clear_readonly(&adest);
                        let tmp = dir.join(format!("{}.adz-tmp", alias));
                        if fs::copy(src, &tmp).is_ok() && fs::rename(&tmp, &adest).is_ok() {
                            installed += 1;
                        } else {
                            let _ = fs::remove_file(&tmp);
                            pending += 1;
                        }
                    }
                } else {
                    let backup = dir.join(format!("{}.original", name));
                    if !backup.exists() {
                        let _ = fs::copy(&full, &backup);
                    }
                    clear_readonly(&full);
                    let tmp = dir.join(format!("{}.adz-tmp", name));
                    let aside = dir.join(format!("{}.adz-old", name));
                    if fs::copy(src, &tmp).is_ok() {
                        if fs::rename(&tmp, &full).is_ok() {
                            upgraded += 1;
                        } else {
                            let _ = fs::remove_file(&aside);
                            if fs::rename(&full, &aside).is_ok() {
                                if fs::rename(&tmp, &full).is_ok() {
                                    upgraded += 1;
                                } else {
                                    let _ = fs::rename(&aside, &full);
                                    pending += 1;
                                }
                            } else {
                                pending += 1;
                            }
                            let _ = fs::remove_file(&tmp);
                        }
                    } else {
                        pending += 1;
                    }
                }
            }
            for dll in &existing {
                let full = dir.join(dll);
                let is_wgi = dll.eq_ignore_ascii_case(WGI_DLL_NAME);
                let is_di = dll.eq_ignore_ascii_case(DINPUT8_DLL_NAME)
                    || dll.eq_ignore_ascii_case("dinput8_orig.dll");
                let is_910 = dll.eq_ignore_ascii_case("xinput9_1_0.dll")
                    || dll.eq_ignore_ascii_case("xinput9_1_0_orig.dll");
                let (src_opt, exp_opt) = match (is_wgi, is_di, is_910, want_32) {
                    (true, _, _, true) => (wgi86.as_deref(), whash86),
                    (true, _, _, false) => (wgi64.as_deref(), whash64),
                    (_, true, _, true) => (di86.as_deref(), dhash86),
                    (_, true, _, false) => (di64.as_deref(), dhash64),
                    (_, _, true, true) => (x910_86.as_deref(), x910_hash86),
                    (_, _, true, false) => (x910_64.as_deref(), x910_hash64),
                    (false, false, false, true) => (src86.as_deref(), hash86),
                    (false, false, false, false) => (src64.as_deref(), hash64),
                };
                let (Some(src), Some(expected)) = (src_opt, exp_opt) else {
                    continue;
                };
                let Some(cur_hash) = file_fingerprint(&full) else {
                    continue;
                };
                if cur_hash == expected {
                    continue;
                }
                clear_readonly(&full);
                let tmp = dir.join(format!("{}.adz-tmp", dll));
                let aside = dir.join(format!("{}.adz-old", dll));
                if fs::copy(src, &tmp).is_ok() {
                    if fs::rename(&tmp, &full).is_ok() {
                        upgraded += 1;
                    } else {
                        let _ = fs::remove_file(&aside);
                        if fs::rename(&full, &aside).is_ok() {
                            if fs::rename(&tmp, &full).is_ok() {
                                upgraded += 1;
                            } else {
                                let _ = fs::rename(&aside, &full);
                                pending += 1;
                            }
                        } else {
                            pending += 1;
                        }
                        let _ = fs::remove_file(&tmp);
                    }
                } else {
                    pending += 1;
                }
            }
            // If this is a Unity/WGI/SDL game that was previously installed with XInput only, add version.dll now
            if uses_wgi_with_cache(g, Some((&mut wgi_cache, &mut wgi_dirty)))
                && !existing.iter().any(|x| x.eq_ignore_ascii_case(WGI_DLL_NAME))
            {
                if let Some(src) = if want_32 { wgi86.as_deref() } else { wgi64.as_deref() } {
                    let dest = dir.join(WGI_DLL_NAME);
                    let backup = dir.join(format!("{}.original", WGI_DLL_NAME));
                    if dest.is_file() && !is_anti_deadzone_dll(&dest) && !backup.exists() {
                        let _ = fs::copy(&dest, &backup);
                    }
                    clear_readonly(&dest);
                    let tmp = dir.join(format!("{}.adz-tmp", WGI_DLL_NAME));
                    if fs::copy(src, &tmp).is_ok() && fs::rename(&tmp, &dest).is_ok() {
                        installed += 1;
                    } else {
                        let _ = fs::remove_file(&tmp);
                        pending += 1;
                    }
                }
            }
            // If this is a DirectInput-only game previously installed in v1.0.x (XInput fallback only), add dinput8.dll now.
            // Check in-memory installed list first, then cheap PE import check, and only run the
            // broader XInput byte scan last to avoid reading 8 MB per installed game on every sync.
            if !existing.iter().any(|x| {
                x.eq_ignore_ascii_case(DINPUT8_DLL_NAME)
                    || x.eq_ignore_ascii_case("dinput8_orig.dll")
            }) && uses_dinput8(g)
                && detect_direct_xinput_dll_names(g).is_empty()
            {
                if let Some(src) = if want_32 { di86.as_deref() } else { di64.as_deref() } {
                    let mut dest = dir.join(DINPUT8_DLL_NAME);
                    let mut target_name = DINPUT8_DLL_NAME;
                    if dest.is_file() && !is_anti_deadzone_dll(&dest) && !is_microsoft_dll(&dest) {
                        if let Some(alias) = detect_orig_chain_alias(&dest, DINPUT8_DLL_NAME) {
                            dest = dir.join(alias);
                            target_name = alias;
                        }
                    }
                    if target_name == DINPUT8_DLL_NAME {
                        let backup = dir.join(format!("{}.original", DINPUT8_DLL_NAME));
                        if dest.is_file() && !is_anti_deadzone_dll(&dest) && !backup.exists() {
                            let _ = fs::copy(&dest, &backup);
                        }
                    }
                    clear_readonly(&dest);
                    let tmp = dir.join(format!("{}.adz-tmp", target_name));
                    if fs::copy(src, &tmp).is_ok() && fs::rename(&tmp, &dest).is_ok() {
                        installed += 1;
                    } else {
                        let _ = fs::remove_file(&tmp);
                        pending += 1;
                    }
                }
            }
            continue;
        }

        // Only auto-install fresh into RHI games when both RHI sync & auto-install are enabled.
        if !g.from_rhi || !is_rhi_sync_enabled() || !is_rhi_auto_install_enabled() {
            continue;
        }
        if excluded.contains(&plower)
            || excluded.contains(&g.exclusion_key().to_lowercase())
            || (g.from_rhi && is_game_hidden(hidden, g))
        {
            continue;
        }
        let nlower = g.name.to_lowercase();
        if bl_names.contains(&nlower) || bl_prefixes.iter().any(|p| nlower.starts_with(p)) {
            continue;
        }
        let has_ac = *ac_cache
            .entry(plower.clone())
            .or_insert_with(|| g.has_anticheat());
        if has_ac && !crate::anticheat::is_discontinued_anticheat(&g.name, g.steam_app_id) {
            continue;
        }
        if crate::anticheat::awacy_matches(awacy, &g.name, g.steam_app_id) {
            continue;
        }
        if g.steam_app_id
            .and_then(|id| vac_map.get(&id))
            .copied()
            .unwrap_or(false)
        {
            continue;
        }
        // Do not automatically deploy to unrelated shared launchers outside the game.
        if g.runtime_exe.is_some() && !inside_game(dir, Path::new(&g.library_path)) {
            continue;
        }

        let cfg = g.settings();
        if install_auto(g, &cfg).is_ok() {
            installed += 1;
            installed_out[i] = true;
        } else {
            pending += 1;
        }
    }

    if wgi_dirty || wgi_cache.keys().any(|k| !Path::new(k).is_file()) {
        save_wgi_cache(&mut wgi_cache);
    }
    (installed, upgraded, pending, installed_out)
}

pub fn normalize_shape(s: &str) -> String {
    if s.eq_ignore_ascii_case("cross") {
        "cross".to_string()
    } else if s.eq_ignore_ascii_case("square") {
        "square".to_string()
    } else {
        "circle".to_string()
    }
}

pub fn read_config(game_dir: &str) -> AntiDeadzoneSettings {
    let central = profile_ini_path(game_dir);
    let ini = if central.is_file() {
        central
    } else {
        Path::new(game_dir).join(CONFIG_FILE_NAME)
    };
    // The proxy keys profiles by its actual directory. Seed a first install
    // from the old launcher profile without overwriting newer runtime edits.
    if !ini.exists() {
        if let Some(root) = launcher_root(game_dir) {
            return read_config(root);
        }
    }
    let Ok(text) = fs::read_to_string(ini) else {
        return AntiDeadzoneSettings::default();
    };
    let mut cfg = AntiDeadzoneSettings::default();
    let mut in_sec = false;
    for raw in text.trim_start_matches('\u{feff}').lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_sec = line[1..line.len() - 1]
                .trim()
                .eq_ignore_ascii_case("AntiDeadzone");
            continue;
        }
        if !in_sec {
            continue;
        }
        let Some(eq) = line.find('=') else {
            continue;
        };
        let k = line[..eq].trim();
        let v = line[eq + 1..].trim();
        if k.eq_ignore_ascii_case("Enabled") {
            cfg.enabled = v != "0" && !v.eq_ignore_ascii_case("false");
        } else if k.eq_ignore_ascii_case("Shape") {
            cfg.shape = normalize_shape(v);
        } else if k.eq_ignore_ascii_case("LeftAntiDeadzone") {
            if let Ok(d) = v.parse::<f64>() {
                if d.is_finite() {
                    cfg.left_anti_dz = d.clamp(0.0, 100.0);
                }
            }
        } else if k.eq_ignore_ascii_case("LeftBuffer") {
            if let Ok(d) = v.parse::<f64>() {
                if d.is_finite() {
                    cfg.left_buffer = d.clamp(0.0, 50.0);
                }
            }
        } else if k.eq_ignore_ascii_case("RightAntiDeadzone") {
            if let Ok(d) = v.parse::<f64>() {
                if d.is_finite() {
                    cfg.right_anti_dz = d.clamp(0.0, 100.0);
                }
            }
        } else if k.eq_ignore_ascii_case("RightBuffer") {
            if let Ok(d) = v.parse::<f64>() {
                if d.is_finite() {
                    cfg.right_buffer = d.clamp(0.0, 50.0);
                }
            }
        }
    }
    cfg
}

fn sanitize_val(v: f64, max: f64) -> f64 {
    if v.is_finite() { v.clamp(0.0, max) } else { 0.0 }
}

fn is_default_settings(s: &AntiDeadzoneSettings) -> bool {
    let shape = normalize_shape(&s.shape);
    sanitize_val(s.left_anti_dz, 100.0) < 0.05
        && sanitize_val(s.left_buffer, 50.0) < 0.05
        && sanitize_val(s.right_anti_dz, 100.0) < 0.05
        && sanitize_val(s.right_buffer, 50.0) < 0.05
        && shape == "circle"
}

pub fn write_config(game_dir: &str, s: &AntiDeadzoneSettings) {
    let ini = profile_ini_path(game_dir);
    let shape = normalize_shape(&s.shape);
    let l_dz = sanitize_val(s.left_anti_dz, 100.0);
    let l_buf = sanitize_val(s.left_buffer, 50.0);
    let r_dz = sanitize_val(s.right_anti_dz, 100.0);
    let r_buf = sanitize_val(s.right_buffer, 50.0);
    if is_default_settings(s) {
        let _ = fs::remove_file(&ini);
        // Also clear any leftover legacy per-game antideadzone.ini so 0% reset never resurrects old values.
        let legacy = Path::new(game_dir).join(CONFIG_FILE_NAME);
        if legacy.is_file() {
            clear_readonly(&legacy);
            let _ = fs::remove_file(&legacy);
        }
        bump_global_config_gen();
        return;
    }
    let text = format!(
        "[AntiDeadzone]\r\nEnabled={}\r\nShape={}\r\nLeftAntiDeadzone={:.1}\r\nLeftBuffer={:.1}\r\nRightAntiDeadzone={:.1}\r\nRightBuffer={:.1}\r\n",
        if s.enabled { 1 } else { 0 },
        shape,
        l_dz,
        l_buf,
        r_dz,
        r_buf,
    );
    let _ = atomic_write(&ini, text.as_bytes());
    bump_global_config_gen();
}

pub fn write_config_for_game(g: &GameEntry, s: &AntiDeadzoneSettings) {
    write_config(&g.install_path, s);
    if is_default_settings(s) && !g.library_path.is_empty() && !g.library_path.eq_ignore_ascii_case(&g.install_path) {
        // Prevent GameEntry::settings() fallback from resurrecting an older library_path profile.
        let fb = profile_ini_path(&g.library_path);
        if fb.is_file() {
            let _ = fs::remove_file(&fb);
        }
        let fb_legacy = Path::new(&g.library_path).join(CONFIG_FILE_NAME);
        if fb_legacy.is_file() {
            clear_readonly(&fb_legacy);
            let _ = fs::remove_file(&fb_legacy);
        }
    }
}

/// Complete zero-trace uninstaller invoked by `Anti-Deadzone Manager.exe --uninstall`.
/// Removes all installed per-game proxy DLLs, Scheduled Task, Run key, Registry entries,
/// Start Menu & Desktop shortcuts, legacy AppData, and install directory files
/// (keeping ONLY `data\profiles\` if `keep_profiles == true`).
fn build_uninstall_cleanup_ps(exe: &Path, install_dir: &Path, keep_profiles: bool) -> String {
    let exe_esc = exe.to_string_lossy().replace('\'', "''");
    if keep_profiles {
        format!(
            "Start-Sleep -Milliseconds 600; \
             for ($i = 0; $i -lt 10; $i++) {{ \
             Remove-Item -LiteralPath '{exe_esc}' -Force -ErrorAction SilentlyContinue; \
             if (-not (Test-Path -LiteralPath '{exe_esc}')) {{ break }}; \
             Start-Sleep -Milliseconds 250 }}"
        )
    } else {
        let dir_esc = install_dir.to_string_lossy().replace('\'', "''");
        format!(
            "Start-Sleep -Milliseconds 600; \
             for ($i = 0; $i -lt 10; $i++) {{ \
             Remove-Item -LiteralPath '{exe_esc}' -Force -ErrorAction SilentlyContinue; \
             Remove-Item -LiteralPath '{dir_esc}' -Recurse -Force -ErrorAction SilentlyContinue; \
             if (-not (Test-Path -LiteralPath '{dir_esc}')) {{ break }}; \
             Start-Sleep -Milliseconds 250 }}"
        )
    }
}

pub fn perform_full_uninstall(keep_profiles: bool) {
    use std::os::windows::process::CommandExt;

    // 1. Stop any other running instances of Anti-Deadzone Manager (exclude current PID).
    let my_pid = std::process::id();
    unsafe {
        let cls = to_wide("AntiDeadzoneMainWnd");
        let existing = FindWindowW(cls.as_ptr(), std::ptr::null());
        if !existing.is_null() {
            let mut pid: u32 = 0;
            GetWindowThreadProcessId(existing, &mut pid);
            if pid != 0 && pid != my_pid {
                PostMessageW(existing, 0x8008 /* WM_APP_QUIT */, 0, 0);
                for _ in 0..20 {
                    std::thread::sleep(std::time::Duration::from_millis(40));
                    if IsWindow(existing) == 0 {
                        break;
                    }
                }
            }
        }
    }
    let stop_ps = format!(
        "Get-Process -Name 'Anti-Deadzone Manager','AntiDeadzone' -ErrorAction SilentlyContinue | \
         Where-Object {{ $_.Id -ne {my_pid} }} | Stop-Process -Force -ErrorAction SilentlyContinue"
    );
    let _ = run_ps_elevated_if_needed(&stop_ps);
    std::thread::sleep(std::time::Duration::from_millis(250));

    // 2. Remove proxy DLLs from every known game (RHI + manual + tracked runtime paths).
    let mut dirs: HashSet<String> = HashSet::new();
    let [library, settings, manifest] = rhi_files();
    let mut all_known = load_games_from(&library, &settings, &manifest, &manual_db_path());
    tracking::apply(&mut all_known);
    for g in all_known {
        if !g.install_path.is_empty() {
            dirs.insert(trim_end_slash(&g.install_path));
        }
        if !g.library_path.is_empty() {
            dirs.insert(trim_end_slash(&g.library_path));
        }
    }
    if let Ok(bytes) = fs::read(data_dir().join("runtime_paths.json")) {
        let s = String::from_utf8_lossy(&bytes);
        if let Ok(map) = serde_json::from_str::<HashMap<String, PathBuf>>(s.trim_start_matches('\u{feff}')) {
            for p in map.values() {
                if let Some(par) = p.parent() {
                    dirs.insert(trim_end_slash(&par.to_string_lossy()));
                }
            }
        }
    }
    if let Ok(bytes) = fs::read(data_dir().join("wgi_cache.json")) {
        let s = String::from_utf8_lossy(&bytes);
        if let Ok(map) = serde_json::from_str::<HashMap<String, WgiCacheEntry>>(s.trim_start_matches('\u{feff}')) {
            for k in map.keys() {
                if let Some(par) = Path::new(k).parent() {
                    dirs.insert(trim_end_slash(&par.to_string_lossy()));
                }
            }
        }
    }
    for d in dirs {
        let dp = Path::new(&d);
        if dp.is_dir() {
            let _ = uninstall_inner(&d, !keep_profiles);
            let log = dp.join("antideadzone.log");
            if log.is_file() {
                clear_readonly(&log);
                let _ = fs::remove_file(&log);
            }
        }
    }

    // 3. Remove Scheduled Task & Run key.
    set_run_key(false);
    let task_s = STARTUP_TASK_NAME.replace('\'', "''");
    let _ = run_ps_elevated_if_needed(&format!(
        "Unregister-ScheduledTask -TaskName '{task_s}' -Confirm:$false -ErrorAction SilentlyContinue"
    ));

    // 4. Delete Registry keys (HKCU\Software\AntiDeadzone & Uninstall registration).
    unsafe {
        let sub1 = to_wide(r"Software\AntiDeadzone");
        RegDeleteTreeW(HKEY_CURRENT_USER, sub1.as_ptr());
        let sub2 = to_wide(r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Anti-Deadzone Manager");
        RegDeleteTreeW(HKEY_CURRENT_USER, sub2.as_ptr());
    }

    // 5. Remove Start Menu & Desktop shortcuts (both current and legacy names).
    if let Some(appdata) = std::env::var_os("APPDATA") {
        let sm = PathBuf::from(appdata)
            .join("Microsoft")
            .join("Windows")
            .join("Start Menu")
            .join("Programs");
        for name in ["Anti-Deadzone Manager.lnk", "AntiDeadzone Manager.lnk"] {
            let _ = fs::remove_file(sm.join(name));
        }
    }
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        let desk = PathBuf::from(profile).join("Desktop");
        for name in ["Anti-Deadzone Manager.lnk", "AntiDeadzone Manager.lnk"] {
            let _ = fs::remove_file(desk.join(name));
        }
    }

    // 6. Remove legacy %LOCALAPPDATA%\AntiDeadzone if present.
    let legacy = legacy_data_dir();
    if legacy != data_dir() && legacy.is_dir() {
        let _ = fs::remove_dir_all(&legacy);
    }

    // 7. Clean install directory (everything except data\profiles if keep_profiles; or EVERYTHING including folder itself).
    if let Ok(exe) = std::env::current_exe() {
        if let Some(install_dir) = exe.parent() {
            let dlls = install_dir.join("dlls");
            if dlls.is_dir() {
                let _ = fs::remove_dir_all(&dlls);
            }
            let src = install_dir.join("source");
            if src.is_dir() {
                let _ = fs::remove_dir_all(&src);
            }
            let _ = fs::remove_file(install_dir.join("AntiDeadzone.exe"));
            let _ = fs::remove_file(install_dir.join("Anti-Deadzone Manager Setup.exe"));

            let ddir = install_dir.join("data");
            if keep_profiles {
                if let Ok(rd) = fs::read_dir(&ddir) {
                    for e in rd.flatten() {
                        let p = e.path();
                        if !e.file_name().to_string_lossy().eq_ignore_ascii_case("profiles") {
                            if p.is_dir() {
                                let _ = fs::remove_dir_all(&p);
                            } else {
                                let _ = fs::remove_file(&p);
                            }
                        }
                    }
                }
                // Spawn short-lived detached PowerShell (from TEMP so install_dir isn't held as CWD) to delete our exe after exit.
                let ps = build_uninstall_cleanup_ps(&exe, install_dir, true);
                let _ = std::process::Command::new("powershell.exe")
                    .args([
                        "-NoProfile",
                        "-NonInteractive",
                        "-WindowStyle",
                        "Hidden",
                        "-EncodedCommand",
                        &encode_ps_utf16_b64(&ps),
                    ])
                    .current_dir(std::env::temp_dir())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .creation_flags(CREATE_NO_WINDOW)
                    .spawn();
            } else {
                if ddir.is_dir() {
                    let _ = fs::remove_dir_all(&ddir);
                }
                // Delete our own exe AND the install directory itself after exit (0 trace!).
                let ps = build_uninstall_cleanup_ps(&exe, install_dir, false);
                let _ = std::process::Command::new("powershell.exe")
                    .args([
                        "-NoProfile",
                        "-NonInteractive",
                        "-WindowStyle",
                        "Hidden",
                        "-EncodedCommand",
                        &encode_ps_utf16_b64(&ps),
                    ])
                    .current_dir(std::env::temp_dir())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .creation_flags(CREATE_NO_WINDOW)
                    .spawn();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uninstall_cleanup_ps_handles_spaces_and_quotes() {
        let dir = Path::new(r"D:\Bob's Programs\Anti-Deadzone Manager");
        let exe = dir.join("Anti-Deadzone Manager.exe");

        let keep = build_uninstall_cleanup_ps(&exe, dir, true);
        assert!(keep.contains("-LiteralPath 'D:\\Bob''s Programs\\Anti-Deadzone Manager\\Anti-Deadzone Manager.exe'"));
        assert!(!keep.contains("-Recurse"));
        assert!(!keep.contains("Remove-Item -LiteralPath 'D:\\Bob''s Programs\\Anti-Deadzone Manager' "));

        let full = build_uninstall_cleanup_ps(&exe, dir, false);
        assert!(full.contains("-LiteralPath 'D:\\Bob''s Programs\\Anti-Deadzone Manager\\Anti-Deadzone Manager.exe'"));
        assert!(full.contains("-LiteralPath 'D:\\Bob''s Programs\\Anti-Deadzone Manager' -Recurse -Force"));
    }

    #[test]
    fn app_settings_rhi_flags_roundtrip_and_default_on() {
        let empty: AppSettings = serde_json::from_str("{}").unwrap();
        assert!(empty.rhi_sync.unwrap_or(true));
        assert!(empty.rhi_auto_install.unwrap_or(true));

        let s = AppSettings {
            rhi_library_path: Some(r"D:\RHI\game_library.json".into()),
            hdr_nits: Some(250.0),
            overlay_scale: Some(1.25),
            rhi_sync: Some(false),
            rhi_auto_install: Some(false),
            auto_check_updates: Some(false),
            last_update_check_unix: Some(1_700_000_000),
            hidden_games: Vec::new(),
            hidden_was_installed: Vec::new(),
            delete_profile_on_remove: None,
            keep_profile_on_remove: None,
            sort_mode: None,
        };
        let json = serde_json::to_string_pretty(&s).unwrap();
        let back: AppSettings = serde_json::from_str(&json).unwrap();
        assert_eq!(back, s);
        assert_eq!(back.overlay_scale, Some(1.25));
        let loaded_sc = load_overlay_scale();
        assert!((MIN_OVERLAY_SCALE..=MAX_OVERLAY_SCALE).contains(&loaded_sc));
        assert_eq!(back.rhi_sync, Some(false));
        assert_eq!(back.rhi_auto_install, Some(false));
    }

    #[test]
    fn parse_iso8601_and_play_sessions_timestamps() {
        assert_eq!(parse_iso8601_utc_secs("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_iso8601_utc_secs("2000-01-01T00:00:00Z"), Some(946_684_800));
        assert_eq!(
            parse_iso8601_utc_secs("2001-01-03T12:02:00.123456Z"),
            parse_iso8601_utc_secs("2001-01-03T12:02:00Z")
        );
        assert!(
            parse_iso8601_utc_secs("2001-01-03T12:02:00Z").unwrap()
                > parse_iso8601_utc_secs("2001-01-03T12:00:00Z").unwrap()
        );
        assert_eq!(parse_iso8601_utc_secs("bad"), None);

        let sample = r#"{
            "Games": {
                "Sample Game|Steam": [
                    {"Start":"2001-01-02T01:00:00Z","End":"2001-01-02T02:00:00Z","Seconds":3600},
                    {"Start":"2001-01-03T12:00:00.0000000Z","End":"2001-01-03T12:02:00.123456Z","Seconds":120}
                ],
                "Example|Manual": [
                    {"Start":"2001-01-01T10:00:00Z","End":"","Seconds":0}
                ]
            }
        }"#;
        let map = parse_play_sessions_json(sample);
        let cp = parse_iso8601_utc_secs("2001-01-03T12:02:00Z").unwrap();
        let ctrl = parse_iso8601_utc_secs("2001-01-01T10:00:00Z").unwrap();
        assert_eq!(map.get("sample game|steam"), Some(&cp));
        assert_eq!(map.get("sample game"), Some(&cp));
        assert_eq!(map.get("example|manual"), Some(&ctrl));
        assert_eq!(map.get("example"), Some(&ctrl));
    }

    #[test]
    fn rhi_sync_disabled_loads_only_manual_entries() {
        let root = std::env::temp_dir().join(format!("adz-no-rhi-{}", std::process::id()));
        let gdir = root.join("ManualGame");
        fs::create_dir_all(&gdir).unwrap();
        let manual = root.join("games.json");
        fs::write(
            &manual,
            serde_json::json!([{"Name":"Manual Game","InstallPath":gdir}]).to_string(),
        )
        .unwrap();
        let loaded = load_games_from(Path::new(""), Path::new(""), Path::new(""), &manual);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].name, "Manual Game");
        assert!(!loaded[0].from_rhi);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn config_roundtrip() {
        let dir = std::env::temp_dir().join("adz_rust_test_cfg");
        let _ = fs::create_dir_all(&dir);
        let s = AntiDeadzoneSettings {
            enabled: true,
            shape: "circle".into(),
            left_anti_dz: 19.5,
            left_buffer: 1.2,
            right_anti_dz: 18.0,
            right_buffer: 0.5,
        };
        write_config(&dir.to_string_lossy(), &s);
        let r = read_config(&dir.to_string_lossy());
        assert_eq!(r, s);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn block_flag_write() {
        let flag = InputBlockFlag::new();
        flag.set_blocked(true);
        flag.set_blocked(false);
    }

    #[test]
    fn rhi_browse_switch_and_reset() {
        let root = std::env::temp_dir().join(format!("adz-rhi-{}", std::process::id()));
        let sub = root.join("bin");
        fs::create_dir_all(&sub).unwrap();
        let settings = root.join("settings.json");
        let manifest = root.join("manifest.json");
        let library = root.join("game_library.json");
        let a = root.join("Small.exe");
        let b = root.join("Large.exe");
        let c = sub.join("Small.exe");
        fs::write(&a, b"xinput1_3.dll").unwrap();
        fs::write(&b, b"Much larger binary xinput1_4.dll").unwrap();
        fs::write(&c, b"xinput9_1_0.dll").unwrap();
        let write = |path: &Path, value: serde_json::Value| fs::write(path, value.to_string()).unwrap();
        write(&library, serde_json::json!({"ManualGames":[{"Name":"My Game","InstallPath":root}]}));
        write(&manifest, serde_json::json!({"launchExeOverrides":{"my game":"bin/Small.exe"}}));
        let load = || load_games_from(&library,&settings,&manifest,&root.join("games.json")).remove(0);
        let select = |path: &Path| {
            let map = serde_json::json!({"MY GAME":path}).to_string();
            write(&settings, serde_json::json!({"LaunchExeOverrides":map}));
        };
        select(&a);
        let first = load();
        assert_eq!(first.executable(),Some(a.clone()));
        assert_eq!(detect_target_dll_names(&first),vec!["xinput1_3.dll"]);
        assert!(game_for_image(std::slice::from_ref(&first),&b).is_none());
        select(&b);
        let second = load();
        assert_ne!(first,second);
        assert_eq!(second.executable(),Some(b.clone()));
        assert_eq!(detect_target_dll_names(&second),vec!["xinput1_4.dll"]);
        select(&c);
        let nested = load();
        assert_eq!(Path::new(&nested.install_path),sub);
        assert_eq!(nested.exclusion_key(),first.exclusion_key());
        assert!(game_for_image(std::slice::from_ref(&nested),&a).is_none());
        assert_eq!(detect_target_dll_names(&nested),vec!["xinput9_1_0.dll"]);
        select(&root.join("missing.exe"));
        assert_eq!(load().executable(),Some(c.clone()));
        write(&settings,serde_json::json!({"LaunchExeOverrides":{}}));
        assert_eq!(load().executable(),Some(c));
        write(&manifest,serde_json::json!({}));
        assert_eq!(load().executable(),Some(b));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn organized_recomp_uses_runtime_for_overlay_and_profile() {
        let root = std::env::temp_dir().join(format!("adz-recomp-{}", std::process::id()));
        let game = root.join("game");
        fs::create_dir_all(&game).unwrap();
        let base = root.to_str().unwrap();
        let runtime = game.to_str().unwrap();
        let stub = root.join("Condemned2.exe");
        let image = game.join("Condemned2.exe");
        fs::write(root.join("Condemned 2 Bloodier Edition.exe"), [0; 64]).unwrap();
        fs::write(&image, [0; 128]).unwrap();
        assert_eq!(runtime_dir(base), base);
        fs::write(root.join("recomplauncher.json"), "{}").unwrap();
        assert_eq!(runtime_dir(base), base);
        fs::write(&stub, [0; 8]).unwrap();
        assert_eq!(runtime_dir(base), runtime);
        assert_eq!(runtime_dir(runtime), runtime);
        let games = [GameEntry {
            install_path: runtime_dir(base),
            name: "Condemned 2".into(),
            from_rhi: true,
            source: "Manual".into(),
            steam_app_id: None,
            ..Default::default()
        }];
        assert!(game_for_image(&games, &stub).is_none());
        assert!(game_for_image(&games, &image).is_some());
        let mut selected = GameEntry { library_path: base.into(), ..Default::default() };
        selected.resolve_launch(Some(stub.clone()));
        assert_eq!(selected.launch_exe.as_ref(), Some(&stub));
        assert_eq!(selected.executable().as_ref(), Some(&image));
        assert!(game_for_image(std::slice::from_ref(&selected), &image).is_some());
        assert!(game_for_image(std::slice::from_ref(&selected), &stub).is_some());
        selected.library_path = runtime.into();
        selected.resolve_launch(Some(stub.clone()));
        assert_eq!(selected.install_path, runtime);
        assert_eq!(selected.executable().as_ref(), Some(&image));
        assert_eq!(selected.launch_exe.as_ref(), Some(&stub));
        selected.resolve_launch(Some(root.join("Condemned 2 Bloodier Edition.exe")));
        assert_eq!(selected.executable().as_ref(), Some(&image));
        assert_eq!(find_main_exe(runtime).unwrap(), image);
        fs::write(root.join(CONFIG_FILE_NAME), "[AntiDeadzone]\nRightAntiDeadzone=22").unwrap();
        assert_eq!(read_config(runtime).right_anti_dz, 22.0);
        fs::write(game.join(CONFIG_FILE_NAME), "[AntiDeadzone]\nRightAntiDeadzone=10").unwrap();
        assert_eq!(read_config(runtime).right_anti_dz, 10.0);
        fs::create_dir_all(root.join("EasyAntiCheat")).unwrap();
        assert!(has_anticheat_files(runtime));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn image_query_matches_current_executable() {
        let image = process_image(std::process::id()).unwrap();
        assert_eq!(image, std::env::current_exe().unwrap());
    }

    #[test]
    fn directory_hash_is_stable() {
        assert_eq!(fnv1a_32_lower_dir(r"C:\Fixtures\Sample Package"), 0xa0833200);
        assert_eq!(fnv1a_32_lower_dir(r"C:\Fixtures\Sample Package\game"), 0xdf84dade);
    }

    #[test]
    #[ignore = "requires an RHI library and ADZ_TEST_PACKAGE, with optional ADZ_TEST_GAME"]
    fn local_rhi_and_pe_detection() {
        let games = load_all_games();
        assert!(!games.is_empty(), "Expected RHI games to load");
        let package_path = std::env::var("ADZ_TEST_PACKAGE").expect("set ADZ_TEST_PACKAGE");
        let package = package_path.as_str();
        let runtime = Path::new(package).join("game");
        if runtime.join("Condemned2.exe").is_file() && Path::new(package).join("recomplauncher.json").is_file() {
            let dir = runtime.to_str().unwrap();
            assert_eq!(runtime_dir(package), dir);
            assert_eq!(find_main_exe(dir).unwrap(), runtime.join("Condemned2.exe"));
            let game = games.iter().find(|g| g.install_path.eq_ignore_ascii_case(dir)).unwrap();
            assert!(!detect_is_32bit(game));
            assert!(detect_target_dll_names(game).iter().any(|n| n == "xinput1_4.dll"));
            assert!(games.iter().any(|g| g.install_path.eq_ignore_ascii_case(dir)));
        }
        let Ok(game_dir) = std::env::var("ADZ_TEST_GAME") else { return; };
        let cr = game_dir.as_str();
        if Path::new(cr).is_dir() {
            let game = GameEntry { install_path: cr.into(), ..Default::default() };
            assert!(!detect_is_32bit(&game));
            let dlls = detect_target_dll_names(&game);
            assert!(dlls.iter().any(|d| d.eq_ignore_ascii_case("xinput1_4.dll")));
        }
    }

    #[test]
    fn wgi_cache_entry_deserializes_object_format_and_icase_scan_matches() {
        let json = r#"{"C:\\Games\\Demo\\Demo.exe":{"size":1234,"mtime":5678,"wgi":true}}"#;
        let parsed: HashMap<String, WgiCacheEntry> = serde_json::from_str(json).unwrap();
        assert_eq!(parsed.len(), 1);
        let entry = parsed.get(r"C:\Games\Demo\Demo.exe").unwrap();
        assert_eq!((entry.size, entry.mtime, entry.wgi), (1234, 5678, true));
        assert!(serde_json::from_str::<HashMap<String, (u64, u64, bool)>>(json).is_err());

        assert!(contains_bytes_icase(b"prefix XInput1_4.dll suffix", b"xinput1_4.dll"));
        assert!(!contains_bytes_icase(b"prefix XInput1_3.dll suffix", b"xinput1_4.dll"));
        assert!(contains_bytes_icase(b"x", b"x"));
        assert!(!contains_bytes_icase(b"", b"x"));

        let mut u16_buf = vec![b'a', 0xFF];
        for b in b"WiNdOwS.GaMiNg.InPuT" {
            u16_buf.push(*b);
            u16_buf.push(0);
        }
        assert!(contains_utf16_icase(&u16_buf, b"windows.gaming.input"));
        assert!(!contains_utf16_icase(&u16_buf, b"xinput1_4.dll"));
    }
}
// Process discovery is read-only. The ordinary install path still performs
// the exclusion, anti-cheat, architecture and library-boundary checks.
pub mod tracking {
    use super::*;
    use std::sync::{LazyLock, Mutex};
    use windows_sys::Win32::Foundation::{FILETIME, RECT};
    use windows_sys::Win32::System::Threading::GetProcessTimes;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetClientRect, GetWindow, IsIconic, IsWindowVisible, GW_OWNER,
    };

    type Paths = HashMap<String, PathBuf>;
    static LIVE: LazyLock<Mutex<Paths>> = LazyLock::new(Default::default);
    fn cache() -> PathBuf {
        data_dir().join("runtime_paths.json")
    }
    fn saved() -> Paths {
        fs::read_to_string(cache())
            .ok()
            .and_then(|s| serde_json::from_str(s.trim_start_matches('\u{feff}')).ok())
            .unwrap_or_default()
    }

    fn key(g: &GameEntry) -> String {
        let selection = g.launch_exe.as_deref().unwrap_or(Path::new(""));
        format!("{}|{}|{}", g.name, g.library_path, selection.display()).to_lowercase()
    }

    fn suitable(path: &Path) -> bool {
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_lowercase();
        name.ends_with(".exe")
            && ![
                "launcher",
                "updater",
                "setup",
                "unins",
                "crash",
                "reporter",
                "webview",
                "helper",
                "browser",
                "overlay",
                "anticheat",
                "battleye",
                "redist",
                "bootstrap",
                "splash",
                "cefsubprocess",
                "antideadzone",
            ]
            .iter()
            .any(|s| name.contains(s))
            && ![
                "steam.exe",
                "explorer.exe",
                "cmd.exe",
                "powershell.exe",
                "pwsh.exe",
                "firefox.exe",
                "chrome.exe",
                "msedge.exe",
                "discord.exe",
                "brave.exe",
                "conhost.exe",
            ]
            .contains(&name.as_str())
    }

    fn renderer(path: &Path) -> bool {
        read_pe_imported_dlls(path).iter().any(|dll| {
            let d = dll.to_ascii_lowercase();
            [
                "d3d9.dll",
                "d3d10.dll",
                "d3d11.dll",
                "d3d12.dll",
                "dxgi.dll",
                "vulkan-1.dll",
                "opengl32.dll",
                "unityplayer.dll",
                "sdl2.dll",
                "sdl3.dll",
            ]
            .contains(&d.as_str())
        })
    }

    pub(super) fn apply(games: &mut [GameEntry]) {
        let saved = saved();
        let live = LIVE.lock().unwrap_or_else(|e| e.into_inner()).clone();
        for g in games.iter_mut().filter(|g| g.from_rhi) {
            let id = key(g);
            let Some(exe) = live.get(&id).or_else(|| saved.get(&id)) else {
                continue;
            };
            let Some(dir) = exe.parent() else { continue };
            if !suitable(exe)
                || !exe.is_file()
                || (!live.contains_key(&id) && !inside_game(exe, Path::new(&g.library_path)))
            {
                continue;
            }
            if g.runtime_exe.as_deref().is_some_and(|p| same_path(p, exe)) {
                continue;
            }
            g.install_path = dir.to_string_lossy().into_owned();
            g.runtime_exe = Some(exe.clone());
            g.tracked = true;
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct Link {
        born: u64,
        game: usize,
        depth: u8,
    }

    fn birth(pid: u32) -> Option<u64> {
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                return None;
            }
            let mut t: [FILETIME; 4] = std::mem::zeroed();
            let ok = GetProcessTimes(h, &mut t[0], &mut t[1], &mut t[2], &mut t[3]);
            CloseHandle(h);
            (ok != 0)
                .then(|| (u64::from(t[0].dwHighDateTime) << 32) | u64::from(t[0].dwLowDateTime))
        }
    }

    // Remember descendants by PID AND creation time. A parent which disappeared
    // since the previous snapshot can still identify its surviving children.
    fn propagate(
        rows: &[(u32, String, u32)],
        prev: &HashMap<u32, Link>,
        mut now: HashMap<u32, Link>,
        mut time: impl FnMut(u32) -> Option<u64>,
    ) -> HashMap<u32, Link> {
        let present: HashSet<_> = rows.iter().map(|r| r.0).collect();
        for &(pid, _, _) in rows {
            if let Some(old) = prev.get(&pid) {
                if !now.contains_key(&pid) && time(pid) == Some(old.born) {
                    now.insert(pid, *old);
                }
            }
        }
        for _ in 0..32 {
            let mut progress = false;
            for &(pid, _, parent) in rows {
                if now.contains_key(&pid) || parent == 0 {
                    continue;
                }
                let source = if present.contains(&parent) {
                    now.get(&parent)
                } else {
                    prev.get(&parent)
                };
                let Some(&link) = source else { continue };
                let Some(born) = time(pid) else { continue };
                if born < link.born || link.depth >= 32 {
                    continue;
                }
                now.insert(
                    pid,
                    Link {
                        born,
                        game: link.game,
                        depth: link.depth + 1,
                    },
                );
                progress = true;
            }
            if !progress {
                break;
            }
        }
        now
    }

    fn foreground() -> Option<u32> {
        unsafe {
            let w = GetForegroundWindow();
            let mut r: RECT = std::mem::zeroed();
            if w.is_null()
                || IsWindowVisible(w) == 0
                || IsIconic(w) != 0
                || !GetWindow(w, GW_OWNER).is_null()
                || GetClientRect(w, &mut r) == 0
                || r.right < 320
                || r.bottom < 200
            {
                return None;
            }
            let mut pid = 0;
            GetWindowThreadProcessId(w, &mut pid);
            (pid != 0 && pid != std::process::id()).then_some(pid)
        }
    }

    pub struct Tracker {
        games: Vec<GameEntry>,
        roots: HashMap<String, Vec<(PathBuf, usize)>>,
        links: HashMap<u32, Link>,
        pending: Option<(u32, Link, u8)>,
        live: HashMap<String, (u32, u64)>,
        saved: Paths,
    }

    impl Tracker {
        pub fn new() -> Self {
            let [library, settings, manifest] = rhi_files();
            let games = load_games_from(&library, &settings, &manifest, &manual_db_path());
            Self::for_games(games)
        }

        pub fn refresh(&mut self) {
            let [library, settings, manifest] = rhi_files();
            let games = load_games_from(&library, &settings, &manifest, &manual_db_path());
            if games == self.games {
                return;
            }
            // Remap existing game indices so live tracked processes survive RHI updates while playing!
            let old_keys: Vec<String> = self.games.iter().map(key).collect();
            let new_idx_by_key: HashMap<String, usize> = games
                .iter()
                .enumerate()
                .map(|(i, g)| (key(g), i))
                .collect();
            let mut preserved_links = HashMap::new();
            for (&pid, &link) in &self.links {
                if let Some(old_k) = old_keys.get(link.game) {
                    if let Some(&new_i) = new_idx_by_key.get(old_k) {
                        preserved_links.insert(pid, Link { game: new_i, ..link });
                    }
                }
            }
            let preserved_live: HashMap<String, (u32, u64)> = self
                .live
                .iter()
                .filter(|(k, _)| new_idx_by_key.contains_key(*k))
                .map(|(k, v)| (k.clone(), *v))
                .collect();
            LIVE.lock()
                .unwrap_or_else(|e| e.into_inner())
                .retain(|k, _| new_idx_by_key.contains_key(k));
            let mut next = Self::build_roots(games, self.saved.clone());
            next.links = preserved_links;
            next.live = preserved_live;
            *self = next;
        }

        fn build_roots(games: Vec<GameEntry>, saved_paths: Paths) -> Self {
            let mut roots: HashMap<String, Vec<(PathBuf, usize)>> = HashMap::new();
            for (i, g) in games.iter().enumerate().filter(|(_, g)| g.from_rhi) {
                let Some(path) = g.launch_exe.clone().or_else(|| g.executable()) else {
                    continue;
                };
                if !path
                    .extension()
                    .is_some_and(|s| s.eq_ignore_ascii_case("exe"))
                {
                    continue;
                }
                let stem = path
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_lowercase();
                roots.entry(stem).or_default().push((path, i));
            }
            Self {
                games,
                roots,
                links: HashMap::new(),
                pending: None,
                live: HashMap::new(),
                saved: saved_paths,
            }
        }

        fn for_games(games: Vec<GameEntry>) -> Self {
            LIVE.lock().unwrap_or_else(|e| e.into_inner()).clear();
            Self::build_roots(games, saved())
        }

        pub fn is_empty(&self) -> bool {
            self.roots.is_empty()
        }

        pub fn poll(&mut self) -> bool {
            self.observe(foreground())
        }

        fn observe(&mut self, focused: Option<u32>) -> bool {
            let rows = process_snapshot();
            if rows.is_empty() {
                return false;
            }
            let mut seeds = HashMap::new();
            for (pid, name, _) in &rows {
                let Some(candidates) = self.roots.get(&name.to_lowercase()) else {
                    continue;
                };
                let Some(image) = process_image(*pid) else {
                    continue;
                };
                let mut matches = candidates.iter().filter(|(p, _)| same_path(p, &image));
                let Some((_, game)) = matches.next() else {
                    continue;
                };
                if matches.next().is_some() {
                    continue;
                }
                if let Some(born) = birth(*pid) {
                    seeds.insert(
                        *pid,
                        Link {
                            born,
                            game: *game,
                            depth: 0,
                        },
                    );
                }
            }
            self.links = propagate(&rows, &self.links, seeds, birth);
            let mut changed = false;
            self.live.retain(|id, (pid, born)| {
                if self.links.get(pid).is_some_and(|l| l.born == *born) {
                    return true;
                }
                let old = LIVE.lock().unwrap_or_else(|e| e.into_inner()).remove(id);
                changed |= old.as_ref() != self.saved.get(id);
                false
            });
            let Some((pid, link)) = focused.and_then(|p| self.links.get(&p).map(|l| (p, *l)))
            else {
                self.pending = None;
                return changed;
            };
            let count = match self.pending {
                Some((p, l, n)) if p == pid && l == link => n.saturating_add(1),
                _ => 1,
            };
            self.pending = Some((pid, link, count));
            if count != 3 || link.depth == 0 {
                return changed;
            }
            let Some(image) = process_image(pid) else {
                self.pending = Some((pid, link, count.saturating_sub(1)));
                return changed;
            };
            if birth(pid) != Some(link.born) || !suitable(&image) {
                return changed;
            }
            changed | self.accept(pid, link, image)
        }

        fn accept(&mut self, pid: u32, link: Link, image: PathBuf) -> bool {
            let g = &self.games[link.game];
            let id = key(g);
            if g.runtime_exe
                .as_deref()
                .is_some_and(|p| same_path(p, &image))
            {
                return false;
            }
            if self
                .live
                .get(&id)
                .and_then(|(old, _)| self.links.get(old))
                .is_some_and(|l| l.depth > link.depth)
            {
                return false;
            }
            if self.games.iter().enumerate().any(|(i, other)| {
                i != link.game
                    && (other
                        .launch_exe
                        .as_deref()
                        .is_some_and(|p| same_path(p, &image))
                        || other
                            .runtime_exe
                            .as_deref()
                            .is_some_and(|p| same_path(p, &image)))
            }) {
                return false;
            }
            let local = inside_game(&image, Path::new(&g.library_path));
            if !local && !renderer(&image) {
                return false;
            }
            let previous = LIVE
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(id.clone(), image.clone());
            self.live.insert(id.clone(), (pid, link.born));
            let changed = previous.as_ref().or_else(|| self.saved.get(&id)) != Some(&image);
            if local && changed {
                self.saved.insert(id, image);
                if let Ok(bytes) = serde_json::to_vec_pretty(&self.saved) {
                    let _ = atomic_write(&cache(), &bytes);
                }
            }
            changed
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        #[test]
        fn chain_survives_exit_and_rejects_reused_pid() {
            let root = Link {
                born: 10,
                game: 3,
                depth: 0,
            };
            let root_only = HashMap::from([(1, root)]);
            let rows = vec![
                (3, String::new(), 2),
                (2, String::new(), 1),
                (4, String::new(), 99),
            ];
            let next = propagate(&rows, &root_only, HashMap::new(), |pid| {
                Some(pid as u64 * 10)
            });
            assert_eq!(next[&3].depth, 2);
            assert!(!next.contains_key(&4));
            let last = propagate(&rows[..1], &next, HashMap::new(), |_| Some(30));
            assert_eq!(last[&3].game, 3);
            let reused = propagate(&rows, &root_only, HashMap::new(), |_| Some(5));
            assert!(reused.is_empty());
            let reused = propagate(
                &[(1, String::new(), 0), (2, String::new(), 1)],
                &root_only,
                HashMap::new(),
                |_| Some(100),
            );
            assert!(reused.is_empty());
        }
        #[test]
        fn windows_launch_chain() {
            use std::{process::Command,thread,time::Duration};
            use std::os::windows::process::CommandExt;
            let file = std::env::current_exe().unwrap();
            let spawn = |path:&Path, role:&str, base:&Path| {
                Command::new(path).args(["--exact","core::tracking::tests::windows_launch_chain"])
                    .env("ADZ_CHILD_ROLE",role).env("ADZ_TEST_BASE",base)
                    .creation_flags(0x08000000).spawn().unwrap()
            };
            let wait = |flag:&Path| {
                for _ in 0..250 {
                    if flag.is_file(){return}
                    thread::sleep(Duration::from_millis(20));
                }
                panic!("Timeout waiting for {}",flag.display());
            };
            if let Ok(role)=std::env::var("ADZ_CHILD_ROLE"){
                let base=PathBuf::from(std::env::var_os("ADZ_TEST_BASE").unwrap());
                match role.as_str() {
                    "launcher"=>{let mut bridge=spawn(&base.join("Bridge.exe"),"bridge",&base);wait(&base.join("release"));let _=bridge.wait();},
                    "bridge"=>{let _child=spawn(&base.join("bin/Playable.exe"),"game",&base);wait(&base.join("release"));},
                    "game"=>{let tmp=base.join("pid.tmp");fs::write(&tmp,std::process::id().to_string()).unwrap();let _=fs::rename(&tmp,base.join("pid"));wait(&base.join("done"));},
                    _=>panic!(),
                }
                return;
            }
            let nonce = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            let base = std::env::temp_dir().join(format!("adz-tree-{}-{nonce}", std::process::id()));
            fs::create_dir_all(base.join("bin")).unwrap();
            fs::create_dir_all(data_dir()).unwrap();
            for name in ["Start.exe","Bridge.exe","bin/Playable.exe"]{
                fs::copy(&file,base.join(name)).unwrap();
            }
            let mut g=GameEntry{name:"Tree test".into(),library_path:base.to_string_lossy().into_owned(),from_rhi:true,..Default::default()};
            g.resolve_launch(Some(base.join("Start.exe")));
            let mut tracker=Tracker::for_games(vec![g.clone()]);
            let mut child=spawn(&base.join("Start.exe"),"launcher",&base);
            wait(&base.join("pid"));
            let pid=fs::read_to_string(base.join("pid")).unwrap().parse::<u32>().unwrap();
            for _ in 0..10 {
                assert!(!tracker.observe(Some(pid)));
                if tracker.links.contains_key(&pid) { break; }
                thread::sleep(Duration::from_millis(20));
            }
            assert_eq!(tracker.links[&pid].depth,2);
            fs::write(base.join("release"),"").unwrap();
            assert!(child.wait().unwrap().success());
            let mut settled = false;
            for _ in 0..20 {
                if !tracker.observe(Some(pid)) {
                    thread::sleep(Duration::from_millis(25));
                    continue;
                }
                settled = true;
                break;
            }
            assert!(settled);
            let mut actual=[g.clone()];
            apply(&mut actual);
            let resolved=game_for_pid(&actual,pid).unwrap();
            assert!(resolved.tracked);
            assert!(same_path(&resolved.executable().unwrap(),&base.join("bin/Playable.exe")));
            let settings=AntiDeadzoneSettings{right_anti_dz:17.5,..Default::default()};
            write_config(&resolved.install_path,&settings);
            assert_eq!(resolved.settings(),settings);
            assert_ne!(profile_ini_path(&resolved.install_path),profile_ini_path(&g.install_path));
            fs::write(base.join("done"),"").unwrap();
            for _ in 0..100 {
                if birth(pid).is_none(){break}
                thread::sleep(Duration::from_millis(20));
            }
            LIVE.lock().unwrap().clear();
            let mut after_restart=[g.clone()];
            apply(&mut after_restart);
            assert_eq!(after_restart,actual);
            g.resolve_launch(Some(base.join("Bridge.exe")));
            apply(std::slice::from_mut(&mut g));
            assert!(!g.tracked);
            let mut cur_saved = saved();
            cur_saved.remove(&key(&g));
            if let Ok(bytes) = serde_json::to_vec_pretty(&cur_saved) {
                let _ = atomic_write(&cache(), &bytes);
            }
            fs::remove_dir_all(&base).unwrap();
        }
        #[test]
        fn helper_filter_and_selection_key() {
            assert!(!suitable(Path::new("CrashReporter.exe")));
            assert!(suitable(Path::new("Actual-Win64-Shipping.exe")));
            let mut g = GameEntry::default();
            let first = key(&g);
            g.launch_exe = Some("Another.exe".into());
            assert_ne!(first, key(&g));
        }
        #[test]
        fn manual_multi_exe_preserves_exact_choice() {
            let base = std::env::temp_dir().join(format!("adz-manual-{}", std::process::id()));
            let _ = fs::remove_dir_all(&base);
            fs::create_dir_all(base.join("game")).unwrap();
            let launcher = base.join("Launcher.exe");
            let alt = base.join("Config.exe");
            let nested = base.join("game").join("RealGame.exe");
            fs::write(&launcher, b"MZ").unwrap();
            fs::write(&alt, b"MZ").unwrap();
            fs::write(&nested, b"MZ").unwrap();
            let manual_db = base.join("games.json");
            let missing = base.join("missing.json");

            let entries = vec![GameEntry {
                name: "MultiExeTest".to_string(),
                install_path: base.to_string_lossy().into_owned(),
                source: "Manual".to_string(),
                from_rhi: false,
                launch_exe: Some(alt.clone()),
                ..Default::default()
            }];
            fs::write(&manual_db, serde_json::to_string(&entries).unwrap()).unwrap();
            let loaded = load_games_from(&missing, &missing, &missing, &manual_db);
            assert_eq!(loaded.len(), 1);
            assert!(!loaded[0].from_rhi);
            assert!(same_path(loaded[0].launch_exe.as_ref().unwrap(), &alt));
            assert!(same_path(loaded[0].runtime_exe.as_ref().unwrap(), &alt));

            let entries_nested = vec![GameEntry {
                name: "NestedExeTest".to_string(),
                install_path: base.join("game").to_string_lossy().into_owned(),
                source: "Manual".to_string(),
                from_rhi: false,
                launch_exe: Some(nested.clone()),
                ..Default::default()
            }];
            fs::write(&manual_db, serde_json::to_string(&entries_nested).unwrap()).unwrap();
            let loaded2 = load_games_from(&missing, &missing, &missing, &manual_db);
            assert_eq!(loaded2.len(), 1);
            assert_eq!(loaded2[0].name, "NestedExeTest");
            assert!(same_path(loaded2[0].runtime_exe.as_ref().unwrap(), &nested));
            assert_eq!(friendly_game_name_from_exe(&nested), base.file_name().unwrap().to_string_lossy());
            let _ = fs::remove_dir_all(&base);
        }
        #[test]
        fn detects_xinput_orig_chain_wrapper() {
            let base = std::env::temp_dir().join(format!("adz-orig-{}", std::process::id()));
            let _ = fs::remove_dir_all(&base);
            fs::create_dir_all(&base).unwrap();
            let vise_mock = base.join("xinput1_4.dll");
            let plain_mock = base.join("xinput1_3.dll");
            fs::write(&vise_mock, b"MZ...vise_xinput_proxy_marker...xinput1_4_orig.dll...").unwrap();
            fs::write(&plain_mock, b"MZ...regular_wrapper...").unwrap();
            assert_eq!(
                detect_orig_chain_alias(&vise_mock, "xinput1_4.dll"),
                Some("xinput1_4_orig.dll")
            );
            assert_eq!(detect_orig_chain_alias(&plain_mock, "xinput1_3.dll"), None);
            let _ = fs::remove_dir_all(&base);
        }

        #[test]
        fn detects_dinput8_orig_chain_wrapper() {
            let base = std::env::temp_dir().join(format!("adz-di8-orig-{}", std::process::id()));
            let _ = fs::remove_dir_all(&base);
            fs::create_dir_all(&base).unwrap();
            let mock = base.join("dinput8.dll");
            let plain = base.join("dinput8_plain.dll");
            fs::write(&mock, b"MZ...chain...dinput8_orig.dll...").unwrap();
            fs::write(&plain, b"MZ...regular_loader...").unwrap();
            assert_eq!(detect_orig_chain_alias(&mock, "dinput8.dll"), Some("dinput8_orig.dll"));
            assert_eq!(detect_orig_chain_alias(&plain, "dinput8.dll"), None);
            let _ = fs::remove_dir_all(&base);
        }

        fn write_synthetic_pe(path: &Path, imports: &[&str]) {
            // Minimal PE32+ image with 1 section (.rdata at RVA 0x1000, file offset 0x200).
            let mut img = vec![0u8; 0x1000];
            img[0] = b'M'; img[1] = b'Z';
            img[0x3C..0x40].copy_from_slice(&0x40u32.to_le_bytes());
            let pe = 0x40usize;
            img[pe..pe + 4].copy_from_slice(b"PE\0\0");
            img[pe + 4..pe + 6].copy_from_slice(&0x8664u16.to_le_bytes()); // x64
            img[pe + 6..pe + 8].copy_from_slice(&1u16.to_le_bytes()); // 1 section
            img[pe + 20..pe + 22].copy_from_slice(&0xF0u16.to_le_bytes()); // opt hdr size
            let opt = pe + 24;
            img[opt..opt + 2].copy_from_slice(&0x20Bu16.to_le_bytes()); // PE32+
            img[opt + 108..opt + 112].copy_from_slice(&16u32.to_le_bytes()); // num data dirs
            img[opt + 120..opt + 124].copy_from_slice(&0x1000u32.to_le_bytes()); // import RVA
            let sec = opt + 0xF0;
            img[sec..sec + 6].copy_from_slice(b".rdata");
            img[sec + 8..sec + 12].copy_from_slice(&0xE00u32.to_le_bytes()); // vsize
            img[sec + 12..sec + 16].copy_from_slice(&0x1000u32.to_le_bytes()); // va
            img[sec + 16..sec + 20].copy_from_slice(&0xE00u32.to_le_bytes()); // rsize
            img[sec + 20..sec + 24].copy_from_slice(&0x200u32.to_le_bytes()); // roff
            let mut desc_off = 0x200usize;
            let mut name_off = 0x200usize + (imports.len() + 1) * 20;
            for name in imports {
                let name_rva = 0x1000u32 + (name_off - 0x200) as u32;
                img[desc_off + 12..desc_off + 16].copy_from_slice(&name_rva.to_le_bytes());
                img[name_off..name_off + name.len()].copy_from_slice(name.as_bytes());
                img[name_off + name.len()] = 0;
                desc_off += 20;
                name_off += name.len() + 1;
            }
            fs::write(path, &img).unwrap();
        }

        #[test]
        fn detect_target_dll_names_picks_dinput8_and_ps_hid_correctly() {
            let base = std::env::temp_dir().join(format!("adz-detect-pe-{}", std::process::id()));
            let _ = fs::remove_dir_all(&base);
            let mk = |sub: &str, imports: &[&str]| {
                let d = base.join(sub);
                fs::create_dir_all(&d).unwrap();
                let exe = d.join("game.exe");
                write_synthetic_pe(&exe, imports);
                GameEntry {
                    name: sub.into(),
                    install_path: d.to_string_lossy().into_owned(),
                    runtime_exe: Some(exe),
                    ..Default::default()
                }
            };

            let g_xi = mk("xi", &["xinput1_4.dll"]);
            assert_eq!(detect_target_dll_names(&g_xi), vec!["xinput1_4.dll"]);

            let g_di = mk("di", &["dinput8.dll"]);
            assert_eq!(detect_target_dll_names(&g_di), vec!["dinput8.dll"]);

            let g_both = mk("both", &["xinput1_3.dll", "dinput8.dll"]);
            assert_eq!(detect_target_dll_names(&g_both), vec!["xinput1_3.dll"]);

            let g_ps = mk("ps", &["hid.dll", "version.dll"]);
            assert_eq!(
                detect_target_dll_names(&g_ps),
                vec!["xinput1_4.dll", "xinput1_3.dll", "xinput9_1_0.dll", "version.dll"]
            );

            let g_unity_stub = mk("unity_stub", &["kernel32.dll"]);
            write_synthetic_pe(
                &Path::new(&g_unity_stub.install_path).join("UnityPlayer.dll"),
                &["kernel32.dll"],
            );
            assert_eq!(
                detect_target_dll_names(&g_unity_stub),
                vec!["xinput1_4.dll", "xinput1_3.dll", "xinput9_1_0.dll", "version.dll"]
            );

            let g_unity_xi = mk("unity_xi", &["kernel32.dll"]);
            write_synthetic_pe(
                &Path::new(&g_unity_xi.install_path).join("UnityPlayer.dll"),
                &["xinput1_4.dll"],
            );
            assert_eq!(
                detect_target_dll_names(&g_unity_xi),
                vec!["xinput1_4.dll", "version.dll"]
            );

            let g_fallback = mk("fb", &["kernel32.dll"]);
            assert_eq!(
                detect_target_dll_names(&g_fallback),
                vec!["xinput1_4.dll", "xinput1_3.dll", "xinput9_1_0.dll"]
            );

            let _ = fs::remove_dir_all(&base);
        }
        #[test]
        fn auto_install_missing_never_loops_pending_on_missing_or_empty_dirs() {
            let base = std::env::temp_dir().join(format!("adz-pending-{}", std::process::id()));
            let _ = fs::remove_dir_all(&base);
            let empty_dir = base.join("UninstalledWithLeftovers");
            fs::create_dir_all(&empty_dir).unwrap();
            let missing_dir = base.join("DoesNotExistAtAll");
            let games = vec![
                GameEntry {
                    name: "MissingGame".into(),
                    install_path: missing_dir.to_string_lossy().into_owned(),
                    from_rhi: true,
                    ..Default::default()
                },
                GameEntry {
                    name: "EmptyFolderGame".into(),
                    install_path: empty_dir.to_string_lossy().into_owned(),
                    from_rhi: true,
                    ..Default::default()
                },
            ];
            let mut ac = HashMap::new();
            let (added, upgraded, pending) = auto_install_missing(&games, &mut ac);
            assert_eq!((added, upgraded, pending), (0, 0, 0));
            let _ = fs::remove_dir_all(&base);
        }

        #[test]
        fn read_config_rejects_nan_and_clamps_buffer_to_50_and_bom_library_parses() {
            let base = std::env::temp_dir().join(format!("adz-nan-bom-{}", std::process::id()));
            let _ = fs::remove_dir_all(&base);
            fs::create_dir_all(&base).unwrap();
            fs::write(
                base.join(CONFIG_FILE_NAME),
                "[AntiDeadzone]\nLeftAntiDeadzone=NaN\nLeftBuffer=80.0\nRightAntiDeadzone=inf\nRightBuffer=12.5\n",
            )
            .unwrap();
            let cfg = read_config(&base.to_string_lossy());
            assert_eq!(cfg.left_anti_dz, 0.0);
            assert_eq!(cfg.left_buffer, 50.0);
            assert_eq!(cfg.right_anti_dz, 0.0);
            assert_eq!(cfg.right_buffer, 12.5);

            // UTF-8 BOM in RHI game_library.json must parse cleanly
            let lib = base.join("game_library.json");
            let missing = base.join("missing.json");
            let bom_json = format!(
                "\u{feff}{{\"Games\":[{{\"Name\":\"BomGame\",\"InstallPath\":\"{}\"}}]}}",
                base.to_string_lossy().replace('\\', "\\\\")
            );
            fs::write(&lib, bom_json).unwrap();
            let loaded = load_games_from(&lib, &missing, &missing, &missing);
            assert_eq!(loaded.len(), 1);
            assert_eq!(loaded[0].name, "BomGame");
            let _ = fs::remove_dir_all(&base);
        }

        #[test]
        fn normalizes_forward_and_mixed_slashes_for_ubisoft() {
            let mixed = "C:/Fixtures/Game Launcher/games/Sample_Game\\bin";
            let back = r"C:\Fixtures\Game Launcher\games\Sample_Game\bin";
            assert_eq!(trim_end_slash(mixed), back);
            assert_eq!(fnv1a_32_lower_dir(mixed), fnv1a_32_lower_dir(back));
            let games = [GameEntry {
                name: "Sample_Game".into(),
                install_path: mixed.into(),
                ..Default::default()
            }];
            let exe = Path::new(r"C:\Fixtures\Game Launcher\games\Sample_Game\bin\Sample_Game.exe");
            assert_eq!(game_for_image(&games, exe).map(|g| g.name.as_str()), Some("Sample_Game"));
        }
        #[test]
        fn detects_superseded_wrapper_root_without_game_exe() {
            let root = std::env::temp_dir().join(format!("adz-superseded-{}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            let child = root.join("pc");
            fs::create_dir_all(&child).unwrap();
            fs::write(root.join("unins000.exe"), b"MZ").unwrap();
            fs::write(child.join("game.exe"), b"MZ").unwrap();
            let games = [
                GameEntry { name: "Root".into(), install_path: root.to_string_lossy().into(), ..Default::default() },
                GameEntry { name: "Child".into(), install_path: child.to_string_lossy().into(), ..Default::default() },
            ];
            assert!(is_superseded_root(&games, &root.to_string_lossy()));
            assert!(!is_superseded_root(&games, &child.to_string_lossy()));
            fs::write(root.join("realgame.exe"), b"MZ").unwrap();
            assert!(!is_superseded_root(&games, &root.to_string_lossy()));
            let _ = fs::remove_dir_all(&root);
        }

        #[test]
        fn resolve_rhi_library_from_picked_handles_exe_and_json() {
            let base = std::env::temp_dir().join(format!("adz-rhi-pick-{}", std::process::id()));
            let _ = fs::remove_dir_all(&base);
            let portable_dir = base.join("portable");
            let direct_dir = base.join("direct");
            let std_dir = base.join("standard");
            let empty_dir = base.join("empty");
            fs::create_dir_all(portable_dir.join("Data")).unwrap();
            fs::create_dir_all(&direct_dir).unwrap();
            fs::create_dir_all(&std_dir).unwrap();
            fs::create_dir_all(&empty_dir).unwrap();

            let p_exe = portable_dir.join("RHI.exe");
            let p_lib = portable_dir.join("Data").join("game_library.json");
            let d_exe = direct_dir.join("RHI.exe");
            let d_lib = direct_dir.join("game_library.json");
            let s_lib = std_dir.join("game_library.json");
            let e_exe = empty_dir.join("RHI.exe");
            let missing_std = base.join("no_std").join("game_library.json");

            fs::write(&p_exe, b"MZ").unwrap();
            fs::write(&p_lib, b"{}").unwrap();
            fs::write(&d_exe, b"MZ").unwrap();
            fs::write(&d_lib, b"{}").unwrap();
            fs::write(&s_lib, b"{}").unwrap();
            fs::write(&e_exe, b"MZ").unwrap();

            assert_eq!(
                resolve_rhi_library_from_picked_with_standard(&p_exe, &s_lib).unwrap(),
                p_lib
            );
            assert_eq!(
                resolve_rhi_library_from_picked_with_standard(&d_exe, &s_lib).unwrap(),
                d_lib
            );
            assert_eq!(
                resolve_rhi_library_from_picked_with_standard(&e_exe, &s_lib).unwrap(),
                s_lib
            );
            assert_eq!(
                resolve_rhi_library_from_picked_with_standard(&p_lib, &missing_std).unwrap(),
                p_lib
            );
            assert!(resolve_rhi_library_from_picked_with_standard(&e_exe, &missing_std).is_err());

            let _ = fs::remove_dir_all(&base);
        }
    }

    #[test]
    fn uninstall_inner_preserves_legacy_ini_when_requested() {
        let dir = std::env::temp_dir().join(format!("adz-keep-ini-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let ini = dir.join(CONFIG_FILE_NAME);
        fs::write(&ini, b"[AntiDeadzone]\r\nLeftAntiDeadzone=15.0\r\n").unwrap();

        assert!(uninstall_inner(&dir.to_string_lossy(), false));
        assert!(ini.is_file(), "legacy ini must be kept when remove_local_ini=false");

        assert!(uninstall_inner(&dir.to_string_lossy(), true));
        assert!(!ini.is_file(), "legacy ini must be removed when remove_local_ini=true");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn config_gen_is_monotonic_and_atomic_write_succeeds() {
        let mut slot = 0i32;
        unsafe {
            bump_gen_at(&mut slot as *mut i32);
            assert_eq!(slot, 1);
            bump_gen_at(&mut slot as *mut i32);
            assert_eq!(slot, 2);
            slot = i32::MAX - 1;
            bump_gen_at(&mut slot as *mut i32);
            assert_eq!(slot, 1);
        }
        let f1 = InputBlockFlag::new();
        if !f1.view.is_null() && f1.has_config_gen {
            let g1 = unsafe { std::ptr::read_volatile(f1.view.add(1)) };
            assert!(g1 >= 1);
            f1.bump_config_gen();
            let g2 = unsafe { std::ptr::read_volatile(f1.view.add(1)) };
            assert_eq!(g2, g1 + 1);
            let f2 = InputBlockFlag::new();
            if !f2.view.is_null() && f2.has_config_gen {
                let g3 = unsafe { std::ptr::read_volatile(f2.view.add(1)) };
                assert!(g3 > g2);
            }
            drop(f2);
        }
        drop(f1);
        let target = std::env::temp_dir().join(format!("adz-atomic-{}.txt", std::process::id()));
        atomic_write(&target, b"hello").unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"hello");
        atomic_write(&target, b"world").unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"world");
        let _ = fs::remove_file(&target);
    }

    #[test]
    fn live_preview_seqlock_offsets_shapes_wrap_and_clear() {
        let mut buf = [0i32; 10];
        let hash = fnv1a_32_lower_dir(r"C:\Games\TestGame\");
        assert_ne!(hash, 0);

        let s_cross = AntiDeadzoneSettings {
            enabled: true,
            shape: "cross".into(),
            left_anti_dz: 12.5,
            left_buffer: 3.5,
            right_anti_dz: 22.0,
            right_buffer: 4.5,
        };
        unsafe {
            write_live_preview_at(buf.as_mut_ptr(), hash, &s_cross);
        }
        assert_eq!(buf[2], 2);
        assert_eq!(buf[3] as u32, hash);
        assert_eq!(buf[4], 1);
        assert_eq!(buf[5], 0); // cross
        assert_eq!(f32::from_bits(buf[6] as u32), 12.5);
        assert_eq!(f32::from_bits(buf[7] as u32), 3.5);
        assert_eq!(f32::from_bits(buf[8] as u32), 22.0);
        assert_eq!(f32::from_bits(buf[9] as u32), 4.5);

        // Circle + buffer zeroing when anti-deadzone < 0.05
        let s_circle = AntiDeadzoneSettings {
            enabled: false,
            shape: "circle".into(),
            left_anti_dz: 0.0,
            left_buffer: 12.0,
            right_anti_dz: 0.04,
            right_buffer: 9.0,
        };
        unsafe {
            write_live_preview_at(buf.as_mut_ptr(), hash, &s_circle);
        }
        assert_eq!(buf[2], 4);
        assert_eq!(buf[4], 0);
        assert_eq!(buf[5], 1); // circle
        assert_eq!(f32::from_bits(buf[6] as u32), 0.0);
        assert_eq!(f32::from_bits(buf[7] as u32), 0.0);
        assert!((f32::from_bits(buf[8] as u32) - 0.04).abs() < 1e-6);
        assert_eq!(f32::from_bits(buf[9] as u32), 0.0);

        // Square + clamping + wrap across i32::MAX (never wraps to 0)
        buf[2] = i32::MAX;
        let s_sq = AntiDeadzoneSettings {
            enabled: true,
            shape: "square".into(),
            left_anti_dz: 150.0,
            left_buffer: 80.0,
            right_anti_dz: -5.0,
            right_buffer: f64::NAN,
        };
        unsafe {
            write_live_preview_at(buf.as_mut_ptr(), hash, &s_sq);
        }
        assert_ne!(buf[2], 0);
        assert_eq!(buf[2] & 1, 0);
        assert_eq!(buf[5], 2); // square
        assert_eq!(f32::from_bits(buf[6] as u32), 100.0);
        assert_eq!(f32::from_bits(buf[7] as u32), 50.0);
        assert_eq!(f32::from_bits(buf[8] as u32), 0.0);
        assert_eq!(f32::from_bits(buf[9] as u32), 0.0);

        // Wrap from -2 -> -1 (odd) -> 0 -> coerced to 2
        buf[2] = -2;
        unsafe {
            write_live_preview_at(buf.as_mut_ptr(), hash, &s_sq);
        }
        assert_eq!(buf[2], 2);

        // Clear sets dir_hash to 0 and advances seq; second clear is an idempotent no-op
        unsafe {
            clear_live_preview_at(buf.as_mut_ptr());
        }
        assert_eq!(buf[3], 0);
        assert_eq!(buf[2], 4);
        unsafe {
            clear_live_preview_at(buf.as_mut_ptr());
        }
        assert_eq!(buf[3], 0);
        assert_eq!(buf[2], 4);
    }

    #[test]
    fn has_executable_hides_empty_and_utility_only_folders_across_launchers() {
        let base = std::env::temp_dir().join(format!("adz-has-exe-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);

        // 1. Missing directory
        let missing = GameEntry {
            name: "Missing".into(),
            install_path: base.join("missing").to_string_lossy().into(),
            ..Default::default()
        };
        assert!(!missing.has_executable());

        // 2. Empty directory (GOG leftover)
        let empty_dir = base.join("empty");
        fs::create_dir_all(&empty_dir).unwrap();
        let empty = GameEntry {
            name: "Empty".into(),
            install_path: empty_dir.to_string_lossy().into(),
            ..Default::default()
        };
        assert!(!empty.has_executable());

        // 3. Orphaned proxy DLL + config without any exe (Amazon/Steam leftover)
        let orphan_dir = base.join("orphan");
        fs::create_dir_all(&orphan_dir).unwrap();
        fs::write(orphan_dir.join("xinput1_3.dll"), b"MZ").unwrap();
        fs::write(orphan_dir.join("ReShade.ini"), b"").unwrap();
        let orphan = GameEntry {
            name: "Orphan".into(),
            install_path: orphan_dir.to_string_lossy().into(),
            ..Default::default()
        };
        assert!(!orphan.has_executable());

        // 4. Utility-only executables (uninstaller, crash handler, crashpad)
        let util_dir = base.join("util_only");
        fs::create_dir_all(&util_dir).unwrap();
        fs::write(util_dir.join("unins000.exe"), b"MZ").unwrap();
        fs::write(util_dir.join("UnityCrashHandler64.exe"), b"MZ").unwrap();
        fs::write(util_dir.join("crashpad_handler.exe"), b"MZ").unwrap();
        let util_only = GameEntry {
            name: "UtilOnly".into(),
            install_path: util_dir.to_string_lossy().into(),
            ..Default::default()
        };
        assert!(!util_only.has_executable());
        assert!(find_main_exe(&util_dir.to_string_lossy()).is_none());

        // 5. Launcher-only folder stays valid via fallback
        let launcher_dir = base.join("launcher_only");
        fs::create_dir_all(&launcher_dir).unwrap();
        let launcher_exe = launcher_dir.join("MyGameLauncher.exe");
        fs::write(&launcher_exe, b"MZ").unwrap();
        let launcher_only = GameEntry {
            name: "LauncherOnly".into(),
            install_path: launcher_dir.to_string_lossy().into(),
            ..Default::default()
        };
        assert!(launcher_only.has_executable());
        assert_eq!(find_main_exe(&launcher_dir.to_string_lossy()).unwrap(), launcher_exe);

        // 6. Real game exe alongside utilities
        let real_dir = base.join("real");
        fs::create_dir_all(&real_dir).unwrap();
        let real_exe = real_dir.join("game.exe");
        fs::write(real_dir.join("unins000.exe"), vec![0u8; 64]).unwrap();
        fs::write(real_dir.join("UnityCrashHandler64.exe"), vec![0u8; 64]).unwrap();
        fs::write(&real_exe, vec![0u8; 16]).unwrap();
        let real = GameEntry {
            name: "Real".into(),
            install_path: real_dir.to_string_lossy().into(),
            ..Default::default()
        };
        assert!(real.has_executable());
        assert_eq!(find_main_exe(&real_dir.to_string_lossy()).unwrap(), real_exe);

        // 7. runtime_exe missing vs present
        let rt_missing = GameEntry {
            name: "RtMissing".into(),
            install_path: real_dir.to_string_lossy().into(),
            runtime_exe: Some(real_dir.join("deleted.exe")),
            ..Default::default()
        };
        assert!(!rt_missing.has_executable());
        let rt_present = GameEntry {
            name: "RtPresent".into(),
            install_path: real_dir.to_string_lossy().into(),
            runtime_exe: Some(real_exe),
            ..Default::default()
        };
        assert!(rt_present.has_executable());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn hidden_games_hide_unhide_and_restore_roundtrip() {
        let mut s = AppSettings::default();
        let json_empty = serde_json::to_string(&s).unwrap();
        assert!(!json_empty.contains("hidden_games"));

        let g1 = GameEntry {
            name: "Alpha".to_string(),
            install_path: r"D:\Games\Alpha\".to_string(),
            library_path: r"D:\Games\Alpha".to_string(),
            from_rhi: true,
            ..Default::default()
        };
        let g2 = GameEntry {
            name: "Beta".to_string(),
            install_path: r"E:\Games\Beta\bin".to_string(),
            library_path: r"E:\Games\Beta".to_string(),
            from_rhi: true,
            ..Default::default()
        };

        assert!(hide_key_in_settings(&mut s, &g1.exclusion_key(), true));
        assert!(!hide_key_in_settings(&mut s, r"d:/games/alpha", true));
        assert!(hide_key_in_settings(&mut s, &g2.exclusion_key(), false));
        assert_eq!(s.hidden_games.len(), 2);
        assert_eq!(s.hidden_was_installed.len(), 1);

        let set = normalize_hidden_set(&s.hidden_games);
        assert!(is_game_hidden(&set, &g1));
        assert!(is_game_hidden(&set, &g2));

        let g3 = GameEntry {
            name: "Gamma".to_string(),
            install_path: r"F:\Games\Gamma".to_string(),
            from_rhi: true,
            ..Default::default()
        };
        assert!(!is_game_hidden(&set, &g3));

        // Serde round-trip keeps normalized entries and installed state
        let encoded = serde_json::to_string(&s).unwrap();
        let decoded: AppSettings = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, s);

        // Unhide returns was_installed=true for g1 and clears its entry
        assert_eq!(unhide_keys_in_settings(&mut s, &game_hidden_keys(&g1)), (true, true));
        assert_eq!(unhide_keys_in_settings(&mut s, &game_hidden_keys(&g1)), (false, false));
        let set_after = normalize_hidden_set(&s.hidden_games);
        assert!(!is_game_hidden(&set_after, &g1));
        assert!(is_game_hidden(&set_after, &g2));
        assert!(s.hidden_was_installed.is_empty());

        // Re-hide g1 uninstalled and g3 installed, verify Restore all returns exact set
        assert!(hide_key_in_settings(&mut s, &g1.exclusion_key(), false));
        assert!(hide_key_in_settings(&mut s, &g3.exclusion_key(), true));
        let (cnt, was_inst) = restore_all_in_settings(&mut s);
        assert_eq!(cnt, 3);
        assert!(is_game_hidden(&was_inst, &g3));
        assert!(!is_game_hidden(&was_inst, &g1));
        assert!(!is_game_hidden(&was_inst, &g2));
        assert!(s.hidden_games.is_empty());
        assert!(s.hidden_was_installed.is_empty());
        assert_eq!(restore_all_in_settings(&mut s).0, 0);
    }

    #[test]
    fn delete_profile_on_remove_defaults_false_and_roundtrips() {
        let s = AppSettings::default();
        assert!(!s.delete_profile_on_remove.unwrap_or(false));
        assert!(!s.keep_profile_on_remove.unwrap_or(false));
        let empty = serde_json::to_string(&s).unwrap();
        assert!(!empty.contains("delete_profile_on_remove"));
        assert!(!empty.contains("keep_profile_on_remove"));

        let s_del = AppSettings {
            delete_profile_on_remove: Some(true),
            ..Default::default()
        };
        let enc = serde_json::to_string(&s_del).unwrap();
        assert!(enc.contains("delete_profile_on_remove"));
        assert!(!enc.contains("keep_profile_on_remove"));
        let dec: AppSettings = serde_json::from_str(&enc).unwrap();
        assert_eq!(dec.delete_profile_on_remove, Some(true));
        assert_eq!(dec.keep_profile_on_remove, None);

        let s_keep = AppSettings {
            keep_profile_on_remove: Some(true),
            ..Default::default()
        };
        let enc_k = serde_json::to_string(&s_keep).unwrap();
        assert!(enc_k.contains("keep_profile_on_remove"));
        assert!(!enc_k.contains("delete_profile_on_remove"));
        let dec_k: AppSettings = serde_json::from_str(&enc_k).unwrap();
        assert_eq!(dec_k.keep_profile_on_remove, Some(true));
        assert_eq!(dec_k.delete_profile_on_remove, None);
    }

    #[test]
    fn saved_profile_detect_and_delete_in_temp_dir() {
        let dir = std::env::temp_dir().join(format!("adz-prof-del-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let g = GameEntry {
            name: "TempProfileGame".into(),
            install_path: dir.to_string_lossy().into(),
            ..Default::default()
        };
        assert!(!has_saved_profile(&g));
        let legacy = dir.join(CONFIG_FILE_NAME);
        fs::write(&legacy, b"[AntiDeadzone]\r\n").unwrap();
        assert!(has_saved_profile(&g));
        delete_saved_profile(&g);
        assert!(!legacy.exists());
        assert!(!has_saved_profile(&g));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn looks_like_game_exe_detects_game_signals() {
        let root = std::env::temp_dir().join(format!("adz-game-chk-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let util_dir = root.join("PlainUtil");
        let unity_dir = root.join("UnityGame");
        let steam_dir = root.join("steamapps").join("common").join("CoolGame");
        fs::create_dir_all(&util_dir).unwrap();
        fs::create_dir_all(&unity_dir).unwrap();
        fs::create_dir_all(&steam_dir).unwrap();

        let util_exe = util_dir.join("tool.exe");
        let unity_exe = unity_dir.join("game.exe");
        let steam_exe = steam_dir.join("cool.exe");
        fs::write(&util_exe, b"MZplain").unwrap();
        fs::write(&unity_exe, b"MZunity").unwrap();
        fs::write(unity_dir.join("UnityPlayer.dll"), b"MZ").unwrap();
        fs::write(&steam_exe, b"MZsteam").unwrap();

        assert!(!looks_like_game_exe(&util_exe));
        assert!(looks_like_game_exe(&unity_exe));
        assert!(looks_like_game_exe(&steam_exe));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn load_profile_flags_for_detects_legacy_and_missing_dirs() {
        let root = std::env::temp_dir().join(format!("adz-prof-flags-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let g_exists = root.join("ExistsWithLegacyIni");
        let g_missing = root.join("MissingNoProfile");
        fs::create_dir_all(&g_exists).unwrap();
        fs::write(g_exists.join(CONFIG_FILE_NAME), b"[AntiDeadzone]\r\n").unwrap();

        let games = vec![
            GameEntry {
                name: "Exists".into(),
                install_path: g_exists.to_string_lossy().into(),
                ..Default::default()
            },
            GameEntry {
                name: "Missing".into(),
                install_path: g_missing.to_string_lossy().into(),
                ..Default::default()
            },
        ];
        let flags = load_profile_flags_for(&games, &[true, false]);
        assert_eq!(flags, vec![true, false]);

        let _ = fs::remove_dir_all(&root);
    }
}
