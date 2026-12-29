// anticheat.rs — Zero-game-impact, cached anti-cheat detection used ONLY inside
// AntiDeadzone.exe when deciding whether to auto-install into a new RHI game.
// Never runs inside game DLLs, never polls in a loop, never blocks the UI.
//
// Layers:
//   1. On-disk folder/binary signature scan (handled in core::has_anticheat_files)
//   2. RHI manifest.json dxvkBlacklist / blacklist (handled in core::load_rhi_blacklist)
//   3. Offline Steam appcache/appinfo.vdf category_8 (VAC) parser (v39/v40/v41)
//   4. Cached AreWeAntiCheatYet games.json (7-day TTL, one-shot background refresh)

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
};

use crate::core::{data_dir, from_wide_nul, to_wide};

const AWACY_URL: &str =
    "https://raw.githubusercontent.com/AreWeAntiCheatYet/AreWeAntiCheatYet/master/games.json";
const AWACY_CACHE_TTL: Duration = Duration::from_secs(7 * 24 * 60 * 60);
const AWACY_MAX_BYTES: u64 = 8 * 1024 * 1024;

static AWACY_REFRESH_STARTED: AtomicBool = AtomicBool::new(false);

struct VacMapCache {
    path: PathBuf,
    mtime: Option<SystemTime>,
    len: u64,
    checked: HashSet<u32>,
    results: HashMap<u32, bool>,
}

static VAC_MAP_CACHE: Mutex<Option<VacMapCache>> = Mutex::new(None);

pub fn clear_vac_map_cache() {
    let mut guard = VAC_MAP_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    *guard = None;
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct AwacyCache {
    pub steam_ids: HashSet<u32>,
    pub names: HashSet<String>,
}

pub fn awacy_cache_path() -> PathBuf {
    data_dir().join("awacy_cache.json")
}

/// Normalizes game titles for name matching (lowercased, trademark symbols stripped, whitespace collapsed).
fn normalize_game_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .filter(|&c| !matches!(c, '®' | '™' | '©'))
        .collect();
    cleaned
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Loads compact cached AreWeAntiCheatYet index (if present).
pub fn load_awacy_cache() -> AwacyCache {
    let p = awacy_cache_path();
    let Ok(text) = fs::read_to_string(p) else {
        return AwacyCache::default();
    };
    let clean = text.trim_start_matches('\u{feff}');
    let mut cache = serde_json::from_str::<AwacyCache>(clean).unwrap_or_default();
    cache.names = cache
        .names
        .into_iter()
        .map(|n| normalize_game_name(&n))
        .filter(|n| !n.is_empty())
        .collect();
    cache
}

pub fn awacy_matches(cache: &AwacyCache, name: &str, steam_app_id: Option<u32>) -> bool {
    if is_discontinued_anticheat(name, steam_app_id) {
        return false;
    }
    if let Some(id) = steam_app_id {
        if cache.steam_ids.contains(&id) {
            return true;
        }
    }
    let nl = normalize_game_name(name);
    !nl.is_empty() && cache.names.contains(&nl)
}

/// Games whose anti-cheat was officially discontinued by its vendor (safe in single-player).
/// Note: We intentionally do NOT ignore AreWeAntiCheatYet's "Broken" status globally,
/// because active Windows anti-cheats (e.g. Vanguard, Fortnite EAC) are also "Broken" on Linux.
pub fn is_discontinued_anticheat(name: &str, steam_app_id: Option<u32>) -> bool {
    if steam_app_id == Some(21090) {
        return true; // F.E.A.R. — Even Balance discontinued PunkBuster support years ago; SP never loads it
    }
    let nl = name.trim().to_lowercase();
    nl == "f.e.a.r." || nl == "f.e.a.r. ultimate shooter edition"
}

fn cache_is_fresh(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    let Ok(mod_time) = meta.modified() else {
        return false;
    };
    SystemTime::now()
        .duration_since(mod_time)
        .map(|age| age < AWACY_CACHE_TTL)
        .unwrap_or(false)
}

/// Parses the raw AreWeAntiCheatYet games.json array into our tiny lookup cache.
pub fn parse_awacy_json(raw: &str) -> Option<AwacyCache> {
    let clean = raw.trim_start_matches('\u{feff}');
    let arr: Vec<serde_json::Value> = serde_json::from_str(clean).ok()?;
    let mut out = AwacyCache::default();
    for entry in arr {
        let has_ac = entry
            .get("anticheats")
            .and_then(|v| v.as_array())
            .map(|a| !a.is_empty())
            .unwrap_or(false);
        if !has_ac {
            continue;
        }
        if let Some(name) = entry.get("name").and_then(|v| v.as_str()) {
            let nl = normalize_game_name(name);
            if !nl.is_empty() {
                out.names.insert(nl);
            }
        }
        if let Some(steam_val) = entry.get("storeIds").and_then(|s| s.get("steam")) {
            if let Some(s) = steam_val.as_str() {
                if let Ok(id) = s.trim().parse::<u32>() {
                    out.steam_ids.insert(id);
                }
            } else if let Some(id) = steam_val.as_u64() {
                if id <= u32::MAX as u64 {
                    out.steam_ids.insert(id as u32);
                }
            }
        }
    }
    Some(out)
}

/// Spawns at most ONE non-blocking background fetch if awacy_cache.json is missing or >7 days old.
/// Zero polling, exits immediately when done.
pub fn maybe_refresh_awacy_async() {
    let path = awacy_cache_path();
    if cache_is_fresh(&path) {
        return;
    }
    if AWACY_REFRESH_STARTED
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return;
    }
    std::thread::spawn(move || {
        if let Ok(bytes) = crate::updater::http_get_bytes_idle(AWACY_URL, AWACY_MAX_BYTES) {
            if let Ok(raw) = String::from_utf8(bytes) {
                if let Some(parsed) = parse_awacy_json(&raw) {
                    if let Ok(json) = serde_json::to_string(&parsed) {
                        let _ = crate::core::atomic_write(&path, json.as_bytes());
                    }
                }
            }
        }
    });
}

