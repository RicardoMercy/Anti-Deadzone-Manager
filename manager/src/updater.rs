//! Zero-bloat auto-updater & fast in-app LZMS self-updater.
//!
//! Uses only built-in Windows DLLs (`winhttp.dll` for HTTPS, `bcrypt.dll` for streaming SHA-256,
//! `cabinet.dll` for LZMS decompression) — zero extra crates, zero background polling threads,
//! and zero impact on 1% / 0.1% game lows (silent checks run at THREAD_PRIORITY_IDLE only when
//! opening the Manager window, at most once every 12 hours).

use crate::core::{to_wide, APP_VERSION};
use serde::Deserialize;
use std::ffi::c_void;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{mpsc, Arc};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW;

pub const GITHUB_FEED: &str =
    "https://github.com/RicardoMercy/Anti-Deadzone-Manager/releases/latest/download/update.json";
const UPDATE_MAGIC: &[u8; 4] = b"ADZU";
const UPDATE_HEADER_LEN_V1: usize = 28; // 4 magic + 4 version + 5 * 4 uncompressed lengths
const UPDATE_HEADER_LEN_V2: usize = 44; // 4 magic + 4 version + 9 * 4 uncompressed lengths
const AUTO_CHECK_COOLDOWN_SECS: u64 = 12 * 60 * 60;
const MAX_FEED_BYTES: usize = 32 * 1024;
const MAX_BUNDLE_BYTES: u64 = 64 * 1024 * 1024;
const COMPRESS_ALGORITHM_LZMS: u32 = 5;

const WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY: u32 = 4;
const WINHTTP_FLAG_SECURE: u32 = 0x0080_0000;
const WINHTTP_FLAG_REFRESH: u32 = 0x0000_0100;
const WINHTTP_QUERY_STATUS_CODE: u32 = 19;
const WINHTTP_QUERY_FLAG_NUMBER: u32 = 0x2000_0000;
const WINHTTP_OPTION_REDIRECT_POLICY: u32 = 88;
const WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP: u32 = 1;
const THREAD_PRIORITY_IDLE: i32 = -15;

#[repr(C)]
struct UrlComponents {
    dw_struct_size: u32,
    lpsz_scheme: *mut u16,
    dw_scheme_length: u32,
    n_scheme: i32,
    lpsz_host_name: *mut u16,
    dw_host_name_length: u32,
    n_port: u16,
    lpsz_user_name: *mut u16,
    dw_user_name_length: u32,
    lpsz_password: *mut u16,
    dw_password_length: u32,
    lpsz_url_path: *mut u16,
    dw_url_path_length: u32,
    lpsz_extra_info: *mut u16,
    dw_extra_info_length: u32,
}

#[link(name = "winhttp")]
extern "system" {
    fn WinHttpOpen(
        psz_agent_w: *const u16,
        dw_access_type: u32,
        psz_proxy_w: *const u16,
        psz_proxy_bypass_w: *const u16,
        dw_flags: u32,
    ) -> *mut c_void;
    fn WinHttpSetTimeouts(
        h_internet: *mut c_void,
        n_resolve_timeout: i32,
        n_connect_timeout: i32,
        n_send_timeout: i32,
        n_receive_timeout: i32,
    ) -> i32;
    fn WinHttpCrackUrl(
        pwsz_url: *const u16,
        dw_url_length: u32,
        dw_flags: u32,
        lp_url_components: *mut UrlComponents,
    ) -> i32;
    fn WinHttpConnect(
        h_session: *mut c_void,
        pswz_server_name: *const u16,
        n_server_port: u16,
        dw_reserved: u32,
    ) -> *mut c_void;
    fn WinHttpOpenRequest(
        h_connect: *mut c_void,
        pwsz_verb: *const u16,
        pwsz_object_name: *const u16,
        pwsz_version: *const u16,
        pwsz_referrer: *const u16,
        ppwsz_accept_types: *const *const u16,
        dw_flags: u32,
    ) -> *mut c_void;
    fn WinHttpSetOption(
        h_internet: *mut c_void,
        dw_option: u32,
        lp_buffer: *const c_void,
        dw_buffer_length: u32,
    ) -> i32;
    fn WinHttpSendRequest(
        h_request: *mut c_void,
        lpsz_headers: *const u16,
        dw_headers_length: u32,
        lp_optional: *const c_void,
        dw_optional_length: u32,
        dw_total_length: u32,
        dw_context: usize,
    ) -> i32;
    fn WinHttpReceiveResponse(h_request: *mut c_void, lp_reserved: *mut c_void) -> i32;
    fn WinHttpQueryHeaders(
        h_request: *mut c_void,
        dw_info_level: u32,
        pwsz_name: *const u16,
        lp_buffer: *mut c_void,
        lpdw_buffer_length: *mut u32,
        lpdw_index: *mut u32,
    ) -> i32;
    fn WinHttpReadData(
        h_request: *mut c_void,
        lp_buffer: *mut c_void,
        dw_number_of_bytes_to_read: u32,
        lpdw_number_of_bytes_read: *mut u32,
    ) -> i32;
    fn WinHttpCloseHandle(h_internet: *mut c_void) -> i32;
}

#[link(name = "bcrypt")]
extern "system" {
    fn BCryptOpenAlgorithmProvider(
        ph_algorithm: *mut *mut c_void,
        psz_alg_id: *const u16,
        psz_implementation: *const u16,
        dw_flags: u32,
    ) -> i32;
    fn BCryptCloseAlgorithmProvider(h_algorithm: *mut c_void, dw_flags: u32) -> i32;
    fn BCryptCreateHash(
        h_algorithm: *mut c_void,
        ph_hash: *mut *mut c_void,
        pb_hash_object: *mut u8,
        cb_hash_object: u32,
        pb_secret: *const u8,
        cb_secret: u32,
        dw_flags: u32,
    ) -> i32;
    fn BCryptHashData(
        h_hash: *mut c_void,
        pb_input: *const u8,
        cb_input: u32,
        dw_flags: u32,
    ) -> i32;
    fn BCryptFinishHash(
        h_hash: *mut c_void,
        pb_output: *mut u8,
        cb_output: u32,
        dw_flags: u32,
    ) -> i32;
    fn BCryptDestroyHash(h_hash: *mut c_void) -> i32;
}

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

#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentThread() -> isize;
    fn SetThreadPriority(h_thread: isize, n_priority: i32) -> i32;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub version: String,
    pub update_url: String,
    pub sha256: String,
    pub bytes: u64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawManifest {
    schema_version: u32,
    version: String,
    update_url: String,
    sha256: String,
    bytes: u64,
    #[serde(default)]
    update_v2_url: Option<String>,
    #[serde(default)]
    sha256_v2: Option<String>,
    #[serde(default)]
    bytes_v2: Option<u64>,
}

pub fn parse_version(v: &str) -> Option<[u32; 4]> {
    let clean = v.trim().trim_start_matches(['v', 'V']);
    if clean.is_empty() || clean.len() > 32 {
        return None;
    }
    let mut parts = [0u32; 4];
    let mut count = 0usize;
    for seg in clean.split('.') {
        if count >= 4 || seg.is_empty() || !seg.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        parts[count] = seg.parse::<u32>().ok()?;
        count += 1;
    }
    (count >= 2).then_some(parts)
}

pub fn is_newer(remote: &str, current: &str) -> bool {
    match (parse_version(remote), parse_version(current)) {
        (Some(r), Some(c)) => r > c,
        _ => false,
    }
}

pub fn auto_check_due(last_unix: u64, now_unix: u64) -> bool {
    last_unix == 0 || now_unix.saturating_sub(last_unix) >= AUTO_CHECK_COOLDOWN_SECS
}

fn validate_https_url(url: &str) -> Result<(), String> {
    if url.len() > 2048 || url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("Invalid update URL.".to_string());
    }
    let Some(rest) = url.strip_prefix("https://") else {
        return Err("Update URL must use HTTPS.".to_string());
    };
    let authority = rest.split('/').next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') || url.contains('#') {
        return Err("Invalid update URL host.".to_string());
    }
    Ok(())
}

pub fn parse_manifest(bytes: &[u8]) -> Result<ReleaseInfo, String> {
    if bytes.is_empty() || bytes.len() > MAX_FEED_BYTES {
        return Err("Invalid update feed size.".to_string());
    }
    let text = std::str::from_utf8(bytes)
        .map_err(|_| "Update feed is not valid UTF-8.".to_string())?
        .trim_start_matches('\u{feff}');
    let raw: RawManifest =
        serde_json::from_str(text).map_err(|_| "Malformed update metadata.".to_string())?;
    if raw.schema_version != 1 {
        return Err("Unsupported update schema version.".to_string());
    }
    if parse_version(&raw.version).is_none() {
        return Err("Invalid release version.".to_string());
    }
    let (sel_url, sel_sha, sel_bytes) = match (raw.update_v2_url, raw.sha256_v2, raw.bytes_v2) {
        (Some(u), Some(s), Some(b)) => (u, s, b),
        _ => (raw.update_url, raw.sha256, raw.bytes),
    };
    validate_https_url(&sel_url)?;
    let sha = sel_sha.trim().to_ascii_lowercase();
    if sha.len() != 64 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("Invalid release SHA-256 hash.".to_string());
    }
    if !(1024..=MAX_BUNDLE_BYTES).contains(&sel_bytes) {
        return Err("Invalid update bundle size.".to_string());
    }
    Ok(ReleaseInfo {
        version: raw.version.trim().trim_start_matches(['v', 'V']).to_string(),
        update_url: sel_url,
        sha256: sha,
        bytes: sel_bytes,
    })
}

struct WinHttpHandle(*mut c_void);
impl Drop for WinHttpHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                WinHttpCloseHandle(self.0);
            }
        }
    }
}

struct Sha256Hasher {
    alg: *mut c_void,
    hash: *mut c_void,
}

impl Sha256Hasher {
    fn new() -> Result<Self, String> {
        unsafe {
            let alg_w = to_wide("SHA256");
            let mut alg = std::ptr::null_mut();
            if BCryptOpenAlgorithmProvider(&mut alg, alg_w.as_ptr(), std::ptr::null(), 0) != 0
                || alg.is_null()
            {
                return Err("Failed to initialize SHA-256.".to_string());
            }
            let mut hash = std::ptr::null_mut();
            if BCryptCreateHash(
                alg,
                &mut hash,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
                0,
                0,
            ) != 0
                || hash.is_null()
            {
                BCryptCloseAlgorithmProvider(alg, 0);
                return Err("Failed to create SHA-256 hash.".to_string());
            }
            Ok(Self { alg, hash })
        }
    }