// --- Offline Steam appinfo.vdf VAC (category_8) reader ---

const V39: u32 = 0x0756_4427;
const V40: u32 = 0x0756_4428;
const V41: u32 = 0x0756_4429;

pub fn steam_appinfo_path() -> Option<PathBuf> {
    unsafe {
        let mut hkey: HKEY = std::ptr::null_mut();
        let sub = to_wide(r"Software\Valve\Steam");
        if RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, KEY_READ, &mut hkey) != 0 {
            return None;
        }
        let val = to_wide("SteamPath");
        let mut size: u32 = 0;
        let mut kind: u32 = 0;
        let mut path_opt = None;
        if RegQueryValueExW(
            hkey,
            val.as_ptr(),
            std::ptr::null_mut(),
            &mut kind,
            std::ptr::null_mut(),
            &mut size,
        ) == 0
            && (2..=2048).contains(&size)
        {
            let mut buf = vec![0u16; (size as usize).div_ceil(2)];
            if RegQueryValueExW(
                hkey,
                val.as_ptr(),
                std::ptr::null_mut(),
                &mut kind,
                buf.as_mut_ptr() as *mut u8,
                &mut size,
            ) == 0
            {
                let s = from_wide_nul(&buf);
                let p = PathBuf::from(s).join("appcache").join("appinfo.vdf");
                if p.is_file() {
                    path_opt = Some(p);
                }
            }
        }
        RegCloseKey(hkey);
        path_opt
    }
}

fn read_u32_le(r: &mut impl Read) -> Option<u32> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b).ok()?;
    Some(u32::from_le_bytes(b))
}

fn read_i64_le(r: &mut impl Read) -> Option<i64> {
    let mut b = [0u8; 8];
    r.read_exact(&mut b).ok()?;
    Some(i64::from_le_bytes(b))
}

fn read_cstr_slice<'a>(data: &'a [u8], pos: &mut usize) -> Option<&'a [u8]> {
    let start = *pos;
    let rel = data.get(start..)?.iter().position(|&b| b == 0)?;
    let end = start + rel;
    *pos = end + 1;
    Some(&data[start..end])
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum KvKey {
    Other,
    AppInfo,
    Common,
    Category,
    Category8,
}

#[derive(Clone, Copy, Default)]
struct V41KeyIds {
    appinfo: Option<u32>,
    common: Option<u32>,
    category: Option<u32>,
    category_8: Option<u32>,
}

impl V41KeyIds {
    fn classify(self, idx: u32) -> KvKey {
        if self.appinfo == Some(idx) {
            KvKey::AppInfo
        } else if self.common == Some(idx) {
            KvKey::Common
        } else if self.category == Some(idx) {
            KvKey::Category
        } else if self.category_8 == Some(idx) {
            KvKey::Category8
        } else {
            KvKey::Other
        }
    }

    fn all_found(self) -> bool {
        self.appinfo.is_some()
            && self.common.is_some()
            && self.category.is_some()
            && self.category_8.is_some()
    }
}

fn classify_key_bytes(b: &[u8]) -> KvKey {
    if b.eq_ignore_ascii_case(b"appinfo") {
        KvKey::AppInfo
    } else if b.eq_ignore_ascii_case(b"common") {
        KvKey::Common
    } else if b.eq_ignore_ascii_case(b"category") {
        KvKey::Category
    } else if b.eq_ignore_ascii_case(b"category_8") {
        KvKey::Category8
    } else {
        KvKey::Other
    }
}

fn read_kv_key(
    data: &[u8],
    pos: &mut usize,
    key_ids: Option<V41KeyIds>,
) -> Option<KvKey> {
    if let Some(ids) = key_ids {
        if *pos + 4 > data.len() {
            return None;
        }
        let idx = u32::from_le_bytes([data[*pos], data[*pos + 1], data[*pos + 2], data[*pos + 3]]);
        *pos += 4;
        Some(ids.classify(idx))
    } else {
        let raw = read_cstr_slice(data, pos)?;
        Some(classify_key_bytes(raw))
    }
}

fn kv_has_vac(data: &[u8], key_ids: Option<V41KeyIds>) -> bool {
    let mut pos = 0usize;
    let mut stack = [KvKey::Other; 32];
    let mut depth = 0usize;
    while pos < data.len() {
        let typ = data[pos];
        pos += 1;
        if typ == 8 {
            if depth == 0 {
                break;
            }
            depth -= 1;
            continue;
        }
        let Some(key) = read_kv_key(data, &mut pos, key_ids) else {
            break;
        };
        let in_category = depth == 3
            && stack[0] == KvKey::AppInfo
            && stack[1] == KvKey::Common
            && stack[2] == KvKey::Category;
        match typ {
            0 => {
                if depth >= stack.len() {
                    break;
                }
                stack[depth] = key;
                depth += 1;
            }
            1 => {
                let Some(val) = read_cstr_slice(data, &mut pos) else {
                    break;
                };
                if in_category && key == KvKey::Category8 && val == b"1" {
                    return true;
                }
            }
            2 => {
                if pos + 4 > data.len() {
                    break;
                }
                let val =
                    u32::from_le_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]);
                pos += 4;
                if in_category && key == KvKey::Category8 && val == 1 {
                    return true;
                }
            }
            3 | 4 | 6 => {
                // TYPE_FLOAT (3), TYPE_PTR (4), TYPE_COLOR (6): 4 bytes each
                if pos + 4 > data.len() {
                    break;
                }
                pos += 4;
            }
            5 => {
                // TYPE_WSTRING (5): UTF-16LE NUL-terminated string
                while pos + 1 < data.len() && !(data[pos] == 0 && data[pos + 1] == 0) {
                    pos += 2;
                }
                pos = (pos + 2).min(data.len());
            }
            7 | 10 => {
                if pos + 8 > data.len() {
                    break;
                }
                pos += 8;
            }
            _ => break,
        }
    }
    false
}

/// Reads `<Steam>\appcache\appinfo.vdf` (offline) and returns AppIDs with `category_8` (VAC).
/// Caches parsed results by `(path, mtime, file_len)` so repeated syncs never re-read the file.
pub fn read_steam_vac_map(appinfo_path: &Path, app_ids: &HashSet<u32>) -> HashMap<u32, bool> {
    if app_ids.is_empty() || !appinfo_path.is_file() {
        return HashMap::new();
    }
    let Ok(meta) = fs::metadata(appinfo_path) else {
        return HashMap::new();
    };
    let file_len = meta.len();
    let mtime = meta.modified().ok();

    let mut missing: HashSet<u32> = HashSet::new();
    let mut out = HashMap::with_capacity(app_ids.len());
    {
        let guard = VAC_MAP_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(cache) = guard.as_ref() {
            if cache.path == appinfo_path && cache.mtime == mtime && cache.len == file_len {
                for &id in app_ids {
                    if cache.checked.contains(&id) {
                        if let Some(&v) = cache.results.get(&id) {
                            out.insert(id, v);
                        }
                    } else {
                        missing.insert(id);
                    }
                }
                if missing.is_empty() {
                    return out;
                }
            } else {
                missing.extend(app_ids.iter().copied());
            }
        } else {
            missing.extend(app_ids.iter().copied());
        }
    }

    let parsed = read_steam_vac_map_uncached(appinfo_path, file_len, &missing);
    {
        let mut guard = VAC_MAP_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        let cache = guard.get_or_insert_with(|| VacMapCache {
            path: appinfo_path.to_path_buf(),
            mtime,
            len: file_len,
            checked: HashSet::new(),
            results: HashMap::new(),
        });
        if cache.path != appinfo_path || cache.mtime != mtime || cache.len != file_len {
            cache.path = appinfo_path.to_path_buf();
            cache.mtime = mtime;
            cache.len = file_len;
            cache.checked.clear();
            cache.results.clear();
        }
        cache.checked.extend(missing.iter().copied());
        for (id, v) in &parsed {
            cache.results.insert(*id, *v);
            out.insert(*id, *v);
        }
    }
    out
}