    fn update(&mut self, data: &[u8]) -> Result<(), String> {
        if data.is_empty() {
            return Ok(());
        }
        unsafe {
            if BCryptHashData(self.hash, data.as_ptr(), data.len() as u32, 0) != 0 {
                return Err("SHA-256 hash update failed.".to_string());
            }
        }
        Ok(())
    }

    fn finish_hex(self) -> Result<String, String> {
        let mut digest = [0u8; 32];
        unsafe {
            if BCryptFinishHash(self.hash, digest.as_mut_ptr(), 32, 0) != 0 {
                return Err("SHA-256 finalize failed.".to_string());
            }
        }
        let mut out = String::with_capacity(64);
        for b in digest {
            use std::fmt::Write;
            let _ = write!(&mut out, "{:02x}", b);
        }
        Ok(out)
    }
}

impl Drop for Sha256Hasher {
    fn drop(&mut self) {
        unsafe {
            if !self.hash.is_null() {
                BCryptDestroyHash(self.hash);
            }
            if !self.alg.is_null() {
                BCryptCloseAlgorithmProvider(self.alg, 0);
            }
        }
    }
}

fn http_get_stream<F>(
    url: &str,
    max_bytes: u64,
    cancel: &AtomicBool,
    silent: bool,
    mut on_chunk: F,
) -> Result<u64, String>
where
    F: FnMut(&[u8]) -> Result<(), String>,
{
    validate_https_url(url)?;
    let url_w = to_wide(url);
    let mut host_buf = [0u16; 256];
    let mut path_buf = [0u16; 2048];
    let mut extra_buf = [0u16; 512];
    let mut uc: UrlComponents = unsafe { std::mem::zeroed() };
    uc.dw_struct_size = std::mem::size_of::<UrlComponents>() as u32;
    uc.lpsz_host_name = host_buf.as_mut_ptr();
    uc.dw_host_name_length = host_buf.len() as u32;
    uc.lpsz_url_path = path_buf.as_mut_ptr();
    uc.dw_url_path_length = path_buf.len() as u32;
    uc.lpsz_extra_info = extra_buf.as_mut_ptr();
    uc.dw_extra_info_length = extra_buf.len() as u32;

    if unsafe { WinHttpCrackUrl(url_w.as_ptr(), (url_w.len() - 1) as u32, 0, &mut uc) } == 0 {
        return Err("Failed to parse update URL.".to_string());
    }
    let host_len = uc.dw_host_name_length as usize;
    let path_len = uc.dw_url_path_length as usize;
    let extra_len = uc.dw_extra_info_length as usize;
    if host_len == 0 || host_len >= host_buf.len() {
        return Err("Invalid update host.".to_string());
    }
    host_buf[host_len] = 0;

    let mut obj = Vec::with_capacity(path_len + extra_len + 2);
    if path_len == 0 {
        obj.push(b'/' as u16);
    } else {
        obj.extend_from_slice(&path_buf[..path_len]);
    }
    if extra_len > 0 {
        obj.extend_from_slice(&extra_buf[..extra_len]);
    }
    obj.push(0);

    let agent_w = to_wide(&format!("AntiDeadzoneManager/{}", APP_VERSION));
    let session = WinHttpHandle(unsafe {
        WinHttpOpen(
            agent_w.as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            std::ptr::null(),
            std::ptr::null(),
            0,
        )
    });
    if session.0.is_null() {
        return Err("Could not open HTTP session.".to_string());
    }
    unsafe {
        if silent {
            WinHttpSetTimeouts(session.0, 5_000, 5_000, 5_000, 10_000);
        } else {
            WinHttpSetTimeouts(session.0, 10_000, 10_000, 15_000, 30_000);
        }
    }
    let port = if uc.n_port == 0 { 443 } else { uc.n_port };
    let connect = WinHttpHandle(unsafe { WinHttpConnect(session.0, host_buf.as_ptr(), port, 0) });
    if connect.0.is_null() {
        return Err("Could not connect to update server.".to_string());
    }
    let get_w = to_wide("GET");
    let req = WinHttpHandle(unsafe {
        WinHttpOpenRequest(
            connect.0,
            get_w.as_ptr(),
            obj.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE | WINHTTP_FLAG_REFRESH,
        )
    });
    if req.0.is_null() {
        return Err("Could not create update request.".to_string());
    }
    let redir_policy = WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP;
    unsafe {
        WinHttpSetOption(
            req.0,
            WINHTTP_OPTION_REDIRECT_POLICY,
            &redir_policy as *const u32 as *const c_void,
            4,
        );
    }
    if cancel.load(Ordering::Acquire) {
        return Err("Update cancelled.".to_string());
    }
    let headers_w = to_wide("Cache-Control: no-cache\r\nPragma: no-cache\r\n");
    if unsafe {
        WinHttpSendRequest(
            req.0,
            headers_w.as_ptr(),
            (headers_w.len() - 1) as u32,
            std::ptr::null(),
            0,
            0,
            0,
        )
    } == 0
        || unsafe { WinHttpReceiveResponse(req.0, std::ptr::null_mut()) } == 0
    {
        return Err("Could not reach GitHub for updates.".to_string());
    }
    let mut status: u32 = 0;
    let mut status_sz: u32 = 4;
    if unsafe {
        WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            std::ptr::null(),
            &mut status as *mut u32 as *mut c_void,
            &mut status_sz,
            std::ptr::null_mut(),
        )
    } == 0
        || status != 200
    {
        return Err(format!("Update server returned HTTP {status}."));
    }

    let mut buf = [0u8; 32768];
    let mut total: u64 = 0;
    loop {
        if cancel.load(Ordering::Acquire) {
            return Err("Update cancelled.".to_string());
        }
        let mut read: u32 = 0;
        if unsafe { WinHttpReadData(req.0, buf.as_mut_ptr() as *mut c_void, buf.len() as u32, &mut read) } == 0 {
            return Err("Download interrupted.".to_string());
        }
        if read == 0 {
            break;
        }
        total = total.saturating_add(read as u64);
        if total > max_bytes {
            return Err("Update download exceeded expected size.".to_string());
        }
        on_chunk(&buf[..read as usize])?;
    }
    Ok(total)
}

pub fn http_get_bytes_idle(url: &str, max_bytes: u64) -> Result<Vec<u8>, String> {
    unsafe {
        SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_IDLE);
    }
    let never_cancel = AtomicBool::new(false);
    let mut out = Vec::new();
    http_get_stream(url, max_bytes, &never_cancel, true, |chunk| {
        out.extend_from_slice(chunk);
        Ok(())
    })?;
    Ok(out)
}

const BUNDLE_REL_PATHS_V1: [&str; 5] = [
    "Anti-Deadzone Manager.exe",
    r"dlls\AntiDeadzone.x64.dll",
    r"dlls\AntiDeadzone.x86.dll",
    r"dlls\AntiDeadzone.WGI.x64.dll",
    r"dlls\AntiDeadzone.WGI.x86.dll",
];

const BUNDLE_REL_PATHS_V2: [&str; 9] = [
    "Anti-Deadzone Manager.exe",
    r"dlls\AntiDeadzone.x64.dll",
    r"dlls\AntiDeadzone.x86.dll",
    r"dlls\AntiDeadzone.WGI.x64.dll",
    r"dlls\AntiDeadzone.WGI.x86.dll",
    r"dlls\AntiDeadzone.DInput8.x64.dll",
    r"dlls\AntiDeadzone.DInput8.x86.dll",
    r"dlls\AntiDeadzone.XInput910.x64.dll",
    r"dlls\AntiDeadzone.XInput910.x86.dll",
];

pub struct UnpackedBundle {
    pub raw: Vec<u8>,
    pub entries: Vec<(&'static str, usize, usize)>,
}

impl UnpackedBundle {
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&'static str, &[u8])> {
        self.entries
            .iter()
            .map(move |&(rel, off, len)| (rel, &self.raw[off..off + len]))
    }
}

pub struct StagedUpdate {
    pub version: String,
    pub bundle: UnpackedBundle,
}