fn read_steam_vac_map_uncached(
    appinfo_path: &Path,
    file_len: u64,
    app_ids: &HashSet<u32>,
) -> HashMap<u32, bool> {
    let mut out = HashMap::new();
    let Ok(file) = File::open(appinfo_path) else {
        return out;
    };
    let mut f = BufReader::with_capacity(64 * 1024, file);
    let Some(magic) = read_u32_le(&mut f) else {
        return out;
    };
    let _universe = read_u32_le(&mut f);
    if magic != V39 && magic != V40 && magic != V41 {
        return out;
    }

    let mut key_ids: Option<V41KeyIds> = None;
    let entries_start: u64;
    if magic == V41 {
        let Some(tbl_off) = read_i64_le(&mut f) else {
            return out;
        };
        entries_start = f.stream_position().unwrap_or(16);
        if tbl_off <= entries_start as i64 || (tbl_off as u64) >= file_len {
            return out;
        }
        let tbl_len = (file_len - tbl_off as u64) as usize;
        if tbl_len > 64 * 1024 * 1024 {
            return out;
        }
        if f.seek(SeekFrom::Start(tbl_off as u64)).is_ok() {
            if let Some(count) = read_u32_le(&mut f) {
                let mut ids = V41KeyIds::default();
                let mut word = Vec::with_capacity(64);
                let mut read_bytes = 4usize;
                let limit = (count as usize).min(500_000);
                for i in 0..limit {
                    if read_bytes >= tbl_len {
                        break;
                    }
                    word.clear();
                    let Ok(n) = f.read_until(0, &mut word) else {
                        break;
                    };
                    if n == 0 {
                        break;
                    }
                    read_bytes = read_bytes.saturating_add(n);
                    let raw = if word.last() == Some(&0) {
                        &word[..word.len() - 1]
                    } else {
                        &word[..]
                    };
                    match classify_key_bytes(raw) {
                        KvKey::AppInfo if ids.appinfo.is_none() => ids.appinfo = Some(i as u32),
                        KvKey::Common if ids.common.is_none() => ids.common = Some(i as u32),
                        KvKey::Category if ids.category.is_none() => ids.category = Some(i as u32),
                        KvKey::Category8 if ids.category_8.is_none() => {
                            ids.category_8 = Some(i as u32)
                        }
                        _ => {}
                    }
                    if ids.all_found() {
                        break;
                    }
                }
                if ids.all_found() {
                    key_ids = Some(ids);
                } else {
                    return out;
                }
            }
        }
        if f.seek(SeekFrom::Start(entries_start)).is_err() {
            return out;
        }
    }

    let hdr_after_size = if magic == V39 { 40u64 } else { 60u64 };
    let mut remaining = app_ids.clone();
    let mut kv = Vec::new();
    while !remaining.is_empty() {
        let cur = f.stream_position().unwrap_or(file_len);
        if cur + 8 > file_len {
            break;
        }
        let Some(id) = read_u32_le(&mut f) else {
            break;
        };
        if id == 0 {
            break;
        }
        let Some(size) = read_u32_le(&mut f) else {
            break;
        };
        let next_pos = cur + 8 + size as u64;
        if next_pos > file_len || (size as u64) < hdr_after_size {
            break;
        }
        if remaining.remove(&id) {
            let kv_len = (size as u64 - hdr_after_size) as usize;
            if f.seek(SeekFrom::Start(cur + 8 + hdr_after_size)).is_ok() {
                kv.resize(kv_len, 0);
                if f.read_exact(&mut kv).is_ok() {
                    let vac = kv_has_vac(&kv, key_ids);
                    out.insert(id, vac);
                }
            }
        }
        if f.seek(SeekFrom::Start(next_pos)).is_err() {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn push_cstr(b: &mut Vec<u8>, s: &str) {
        b.extend_from_slice(s.as_bytes());
        b.push(0);
    }

    #[test]
    fn parses_awacy_json_and_matches() {
        let sample = r#"[
            {"name":"Fall Guys: Ultimate Knockout","anticheats":["Easy Anti-Cheat"],"storeIds":{"steam":"1097150"}},
            {"name":"Diablo® III","anticheats":["Warden"],"storeIds":{}},
            {"name":"SinglePlayer Game","anticheats":[],"storeIds":{"steam":"12345"}},
            {"name":"F.E.A.R.","anticheats":["PunkBuster"],"storeIds":{"steam":"21090"}}
        ]"#;
        let cache = parse_awacy_json(sample).unwrap();
        assert!(awacy_matches(&cache, "Fall Guys", Some(1097150)));
        assert!(awacy_matches(&cache, "Diablo III", None));
        assert!(!awacy_matches(&cache, "F.E.A.R.", Some(21090))); // discontinued PunkBuster
        assert!(!awacy_matches(&cache, "SinglePlayer Game", Some(12345)));
    }

    #[test]
    fn kv_has_vac_handles_wstring_type5_and_color_type6() {
        // Ensure TYPE_WSTRING (5) and TYPE_COLOR (6) before category_8 do not desync the parser.
        let mut kv = Vec::new();
        // appinfo { common {
        kv.push(0); kv.extend_from_slice(&0u32.to_le_bytes());
        kv.push(0); kv.extend_from_slice(&1u32.to_le_bytes());
        // wtitle = L"Hi" (TYPE_WSTRING = 5)
        kv.push(5); kv.extend_from_slice(&2u32.to_le_bytes());
        for ch in "Hi".encode_utf16().chain(std::iter::once(0u16)) {
            kv.extend_from_slice(&ch.to_le_bytes());
        }
        // tint = RGBA 0x11223344 (TYPE_COLOR = 6, 4 bytes)
        kv.push(6); kv.extend_from_slice(&3u32.to_le_bytes());
        kv.extend_from_slice(&[0x11, 0x22, 0x33, 0x44]);
        // category { category_8 = 1 } } }
        kv.push(0); kv.extend_from_slice(&4u32.to_le_bytes());
        kv.push(2); kv.extend_from_slice(&5u32.to_le_bytes());
        kv.extend_from_slice(&1u32.to_le_bytes());
        kv.extend_from_slice(&[8, 8, 8]);

        let ids = V41KeyIds {
            appinfo: Some(0),
            common: Some(1),
            category: Some(4),
            category_8: Some(5),
        };
        assert!(kv_has_vac(&kv, Some(ids)));
    }

    #[test]
    fn parses_steam_appinfo_v41_vac_category8() {
        let tbl = ["appinfo", "common", "category", "category_8"];
        let mut kv = Vec::new();
        for i in 0..3u32 {
            kv.push(0);
            kv.extend_from_slice(&i.to_le_bytes());
        }
        // category_8 = 1 (int32)
        kv.push(2);
        kv.extend_from_slice(&3u32.to_le_bytes());
        kv.extend_from_slice(&1u32.to_le_bytes());
        kv.extend_from_slice(&[8, 8, 8]);

        let mut file = Vec::new();
        file.extend_from_slice(&V41.to_le_bytes());
        file.extend_from_slice(&1u32.to_le_bytes());
        let off_pos = file.len();
        file.extend_from_slice(&0i64.to_le_bytes());
        // app 730 (CS2)
        file.extend_from_slice(&730u32.to_le_bytes());
        file.extend_from_slice(&((60 + kv.len()) as u32).to_le_bytes());
        file.extend(std::iter::repeat_n(0u8, 60));
        file.extend_from_slice(&kv);
        file.extend_from_slice(&0u32.to_le_bytes()); // terminator
        let tbl_off = file.len() as i64;
        file.extend_from_slice(&(tbl.len() as u32).to_le_bytes());
        for s in tbl {
            push_cstr(&mut file, s);
        }
        file[off_pos..off_pos + 8].copy_from_slice(&tbl_off.to_le_bytes());

        let tmp = std::env::temp_dir().join("adz_test_appinfo.vdf");
        fs::write(&tmp, &file).unwrap();
        let mut ids = HashSet::new();
        ids.insert(730u32);
        let map = read_steam_vac_map(&tmp, &ids);
        let _ = fs::remove_file(&tmp);
        assert_eq!(map.get(&730), Some(&true));
    }
}