pub fn unpack_adzu_bundle(bundle: &[u8]) -> Result<UnpackedBundle, String> {
    if bundle.len() <= UPDATE_HEADER_LEN_V1 || &bundle[0..4] != UPDATE_MAGIC {
        return Err("Invalid update bundle header.".to_string());
    }
    let fmt_ver = u32::from_le_bytes([bundle[4], bundle[5], bundle[6], bundle[7]]);
    let (header_len, rel_paths): (usize, &[&'static str]) = match fmt_ver {
        1 => (UPDATE_HEADER_LEN_V1, &BUNDLE_REL_PATHS_V1),
        2 => (UPDATE_HEADER_LEN_V2, &BUNDLE_REL_PATHS_V2),
        _ => return Err("Unsupported update bundle version.".to_string()),
    };
    if bundle.len() <= header_len {
        return Err("Truncated update bundle header.".to_string());
    }
    let mut lens = Vec::with_capacity(rel_paths.len());
    let mut total: usize = 0;
    for i in 0..rel_paths.len() {
        let off = 8 + i * 4;
        let len = u32::from_le_bytes([bundle[off], bundle[off + 1], bundle[off + 2], bundle[off + 3]]) as usize;
        if len < 64 || len > MAX_BUNDLE_BYTES as usize {
            return Err("Invalid payload length in update bundle.".to_string());
        }
        lens.push(len);
        total = total.checked_add(len).ok_or_else(|| "Update bundle overflow.".to_string())?;
    }
    if total > MAX_BUNDLE_BYTES as usize {
        return Err("Uncompressed update bundle is too large.".to_string());
    }
    let comp = &bundle[header_len..];
    let raw = unsafe {
        let mut dh: isize = 0;
        if CreateDecompressor(COMPRESS_ALGORITHM_LZMS, std::ptr::null(), &mut dh) == 0 || dh == 0 {
            return Err("Failed to initialize LZMS decompressor.".to_string());
        }
        let mut out = vec![0u8; total];
        let mut out_len: usize = 0;
        let ok = Decompress(
            dh,
            comp.as_ptr(),
            comp.len(),
            out.as_mut_ptr(),
            out.len(),
            &mut out_len,
        );
        CloseDecompressor(dh);
        if ok == 0 || out_len != total {
            return Err("Failed to decompress update bundle.".to_string());
        }
        out
    };
    let mut off = 0usize;
    let mut entries: Vec<(&'static str, usize, usize)> = Vec::with_capacity(rel_paths.len());
    for (rel, len) in rel_paths.iter().copied().zip(lens) {
        let slice = &raw[off..off + len];
        if slice.len() < 2 || &slice[0..2] != b"MZ" {
            return Err("Update binary failed PE validation.".to_string());
        }
        entries.push((rel, off, len));
        off += len;
    }
    Ok(UnpackedBundle { raw, entries })
}

/// Atomically swaps all 4 proxy DLLs and the Manager executable inside `install_dir`,
/// rolling back cleanly if any rename fails.
pub fn apply_update(install_dir: &Path, staged: &StagedUpdate) -> Result<PathBuf, String> {
    let pid = std::process::id();
    let stage = install_dir.join(format!(".update-stage-{pid}"));
    let backup = install_dir.join(format!(".update-old-{pid}"));
    let _ = fs::remove_dir_all(&stage);
    let _ = fs::remove_dir_all(&backup);

    fs::create_dir_all(stage.join("dlls"))
        .map_err(|e| format!("Could not create update stage: {e}"))?;
    for (rel, bytes) in staged.bundle.iter() {
        let dst = stage.join(rel);
        if let Some(p) = dst.parent() {
            let _ = fs::create_dir_all(p);
        }
        if let Err(e) = fs::write(&dst, bytes) {
            let _ = fs::remove_dir_all(&stage);
            return Err(format!("Could not stage update file: {e}"));
        }
    }

    fs::create_dir_all(backup.join("dlls"))
        .map_err(|e| {
            let _ = fs::remove_dir_all(&stage);
            format!("Could not create update backup: {e}")
        })?;

    // Swap DLLs first and the running Manager EXE last for clean rollback.
    let mut order: Vec<usize> = (1..staged.bundle.len()).collect();
    if !staged.bundle.is_empty() {
        order.push(0);
    }
    let mut moved: Vec<(PathBuf, Option<PathBuf>)> = Vec::with_capacity(staged.bundle.len());
    let rollback = |moved: &[(PathBuf, Option<PathBuf>)]| {
        for (dst, old) in moved.iter().rev() {
            let _ = fs::remove_file(dst);
            if let Some(bak) = old {
                let _ = fs::rename(bak, dst);
            }
        }
    };

    for idx in order {
        let rel = staged.bundle.entries[idx].0;
        let src = stage.join(rel);
        let dst = install_dir.join(rel);
        if let Some(parent) = dst.parent() {
            if let Err(e) = fs::create_dir_all(parent) {
                rollback(&moved);
                let _ = fs::remove_dir_all(&stage);
                let _ = fs::remove_dir_all(&backup);
                return Err(format!("Could not prepare target folder: {e}"));
            }
        }
        let bak = if dst.exists() {
            let b = backup.join(rel);
            if let Some(parent) = b.parent() {
                let _ = fs::create_dir_all(parent);
            }
            if let Err(e) = fs::rename(&dst, &b) {
                rollback(&moved);
                let _ = fs::remove_dir_all(&stage);
                let _ = fs::remove_dir_all(&backup);
                return Err(format!("Could not replace {}: {e}", rel));
            }
            Some(b)
        } else {
            None
        };
        if let Err(e) = fs::rename(&src, &dst) {
            if let Some(ref b) = bak {
                let _ = fs::rename(b, &dst);
            }
            rollback(&moved);
            let _ = fs::remove_dir_all(&stage);
            let _ = fs::remove_dir_all(&backup);
            return Err(format!("Could not install {}: {e}", rel));
        }
        moved.push((dst, bak));
    }

    let _ = fs::remove_dir_all(&stage);
    #[cfg(not(test))]
    crate::core::update_uninstall_display_version(&staged.version);
    #[cfg(test)]
    let _ = &staged.version;
    Ok(install_dir.join(BUNDLE_REL_PATHS_V2[0]))
}

/// Cleans up leftover `.update-old-*` and `.update-stage-*` directories on startup.
pub fn cleanup_old(install_dir: &Path) {
    let Ok(entries) = fs::read_dir(install_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with(".update-old-") || name.starts_with(".update-stage-") {
            let path = entry.path();
            for attempt in 0..10 {
                let res = if path.is_dir() {
                    fs::remove_dir_all(&path)
                } else {
                    fs::remove_file(&path)
                };
                if res.is_ok() || !path.exists() {
                    break;
                }
                if attempt < 9 {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
            }
        }
    }
}

pub enum UpdateEvent {
    Checked { silent: bool, release: Option<ReleaseInfo> },
    Ready(StagedUpdate),
    Failed { silent: bool, message: String },
}

pub struct UpdateTask {
    pub status: String,
    pub available: Option<ReleaseInfo>,
    pub silent: bool,
    cancel: Arc<AtomicBool>,
    done_bytes: Arc<AtomicU64>,
    total_bytes: Arc<AtomicU64>,
    phase: Arc<AtomicU8>, // 0=idle, 1=checking, 2=downloading, 3=installing
    rx: Option<mpsc::Receiver<UpdateEvent>>,
}

impl Default for UpdateTask {
    fn default() -> Self {
        Self {
            status: String::new(),
            available: None,
            silent: false,
            cancel: Arc::new(AtomicBool::new(false)),
            done_bytes: Arc::new(AtomicU64::new(0)),
            total_bytes: Arc::new(AtomicU64::new(0)),
            phase: Arc::new(AtomicU8::new(0)),
            rx: None,
        }
    }
}

impl Drop for UpdateTask {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

impl UpdateTask {
    pub fn phase(&self) -> u8 {
        self.phase.load(Ordering::Relaxed)
    }

    pub fn busy(&self) -> bool {
        self.rx.is_some()
    }

    pub fn progress(&self) -> Option<(u64, u64)> {
        let p = self.phase();
        let total = self.total_bytes.load(Ordering::Relaxed);
        (p >= 2 && total > 0).then(|| (self.done_bytes.load(Ordering::Relaxed), total))
    }

    pub fn cancel(&mut self) {
        self.cancel.store(true, Ordering::Release);
        self.rx = None;
        self.phase.store(0, Ordering::Relaxed);
        self.done_bytes.store(0, Ordering::Relaxed);
        self.total_bytes.store(0, Ordering::Relaxed);
        self.silent = false;
        self.status.clear();
    }

    pub fn start_check(&mut self, notify_hwnd: HWND, notify_msg: u32, silent: bool) {
        self.cancel.store(true, Ordering::Release);
        let cancel = Arc::new(AtomicBool::new(false));
        let done_bytes = Arc::new(AtomicU64::new(0));
        let total_bytes = Arc::new(AtomicU64::new(0));
        let phase = Arc::new(AtomicU8::new(1));
        self.cancel = cancel.clone();
        self.done_bytes = done_bytes;
        self.total_bytes = total_bytes;
        self.phase = phase.clone();
        self.silent = silent;
        self.available = None;
        if !silent {
            self.status = "Checking for updates…".to_string();
        }
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        let hwnd_val = notify_hwnd as usize;

        std::thread::spawn(move || {
            if silent {
                unsafe {
                    SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_IDLE);
                }
            }
            let ts = crate::core::current_unix_secs();
            let feed_url = format!("{GITHUB_FEED}?t={ts}");
            let mut body = Vec::new();
            let ev = match http_get_stream(
                &feed_url,
                MAX_FEED_BYTES as u64,
                &cancel,
                silent,
                |chunk| {
                    body.extend_from_slice(chunk);
                    Ok(())
                },
            )
            .and_then(|_| parse_manifest(&body))
            {
                Ok(rel) => {
                    let newer = is_newer(&rel.version, APP_VERSION).then_some(rel);
                    UpdateEvent::Checked { silent, release: newer }
                }
                Err(message) => UpdateEvent::Failed { silent, message },
            };
            phase.store(0, Ordering::Relaxed);
            if !cancel.load(Ordering::Acquire) {
                let _ = tx.send(ev);
                unsafe {
                    PostMessageW(hwnd_val as HWND, notify_msg, 0, 0);
                }
            }
        });
    }

    pub fn start_download(&mut self, notify_hwnd: HWND, notify_msg: u32, rel: ReleaseInfo) {
        self.cancel.store(true, Ordering::Release);
        let cancel = Arc::new(AtomicBool::new(false));
        let done_bytes = Arc::new(AtomicU64::new(0));
        let total_bytes = Arc::new(AtomicU64::new(rel.bytes));
        let phase = Arc::new(AtomicU8::new(2));
        self.cancel = cancel.clone();
        self.done_bytes = done_bytes.clone();
        self.total_bytes = total_bytes;
        self.phase = phase.clone();
        self.silent = false;
        self.status = "Downloading update…".to_string();

        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        let hwnd_val = notify_hwnd as usize;

        std::thread::spawn(move || {
            let result = (|| -> Result<StagedUpdate, String> {
                let mut buf = Vec::with_capacity(rel.bytes as usize);
                let mut hasher = Sha256Hasher::new()?;
                let total = http_get_stream(&rel.update_url, rel.bytes, &cancel, false, |chunk| {
                    hasher.update(chunk)?;
                    buf.extend_from_slice(chunk);
                    done_bytes.store(buf.len() as u64, Ordering::Relaxed);
                    Ok(())
                })?;
                if total != rel.bytes {
                    return Err("Downloaded update size mismatch.".to_string());
                }
                phase.store(3, Ordering::Relaxed);
                let got_hash = hasher.finish_hex()?;
                if got_hash != rel.sha256 {
                    return Err("Update integrity check failed (SHA-256 mismatch).".to_string());
                }
                if cancel.load(Ordering::Acquire) {
                    return Err("Update cancelled.".to_string());
                }
                let unpacked = unpack_adzu_bundle(&buf)?;
                drop(buf);
                Ok(StagedUpdate {
                    version: rel.version,
                    bundle: unpacked,
                })
            })();
            let ev = match result {
                Ok(staged) => UpdateEvent::Ready(staged),
                Err(message) => {
                    phase.store(0, Ordering::Relaxed);
                    UpdateEvent::Failed { silent: false, message }
                }
            };
            if !cancel.load(Ordering::Acquire) {
                let _ = tx.send(ev);
                unsafe {
                    PostMessageW(hwnd_val as HWND, notify_msg, 0, 0);
                }
            }
        });
    }

    pub fn poll(&mut self) -> Option<UpdateEvent> {
        let ev = match self.rx.as_ref()?.try_recv() {
            Ok(v) => v,
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(mpsc::TryRecvError::Disconnected) => UpdateEvent::Failed {
                silent: self.silent,
                message: "Update check ended unexpectedly.".to_string(),
            },
        };
        self.rx = None;
        if !matches!(ev, UpdateEvent::Ready(_)) {
            self.phase.store(0, Ordering::Relaxed);
        }
        Some(ev)
    }
}

pub fn format_bytes(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.2} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.0} KB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[link(name = "cabinet")]
    extern "system" {
        fn CreateCompressor(
            algorithm: u32,
            allocation_routines: *const c_void,
            compressor_handle: *mut isize,
        ) -> i32;
        fn Compress(
            compressor_handle: isize,
            uncompressed_data: *const u8,
            uncompressed_data_size: usize,
            compressed_buffer: *mut u8,
            compressed_buffer_size: usize,
            compressed_data_size: *mut usize,
        ) -> i32;
        fn CloseCompressor(compressor_handle: isize) -> i32;
    }

    fn build_test_adzu(fmt_ver: u32, parts: &[Vec<u8>]) -> Vec<u8> {
        let mut raw = Vec::new();
        for p in parts {
            raw.extend_from_slice(p);
        }
        let comp = unsafe {
            let mut ch: isize = 0;
            assert!(CreateCompressor(COMPRESS_ALGORITHM_LZMS, std::ptr::null(), &mut ch) != 0);
            let mut needed = 0usize;
            let _ = Compress(ch, raw.as_ptr(), raw.len(), std::ptr::null_mut(), 0, &mut needed);
            let mut out = vec![0u8; needed];
            let mut out_len = 0usize;
            assert!(Compress(ch, raw.as_ptr(), raw.len(), out.as_mut_ptr(), out.len(), &mut out_len) != 0);
            CloseCompressor(ch);
            out.truncate(out_len);
            out
        };
        let header_len = 8 + parts.len() * 4;
        let mut bundle = Vec::with_capacity(header_len + comp.len());
        bundle.extend_from_slice(UPDATE_MAGIC);
        bundle.extend_from_slice(&fmt_ver.to_le_bytes());
        for p in parts {
            bundle.extend_from_slice(&(p.len() as u32).to_le_bytes());
        }
        bundle.extend_from_slice(&comp);
        bundle
    }

    #[test]
    fn version_comparison_and_cooldown() {
        assert!(is_newer("1.0.1", "1.0.0"));
        assert!(is_newer("v1.1.0", "1.0.9"));
        assert!(is_newer("1.0.0.1", "1.0.0"));
        assert!(is_newer("1.1.5.1", "1.1.5"));
        assert!(is_newer("1.1.6", "1.1.5.1"));
        assert!(!is_newer("1.0.0", "1.0.0"));
        assert!(!is_newer("0.9.9", "1.0.0"));
        assert!(!is_newer("bad", "1.0.0"));

        assert!(auto_check_due(0, 1_700_000_000));
        assert!(!auto_check_due(1_700_000_000, 1_700_000_000 + 12 * 3600 - 1));
        assert!(auto_check_due(1_700_000_000, 1_700_000_000 + 12 * 3600));
    }

    #[test]
    fn manifest_validation_rejects_bad_urls_hashes_and_oversized() {
        let good = r#"{
            "schemaVersion": 1,
            "version": "1.0.1",
            "updateUrl": "https://github.com/RicardoMercy/Anti-Deadzone-Manager/releases/download/v1.0.1/Anti-Deadzone-Manager-Update.bin",
            "sha256": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            "bytes": 1048576
        }"#;
        let rel = parse_manifest(good.as_bytes()).unwrap();
        assert_eq!(rel.version, "1.0.1");
        assert_eq!(rel.bytes, 1_048_576);

        assert!(parse_manifest(good.replace("https://", "http://").as_bytes()).is_err());
        assert!(parse_manifest(good.replace("0123456789abcdef", "zzzz").as_bytes()).is_err());
        assert!(parse_manifest(good.replace("\"schemaVersion\": 1", "\"schemaVersion\": 2").as_bytes()).is_err());
        assert!(parse_manifest(&vec![b' '; MAX_FEED_BYTES + 1]).is_err());

        // Dual v1/v2 manifest: v1.1.0+ selects updateV2Url/sha256V2/bytesV2 when present.
        let dual = r#"{
            "schemaVersion": 1,
            "version": "1.1.0",
            "updateUrl": "https://github.com/RicardoMercy/Anti-Deadzone-Manager/releases/download/v1.1.0/Anti-Deadzone-Manager-Update-v1.bin",
            "sha256": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            "bytes": 900000,
            "updateV2Url": "https://github.com/RicardoMercy/Anti-Deadzone-Manager/releases/download/v1.1.0/Anti-Deadzone-Manager-Update.bin",
            "sha256V2": "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210",
            "bytesV2": 1000000
        }"#;
        let rel2 = parse_manifest(dual.as_bytes()).unwrap();
        assert_eq!(rel2.version, "1.1.0");
        assert!(rel2.update_url.ends_with("Anti-Deadzone-Manager-Update.bin"));
        assert_eq!(rel2.bytes, 1_000_000);
        assert_eq!(rel2.sha256, "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210");
    }

    #[test]
    fn adzu_bundle_roundtrip_sha256_and_atomic_apply() {
        let make_pe = |tag: u8| {
            let mut v = vec![tag; 128];
            v[0] = b'M';
            v[1] = b'Z';
            v
        };
        // Test BOTH v1 (5-file) and v2 (7-file with DInput8) bundles.
        let parts_v1 = [make_pe(1), make_pe(2), make_pe(3), make_pe(4), make_pe(5)];
        let bundle_v1 = build_test_adzu(1, &parts_v1);
        let unpacked_v1 = unpack_adzu_bundle(&bundle_v1).unwrap();
        assert_eq!(unpacked_v1.len(), 5);
        for ((rel, data), expected) in unpacked_v1.iter().zip(parts_v1.iter()) {
            assert_eq!(data, expected.as_slice());
            assert!(BUNDLE_REL_PATHS_V1.contains(&rel));
        }

        let parts_v2 = [
            make_pe(10), make_pe(20), make_pe(30), make_pe(40), make_pe(50),
            make_pe(60), make_pe(70), make_pe(80), make_pe(90),
        ];
        let bundle = build_test_adzu(2, &parts_v2);

        let mut hasher = Sha256Hasher::new().unwrap();
        hasher.update(&bundle).unwrap();
        let hex = hasher.finish_hex().unwrap();
        assert_eq!(hex.len(), 64);

        let unpacked = unpack_adzu_bundle(&bundle).unwrap();
        assert_eq!(unpacked.len(), 9);
        for ((_, data), expected) in unpacked.iter().zip(parts_v2.iter()) {
            assert_eq!(data, expected.as_slice());
        }

        // Apply into a temp install dir with existing old files, verify swap + cleanup_old
        let dir = std::env::temp_dir().join(format!("adz-upd-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("dlls")).unwrap();
        for rel in BUNDLE_REL_PATHS_V1 {
            fs::write(dir.join(rel), b"MZold").unwrap();
        }
        let staged = StagedUpdate {
            version: "1.1.0".to_string(),
            bundle: unpacked,
        };
        let launched = apply_update(&dir, &staged).unwrap();
        assert_eq!(launched, dir.join("Anti-Deadzone Manager.exe"));
        for (rel, expected) in BUNDLE_REL_PATHS_V2.iter().zip(parts_v2.iter()) {
            assert_eq!(fs::read(dir.join(rel)).unwrap(), *expected);
        }
        cleanup_old(&dir);
        let leftovers: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with(".update-"))
            .collect();
        assert!(leftovers.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cancelling_task_isolates_atomic_phase_state() {
        let mut task = UpdateTask::default();
        let old_phase = task.phase.clone();
        let old_cancel = task.cancel.clone();
        old_phase.store(1, Ordering::Relaxed);
        // Simulate starting a new task by replacing atomics (matching start_download).
        task.cancel.store(true, Ordering::Release);
        task.phase = Arc::new(AtomicU8::new(2));
        assert!(old_cancel.load(Ordering::Acquire));
        // Even if the cancelled thread writes 0 to its own Arc, the new task stays at phase 2.
        old_phase.store(0, Ordering::Relaxed);
        assert_eq!(task.phase(), 2);
    }

    #[test]
    fn cleanup_old_removes_staged_and_old_entries_and_preserves_user_files() {
        let dir = std::env::temp_dir().join(format!("adz-cleanup-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join(r".update-old-123\dlls")).unwrap();
        fs::write(dir.join(r".update-old-123\dlls\old.dll"), b"old").unwrap();
        fs::create_dir_all(dir.join(".update-stage-456")).unwrap();
        fs::write(dir.join(r".update-stage-456\new.exe"), b"new").unwrap();
        fs::write(dir.join(".update-old-file"), b"tmp").unwrap();
        fs::create_dir_all(dir.join("data")).unwrap();
        fs::write(dir.join("Anti-Deadzone Manager.exe"), b"app").unwrap();
        fs::write(dir.join(r"data\settings.json"), b"{}").unwrap();

        cleanup_old(&dir);

        assert!(!dir.join(".update-old-123").exists());
        assert!(!dir.join(".update-stage-456").exists());
        assert!(!dir.join(".update-old-file").exists());
        assert_eq!(fs::read(dir.join("Anti-Deadzone Manager.exe")).unwrap(), b"app");
        assert_eq!(fs::read(dir.join(r"data\settings.json")).unwrap(), b"{}");
        let _ = fs::remove_dir_all(&dir);
    }
}
