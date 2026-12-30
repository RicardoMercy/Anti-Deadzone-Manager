// AntiDeadzone.DInput8.dll — Zero-overhead per-game dinput8.dll proxy that hooks
// IDirectInput8::CreateDevice -> IDirectInputDevice8::{Release, SetProperty, GetDeviceState}
// via COM vtable slots (zero inline code patching).
// DirectInput 8 support inspired by RankFTW's RHI (https://github.com/RankFTW/RHI); cleanly re-implemented and hardened.
//
// Features & hardening:
//   - Mod-loader chaining: chains to "<dllDir>\dinput8.dll.original" if present (non-empty),
//     falling back to System32\dinput8.dll. Eagerly loads non-empty .original at attach time.
//   - Supports both Sony (VID 0x054C: lZ/lRz right stick) and Xbox/generic (lRx/lRy) layouts.
//   - Excludes keyboards, mice, racing wheels (DI8DEVTYPE_DRIVING), and flight sticks (DI8DEVTYPE_FLIGHT).
//   - Caches per-axis DIPROP_RANGE via SetProperty hook -> ZERO GetProperty calls per GetDeviceState!
//   - Hooks Release() to evict destroyed devices cleanly (zero table leaks on reconnects).
//   - Shares exact Steam Input math, centralized antideadzone.ini hot-reload, and
//     Local\AntiDeadzone_BlockInput bitmask (0x01 Move Mode, 0x02 Overlay Open).

#define WIN32_LEAN_AND_MEAN
#define DIRECTINPUT_VERSION 0x0800
#include <windows.h>
#include <intrin.h>
#include <dinput.h>
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <wchar.h>

enum RhiDeadzoneShape {
    SHAPE_CROSS  = 0,
    SHAPE_CIRCLE = 1,
    SHAPE_SQUARE = 2,
};

struct AntiDeadzoneConfig {
    int   enabled;
    int   shape;
    float leftAntiDz;
    float leftBuffer;
    float rightAntiDz;
    float rightBuffer;
    int   logEnabled;
};

static wchar_t g_dllDir[MAX_PATH]  = {};
static wchar_t g_iniPath[MAX_PATH] = {};
static wchar_t g_logPath[MAX_PATH] = {};

static SRWLOCK            g_cfgLock       = SRWLOCK_INIT;
static AntiDeadzoneConfig g_cfg           = { 1, SHAPE_CIRCLE, 0.0f, 0.0f, 0.0f, 0.0f, 0 };
static volatile LONG      g_cfgSeq        = 0;
static volatile LONG64    g_lastStatTick  = 0;
static FILETIME           g_lastWriteTime = {};
static DWORD              g_lastFileSize  = 0xFFFFFFFF;
static volatile LONG      g_iniLoadedOnce = 0;
static FILETIME           g_lastProfilesDirTime = {};
static BOOL               g_hasProfilesDirTime  = FALSE;
static volatile LONG      g_lastConfigGen       = -1;

static SRWLOCK            g_blockLock        = SRWLOCK_INIT;
static HANDLE             g_hBlockMap        = NULL;
static volatile LONG*     g_pBlockFlag       = NULL;
static volatile LONG      g_hasConfigGen     = 0;
static volatile LONG      g_hasLiveCfg       = 0;
static volatile LONG64    g_lastBlockTryTick = 0;
static volatile LONG      g_blockRetryMs     = 500;
static volatile LONG      g_selfPinned       = 0;

static BOOL     g_centralMetaInit = FALSE;
static wchar_t  g_cachedDataDir[MAX_PATH] = {};
static wchar_t  g_cachedProfilesDir[MAX_PATH] = {};
static uint32_t g_cachedDirHash = 0;

static void PinSelfOnce() {
    if (InterlockedCompareExchange(&g_selfPinned, 1, 0) == 0) {
        HMODULE hPin = NULL;
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_PIN | GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
            (LPCWSTR)&PinSelfOnce,
            &hPin);
    }
}

static void WriteLog(const wchar_t* msg) {
    if (!g_logPath[0]) return;
    HANDLE h = CreateFileW(g_logPath, FILE_APPEND_DATA, FILE_SHARE_READ | FILE_SHARE_WRITE,
                           NULL, OPEN_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE) return;
    DWORD written = 0;
    char buf[512];
    int n = WideCharToMultiByte(CP_UTF8, 0, msg, -1, buf, sizeof(buf) - 3, NULL, NULL);
    if (n > 1) {
        buf[n - 1] = '\r';
        buf[n]     = '\n';
        WriteFile(h, buf, (DWORD)(n + 1), &written, NULL);
    }
    CloseHandle(h);
}

static double ClampD(double v, double lo, double hi) {
    if (v < lo) return lo;
    if (v > hi) return hi;
    return v;
}

static float ClampF(float v, float lo, float hi) {
    if (v < lo) return lo;
    if (v > hi) return hi;
    return v;
}

static double ParseAsciiDecimal(const wchar_t* s, bool* ok) {
    if (ok) *ok = false;
    if (!s) return 0.0;
    while (*s == L' ' || *s == L'\t') ++s;
    bool neg = false;
    if (*s == L'-') { neg = true; ++s; }
    else if (*s == L'+') { ++s; }
    double val = 0.0;
    bool any = false;
    while (*s >= L'0' && *s <= L'9') {
        val = val * 10.0 + (double)(*s - L'0');
        any = true;
        ++s;
    }
    if (*s == L'.' || *s == L',') {
        ++s;
        double scale = 0.1;
        while (*s >= L'0' && *s <= L'9') {
            val += (double)(*s - L'0') * scale;
            scale *= 0.1;
            any = true;
            ++s;
        }
    }
    if (!any) return 0.0;
    if (ok) *ok = true;
    return neg ? -val : val;
}

static float ReadIniPercent(const wchar_t* key, const wchar_t* defStr) {
    wchar_t buf[64] = {};
    GetPrivateProfileStringW(L"AntiDeadzone", key, defStr, buf, 64, g_iniPath);
    bool ok = false;
    double val = ParseAsciiDecimal(buf, &ok);
    if (!ok || isnan(val) || isinf(val)) return 0.0f;
    return ClampF((float)val, 0.0f, 100.0f);
}

static inline LONG ReadAtomic32(volatile LONG* p) { return *p; }
static inline LONG64 ReadAtomic64(volatile LONG64* p) {
#if defined(_WIN64)
    return *p;
#else
    return InterlockedCompareExchange64(p, 0, 0);
#endif
}

static void EnsureBlockMapping() {
    if (*(volatile LONG* const*)&g_pBlockFlag != NULL) return;
    LONGLONG now = (LONGLONG)GetTickCount64();
    if (now - ReadAtomic64(&g_lastBlockTryTick) < ReadAtomic32(&g_blockRetryMs)) return;

    AcquireSRWLockExclusive(&g_blockLock);
    if (!g_pBlockFlag) {
        now = (LONGLONG)GetTickCount64();
        LONG retryMs = ReadAtomic32(&g_blockRetryMs);
        if (now - ReadAtomic64(&g_lastBlockTryTick) >= retryMs) {
            InterlockedExchange64(&g_lastBlockTryTick, now);
            HANDLE h = OpenFileMappingW(FILE_MAP_READ, FALSE, L"Local\\AntiDeadzone_BlockInput");
            if (h) {
                void* view = MapViewOfFile(h, FILE_MAP_READ, 0, 0, 0);
                if (view) {
                    MEMORY_BASIC_INFORMATION mbi = {};
                    LONG hasGen = (VirtualQuery(view, &mbi, sizeof(mbi)) && mbi.RegionSize >= sizeof(LONG) * 2) ? 1 : 0;
                    LONG hasLive = (hasGen && mbi.RegionSize >= sizeof(LONG) * 10) ? 1 : 0;
                    g_hBlockMap = h;
                    InterlockedExchange(&g_hasConfigGen, hasGen);
                    InterlockedExchange(&g_hasLiveCfg, hasLive);
                    InterlockedExchange(&g_blockRetryMs, 500);
                    InterlockedExchangePointer((PVOID*)&g_pBlockFlag, view);
                } else {
                    CloseHandle(h);
                    LONG next = (retryMs < 2000) ? 2000 : 5000;
                    InterlockedExchange(&g_blockRetryMs, next);
                }
            } else {
                LONG next = (retryMs < 2000) ? 2000 : 5000;
                InterlockedExchange(&g_blockRetryMs, next);
            }
        }
    }
    ReleaseSRWLockExclusive(&g_blockLock);
}

static LONG GetOverlayBlockMask() {
    EnsureBlockMapping();
    volatile LONG* p = *(volatile LONG* const*)&g_pBlockFlag;
    return p ? p[0] : 0;
}

static LONG GetSharedConfigGen() {
    volatile LONG* p = *(volatile LONG* const*)&g_pBlockFlag;
    if (!p || g_hasConfigGen == 0) return -1;
    return p[1];
}

static float DecodeLiveFloat(LONG bits, float hi) {
    float v = 0.0f;
    memcpy(&v, &bits, sizeof(v));
    if (isnan(v) || isinf(v)) return 0.0f;
    return ClampF(v, 0.0f, hi);
}

static bool ReadLivePreviewConfig(AntiDeadzoneConfig* outCfg, float scale) {
    volatile LONG* p = *(volatile LONG* const*)&g_pBlockFlag;
    uint32_t myHash = g_cachedDirHash;
    if (!p || g_hasLiveCfg == 0 || myHash == 0 || (uint32_t)p[3] != myHash) return false;

    for (int attempt = 0; attempt < 4; ++attempt) {
        LONG seq1 = p[2];
        if (seq1 == 0) return false;
        if ((seq1 & 1) != 0) {
            _mm_pause();
            continue;
        }
        _ReadBarrier();
        if ((uint32_t)p[3] != myHash) return false;
        LONG en    = p[4];
        LONG shape = p[5];
        LONG bLAd  = p[6];
        LONG bLBuf = p[7];
        LONG bRAd  = p[8];
        LONG bRBuf = p[9];
        _ReadBarrier();
        if (p[2] == seq1) {
            float lAd  = DecodeLiveFloat(bLAd, 100.0f);
            float lBuf = DecodeLiveFloat(bLBuf, 50.0f);
            float rAd  = DecodeLiveFloat(bRAd, 100.0f);
            float rBuf = DecodeLiveFloat(bRBuf, 50.0f);
            outCfg->enabled     = en ? 1 : 0;
            outCfg->shape       = (shape == SHAPE_CROSS || shape == SHAPE_SQUARE) ? (int)shape : SHAPE_CIRCLE;
            outCfg->leftAntiDz  = (lAd  / 100.0f) * scale;
            outCfg->leftBuffer  = (lBuf / 100.0f) * scale;
            outCfg->rightAntiDz = (rAd  / 100.0f) * scale;
            outCfg->rightBuffer = (rBuf / 100.0f) * scale;
            return true;
        }
    }
    return false;
}

static AntiDeadzoneConfig ReadIniConfigSnapshot() {
    for (int attempt = 0; attempt < 4; ++attempt) {
        LONG s1 = ReadAtomic32(&g_cfgSeq);
        if ((s1 & 1) == 0) {
            _ReadBarrier();
            AntiDeadzoneConfig cfg = g_cfg;
            _ReadBarrier();
            if (ReadAtomic32(&g_cfgSeq) == s1) return cfg;
        }
    }
    AcquireSRWLockShared(&g_cfgLock);
    AntiDeadzoneConfig cfg = g_cfg;
    ReleaseSRWLockShared(&g_cfgLock);
    return cfg;
}

static AntiDeadzoneConfig GetEffectiveConfig() {
    AntiDeadzoneConfig cfg = ReadIniConfigSnapshot();
    ReadLivePreviewConfig(&cfg, 1.0f);
    return cfg;
}

static void InitCentralMeta(const wchar_t* dllDir) {
    if (g_centralMetaInit) return;
    g_centralMetaInit = TRUE;
    DWORD cb = sizeof(g_cachedDataDir);
    if (RegGetValueW(HKEY_CURRENT_USER, L"Software\\AntiDeadzone", L"DataDir",
                     RRF_RT_REG_SZ, NULL, g_cachedDataDir, &cb) != ERROR_SUCCESS) {
        g_cachedDataDir[0] = L'\0';
    }
    if (g_cachedDataDir[0]) {
        _snwprintf_s(g_cachedProfilesDir, _countof(g_cachedProfilesDir), _TRUNCATE, L"%s\\profiles", g_cachedDataDir);
        WIN32_FILE_ATTRIBUTE_DATA dfad = {};
        if (GetFileAttributesExW(g_cachedProfilesDir, GetFileExInfoStandard, &dfad)) {
            g_lastProfilesDirTime = dfad.ftLastWriteTime;
            g_hasProfilesDirTime = TRUE;
        }
    }
    wchar_t hashDir[MAX_PATH] = {};
    wcsncpy_s(hashDir, _countof(hashDir), dllDir, _TRUNCATE);
    if (wcsstr(dllDir, L"\\WindowsApps\\") != NULL || wcsstr(dllDir, L"\\windowsapps\\") != NULL) {
        HANDLE hDir = CreateFileW(dllDir, 0, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                                  NULL, OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS, NULL);
        if (hDir != INVALID_HANDLE_VALUE) {
            wchar_t resolved[MAX_PATH] = {};
            DWORD rlen = GetFinalPathNameByHandleW(hDir, resolved, MAX_PATH, FILE_NAME_NORMALIZED | VOLUME_NAME_DOS);
            CloseHandle(hDir);
            if (rlen > 0 && rlen < MAX_PATH) {
                const wchar_t* p = resolved;
                if (wcsncmp(p, L"\\\\?\\", 4) == 0) p += 4;
                wcsncpy_s(hashDir, _countof(hashDir), p, _TRUNCATE);
            }
        }
    }
    size_t len = wcslen(hashDir);
    while (len > 0 && (hashDir[len - 1] == L'\\' || hashDir[len - 1] == L'/')) len--;
    wchar_t lowerDir[MAX_PATH] = {};
    if (len > 0 && len < MAX_PATH) {
        int mapped = LCMapStringEx(LOCALE_NAME_INVARIANT, LCMAP_LOWERCASE, hashDir, (int)len, lowerDir, MAX_PATH - 1, NULL, NULL, 0);
        if (mapped > 0 && mapped < MAX_PATH) {
            lowerDir[mapped] = L'\0';
        } else {
            for (size_t i = 0; i < len; ++i) {
                wchar_t c = hashDir[i];
                if (c >= L'A' && c <= L'Z') c = (wchar_t)(c + 32);
                lowerDir[i] = c;
            }
            lowerDir[len] = L'\0';
        }
        char utf8[MAX_PATH * 3] = {};
        int n = WideCharToMultiByte(CP_UTF8, 0, lowerDir, -1, utf8, sizeof(utf8), NULL, NULL);
        if (n > 1) {
            uint32_t h = 0x811C9DC5u;
            for (int i = 0; i < n - 1; ++i) {
                h ^= (uint8_t)utf8[i];
                h *= 0x01000193u;
            }
            g_cachedDirHash = h;
        }
    }
}

static void ResolveCentralIniPath(const wchar_t* dllDir, wchar_t* outPath, size_t outCap) {
    InitCentralMeta(dllDir);
    if (g_cachedDataDir[0] && g_cachedDirHash != 0) {
        wchar_t pattern[MAX_PATH] = {};
        _snwprintf_s(pattern, _countof(pattern), _TRUNCATE, L"%s\\profiles\\*__%08x.ini", g_cachedDataDir, g_cachedDirHash);
        WIN32_FIND_DATAW fd = {};
        HANDLE hf = FindFirstFileW(pattern, &fd);
        if (hf != INVALID_HANDLE_VALUE) {
            _snwprintf_s(outPath, outCap, _TRUNCATE, L"%s\\profiles\\%s", g_cachedDataDir, fd.cFileName);
            FindClose(hf);
            return;
        }
        wchar_t fallback[MAX_PATH] = {};
        _snwprintf_s(fallback, _countof(fallback), _TRUNCATE, L"%s\\profiles\\game__%08x.ini", g_cachedDataDir, g_cachedDirHash);
        if (GetFileAttributesW(fallback) != INVALID_FILE_ATTRIBUTES) {
            wcsncpy_s(outPath, outCap, fallback, _TRUNCATE);
            return;
        }
        wchar_t localIni[MAX_PATH] = {};
        _snwprintf_s(localIni, _countof(localIni), _TRUNCATE, L"%s\\antideadzone.ini", dllDir);
        if (GetFileAttributesW(localIni) == INVALID_FILE_ATTRIBUTES) {
            wcsncpy_s(outPath, outCap, fallback, _TRUNCATE);
            return;
        }
    }
    _snwprintf_s(outPath, outCap, _TRUNCATE, L"%s\\antideadzone.ini", dllDir);
}

static void ReloadConfigIfNeeded(bool force) {
    LONG curGen = GetSharedConfigGen();
    LONG lastGen = g_lastConfigGen;
    bool genChanged = (curGen >= 0 && curGen != lastGen);
    if (!force && g_iniLoadedOnce != 0) {
        if (curGen >= 0) {
            if (!genChanged) return;
        } else {
            LONGLONG now = (LONGLONG)GetTickCount64();
            if ((now - ReadAtomic64(&g_lastStatTick)) < 500) return;
        }
    }

    AcquireSRWLockExclusive(&g_cfgLock);
    InterlockedExchange64(&g_lastStatTick, (LONGLONG)GetTickCount64());
    curGen = GetSharedConfigGen();
    genChanged = (curGen >= 0 && curGen != g_lastConfigGen);
    if (g_iniLoadedOnce == 0 && g_dllDir[0]) {
        ResolveCentralIniPath(g_dllDir, g_iniPath, MAX_PATH);
    }
    WIN32_FILE_ATTRIBUTE_DATA fad = {};
    bool exists = (g_iniPath[0] != 0) && GetFileAttributesExW(g_iniPath, GetFileExInfoStandard, &fad);
    if (!exists && g_iniLoadedOnce != 0 && g_dllDir[0]) {
        InitCentralMeta(g_dllDir);
        bool dirChanged = force || genChanged || !g_hasProfilesDirTime;
        if (!dirChanged && g_cachedProfilesDir[0]) {
            WIN32_FILE_ATTRIBUTE_DATA dfad = {};
            if (GetFileAttributesExW(g_cachedProfilesDir, GetFileExInfoStandard, &dfad)) {
                if (dfad.ftLastWriteTime.dwLowDateTime != g_lastProfilesDirTime.dwLowDateTime ||
                    dfad.ftLastWriteTime.dwHighDateTime != g_lastProfilesDirTime.dwHighDateTime) {
                    g_lastProfilesDirTime = dfad.ftLastWriteTime;
                    dirChanged = true;
                }
            }
        }
        if (dirChanged) {
            ResolveCentralIniPath(g_dllDir, g_iniPath, MAX_PATH);
            if (g_cachedProfilesDir[0]) {
                WIN32_FILE_ATTRIBUTE_DATA dfad = {};
                if (GetFileAttributesExW(g_cachedProfilesDir, GetFileExInfoStandard, &dfad)) {
                    g_lastProfilesDirTime = dfad.ftLastWriteTime;
                    g_hasProfilesDirTime = TRUE;
                }
            }
            exists = (g_iniPath[0] != 0) && GetFileAttributesExW(g_iniPath, GetFileExInfoStandard, &fad);
        }
    }
    if (!exists) {
        if (g_iniLoadedOnce == 0 || g_lastFileSize != 0xFFFFFFFE) {
            InterlockedIncrement(&g_cfgSeq);
            g_cfg.enabled     = 0;
            g_cfg.shape       = SHAPE_CIRCLE;
            g_cfg.leftAntiDz  = 0.0f;
            g_cfg.leftBuffer  = 0.0f;
            g_cfg.rightAntiDz = 0.0f;
            g_cfg.rightBuffer = 0.0f;
            g_cfg.logEnabled  = 0;
            InterlockedIncrement(&g_cfgSeq);
            g_lastFileSize    = 0xFFFFFFFE;
        }
        if (curGen >= 0) InterlockedExchange(&g_lastConfigGen, curGen);
        InterlockedExchange(&g_iniLoadedOnce, 1);
        ReleaseSRWLockExclusive(&g_cfgLock);
        return;
    }

    if (force || genChanged || g_iniLoadedOnce == 0 ||
        fad.ftLastWriteTime.dwLowDateTime != g_lastWriteTime.dwLowDateTime ||
        fad.ftLastWriteTime.dwHighDateTime != g_lastWriteTime.dwHighDateTime ||
        fad.nFileSizeLow != g_lastFileSize) {

        g_lastWriteTime = fad.ftLastWriteTime;
        g_lastFileSize  = fad.nFileSizeLow;

        int enabled = (int)GetPrivateProfileIntW(L"AntiDeadzone", L"Enabled", 1, g_iniPath);
        int logEn   = (int)GetPrivateProfileIntW(L"AntiDeadzone", L"Log", 0, g_iniPath);
        wchar_t shapeBuf[32] = {};
        GetPrivateProfileStringW(L"AntiDeadzone", L"Shape", L"circle", shapeBuf, 32, g_iniPath);
        int shape = SHAPE_CIRCLE;
        if (_wcsicmp(shapeBuf, L"cross") == 0) shape = SHAPE_CROSS;
        else if (_wcsicmp(shapeBuf, L"square") == 0) shape = SHAPE_SQUARE;

        float lAd  = ReadIniPercent(L"LeftAntiDeadzone", L"0.0");
        float lBuf = ReadIniPercent(L"LeftBuffer", L"0.0");
        float rAd  = ReadIniPercent(L"RightAntiDeadzone", L"0.0");
        float rBuf = ReadIniPercent(L"RightBuffer", L"0.0");

        InterlockedIncrement(&g_cfgSeq);
        g_cfg.enabled     = enabled ? 1 : 0;
        g_cfg.shape       = shape;
        g_cfg.leftAntiDz  = lAd  / 100.0f;
        g_cfg.leftBuffer  = lBuf / 100.0f;
        g_cfg.rightAntiDz = rAd  / 100.0f;
        g_cfg.rightBuffer = rBuf / 100.0f;
        g_cfg.logEnabled  = logEn ? 1 : 0;
        InterlockedIncrement(&g_cfgSeq);

        if (g_cfg.logEnabled) {
            wchar_t msg[256];
            _snwprintf_s(msg, _countof(msg), _TRUNCATE,
                         L"[AntiDeadzone.DInput8] Loaded config: enabled=%d shape=%s L=%.1f%% (buf %.1f%%) R=%.1f%% (buf %.1f%%)",
                         g_cfg.enabled, shapeBuf, lAd, lBuf, rAd, rBuf);
            WriteLog(msg);
        }
    }
    if (curGen >= 0) InterlockedExchange(&g_lastConfigGen, curGen);
    InterlockedExchange(&g_iniLoadedOnce, 1);
    ReleaseSRWLockExclusive(&g_cfgLock);
}

static double SteamRemapValClampedD(double val, double a, double b, double c, double d) {
    if (a == b) return val >= b ? d : c;
    double cVal = ClampD((val - a) / (b - a), 0.0, 1.0);
    return c + (d - c) * cVal;
}

static void ApplySteamAntiDeadzoneD(double* pX, double* pY, double antiDz, double buffer, int shape) {
    if (antiDz <= 0.0) return;

    double x = ClampD(*pX, -1.0, 1.0);
    double y = ClampD(*pY, -1.0, 1.0);

    if (shape == SHAPE_CIRCLE) {
        double mag = sqrt(x * x + y * y);
        if (mag <= 0.0 || mag < buffer) {
            *pX = 0.0;
            *pY = 0.0;
            return;
        }
        double dirX   = x / mag;
        double dirY   = y / mag;
        double newMag = SteamRemapValClampedD(antiDz + mag, antiDz, antiDz + 1.0, antiDz, 1.0);
        *pX = ClampD(dirX * newMag, -1.0, 1.0);
        *pY = ClampD(dirY * newMag, -1.0, 1.0);
    } else {
        double* axes[2] = { &x, &y };
        double* outs[2] = { pX, pY };
        for (int i = 0; i < 2; ++i) {
            double v = *axes[i];
            if (fabs(v) <= buffer) {
                *outs[i] = 0.0;
                continue;
            }
            double shifted = v;
            if (v < 0.0) shifted -= antiDz;
            else if (v > 0.0) shifted += antiDz;
            bool negative = (shifted < 0.0);
            double newMag = SteamRemapValClampedD(fabs(shifted), antiDz, antiDz + 1.0, antiDz, 1.0);
            if (negative) newMag = -newMag;
            *outs[i] = ClampD(newMag, -1.0, 1.0);
        }
    }
}

// --- DirectInput 8 Forwarding & COM Vtable Hooks ---

typedef HRESULT        (WINAPI *PFN_DirectInput8Create)(HINSTANCE, DWORD, REFIID, LPVOID*, LPUNKNOWN);
typedef HRESULT        (WINAPI *PFN_DllCanUnloadNow)();
typedef HRESULT        (WINAPI *PFN_DllGetClassObject)(REFCLSID, REFIID, LPVOID*);
typedef HRESULT        (WINAPI *PFN_DllRegisterServer)();
typedef HRESULT        (WINAPI *PFN_DllUnregisterServer)();
typedef LPCDIDATAFORMAT (WINAPI *PFN_GetdfDIJoystick)();

typedef HRESULT (STDMETHODCALLTYPE *PFN_CfCreateInstance)(void*, LPUNKNOWN, REFIID, LPVOID*);
typedef HRESULT (STDMETHODCALLTYPE *PFN_DiCreateDevice)(void*, REFGUID, void**, LPUNKNOWN);
typedef ULONG   (STDMETHODCALLTYPE *PFN_DevRelease)(void*);
typedef HRESULT (STDMETHODCALLTYPE *PFN_DevSetProperty)(void*, REFGUID, LPCDIPROPHEADER);
typedef HRESULT (STDMETHODCALLTYPE *PFN_DevGetDeviceState)(void*, DWORD, LPVOID);

static const GUID kIID_IClassFactory = {
    0x00000001u, 0x0000u, 0x0000u, { 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 }
};

struct DiCfEntry {
    void**               vtbl;
    PFN_CfCreateInstance orig;
};

struct DiAxisRange {
    LONG minVal;
    LONG maxVal;
};

// Order: 0=lX, 1=lY, 2=lZ, 3=lRx, 4=lRy, 5=lRz
static const DWORD kDiAxisOffsets[6] = {
    DIJOFS_X, DIJOFS_Y, DIJOFS_Z, DIJOFS_RX, DIJOFS_RY, DIJOFS_RZ
};

struct DiCreateEntry {
    void**             vtbl;
    PFN_DiCreateDevice orig;
    bool               isUnicode;
};

struct DiDevVtblEntry {
    void**                vtbl;
    PFN_DevRelease        origRelease;
    PFN_DevSetProperty    origSetProperty;
    PFN_DevGetDeviceState origGetDeviceState;
};

struct DiDeviceRecord {
    void*       device;
    bool        isSony;
    bool        isUnicode;
    bool        rangeQueried;
    bool        axisExplicit[6];
    bool        active;
    DiAxisRange axes[6];
};

static INIT_ONCE g_diInit = INIT_ONCE_STATIC_INIT;
static HMODULE   g_realDi = NULL;

static PFN_DirectInput8Create  g_pDirectInput8Create  = NULL;
static PFN_DllCanUnloadNow     g_pDllCanUnloadNow     = NULL;
static PFN_DllGetClassObject   g_pDllGetClassObject   = NULL;
static PFN_DllRegisterServer   g_pDllRegisterServer   = NULL;
static PFN_DllUnregisterServer g_pDllUnregisterServer = NULL;
static PFN_GetdfDIJoystick     g_pGetdfDIJoystick     = NULL;

static SRWLOCK        g_diLock            = SRWLOCK_INIT;
static DiCfEntry      g_cfEntries[8]      = {};
static unsigned       g_cfCount           = 0;
static DiCreateEntry  g_createEntries[8]  = {};
static unsigned       g_createCount       = 0;
static DiDevVtblEntry g_devVtblEntries[8] = {};
static unsigned       g_devVtblCount      = 0;
static DiDeviceRecord g_devices[64]       = {};
static volatile LONG  g_devicesHighWater  = 0;
static volatile LONG  g_devicesActiveCount = 0;
static volatile LONG  g_loggedDiHit       = 0;

static void RebuildDiDeviceHighWaterLocked() {
    LONG hw = 0;
    LONG count = 0;
    for (unsigned i = 0; i < _countof(g_devices); ++i) {
        if (g_devices[i].active) {
            hw = (LONG)(i + 1);
            count++;
        }
    }
    g_devicesHighWater = hw;
    g_devicesActiveCount = count;
}

static FARPROC ResolveDiWithFallback(HMODULE primary, HMODULE fallback, const char* name) {
    FARPROC p = primary ? GetProcAddress(primary, name) : NULL;
    if (!p && fallback && fallback != primary) {
        p = GetProcAddress(fallback, name);
    }
    return p;
}

static BOOL CALLBACK LoadRealDInput8(PINIT_ONCE, PVOID, PVOID*) {
    wchar_t candidate[MAX_PATH] = {};
    HMODULE hSysDi = NULL;
    bool usedOriginal = false;
    if (g_dllDir[0]) {
        _snwprintf_s(candidate, _countof(candidate), _TRUNCATE, L"%s\\dinput8.dll.original", g_dllDir);
        WIN32_FILE_ATTRIBUTE_DATA fad = {};
        if (GetFileAttributesExW(candidate, GetFileExInfoStandard, &fad) &&
            (fad.nFileSizeLow > 0 || fad.nFileSizeHigh > 0)) {
            g_realDi = LoadLibraryExW(candidate, NULL, LOAD_WITH_ALTERED_SEARCH_PATH);
            if (!g_realDi) g_realDi = LoadLibraryW(candidate);
            usedOriginal = (g_realDi != NULL);
        }
    }
    if (!g_realDi || usedOriginal) {
        wchar_t sysDir[MAX_PATH] = {};
        if (GetSystemDirectoryW(sysDir, MAX_PATH) > 0) {
            _snwprintf_s(candidate, _countof(candidate), _TRUNCATE, L"%s\\dinput8.dll", sysDir);
            hSysDi = LoadLibraryW(candidate);
            if (!g_realDi) g_realDi = hSysDi;
        }
    }
    if (g_realDi) {
        g_pDirectInput8Create  = (PFN_DirectInput8Create)ResolveDiWithFallback(g_realDi, hSysDi, "DirectInput8Create");
        g_pDllCanUnloadNow     = (PFN_DllCanUnloadNow)ResolveDiWithFallback(g_realDi, hSysDi, "DllCanUnloadNow");
        g_pDllGetClassObject   = (PFN_DllGetClassObject)ResolveDiWithFallback(g_realDi, hSysDi, "DllGetClassObject");
        g_pDllRegisterServer   = (PFN_DllRegisterServer)ResolveDiWithFallback(g_realDi, hSysDi, "DllRegisterServer");
        g_pDllUnregisterServer = (PFN_DllUnregisterServer)ResolveDiWithFallback(g_realDi, hSysDi, "DllUnregisterServer");
        g_pGetdfDIJoystick     = (PFN_GetdfDIJoystick)ResolveDiWithFallback(g_realDi, hSysDi, "GetdfDIJoystick");
    }
    return TRUE;
}

static void EnsureDInput8() {
    InitOnceExecuteOnce(&g_diInit, LoadRealDInput8, NULL, NULL);
}

static inline LONG AxisMidpoint(const DiAxisRange& r) {
    return (LONG)floor(((double)r.minVal + (double)r.maxVal) * 0.5 + 0.5);
}

static void TransformDiAxisPair(
    LONG& rawX, LONG& rawY,
    const DiAxisRange& rx, const DiAxisRange& ry,
    float antiDz, float buffer, int shape)
{
    if (antiDz <= 0.0f) return;
    if (rx.maxVal <= rx.minVal || ry.maxVal <= ry.minVal) return;
    const LONG centerX = AxisMidpoint(rx);
    const LONG centerY = AxisMidpoint(ry);
    const double negX = (double)centerX - (double)rx.minVal;
    const double posX = (double)rx.maxVal - (double)centerX;
    const double negY = (double)centerY - (double)ry.minVal;
    const double posY = (double)ry.maxVal - (double)centerY;
    if (negX <= 0.0 || posX <= 0.0 || negY <= 0.0 || posY <= 0.0) return;

    double nx = (rawX == centerX) ? 0.0
        : (rawX < centerX ? ClampD(((double)rawX - (double)centerX) / negX, -1.0, 0.0)
                          : ClampD(((double)rawX - (double)centerX) / posX,  0.0, 1.0));
    double ny = (rawY == centerY) ? 0.0
        : (rawY < centerY ? ClampD(((double)rawY - (double)centerY) / negY, -1.0, 0.0)
                          : ClampD(((double)rawY - (double)centerY) / posY,  0.0, 1.0));
    ApplySteamAntiDeadzoneD(&nx, &ny, (double)antiDz, (double)buffer, shape);
    rawX = (nx == 0.0) ? centerX
        : (LONG)ClampD(floor((double)centerX + nx * (nx < 0.0 ? negX : posX) + 0.5),
                       (double)rx.minVal, (double)rx.maxVal);
    rawY = (ny == 0.0) ? centerY
        : (LONG)ClampD(floor((double)centerY + ny * (ny < 0.0 ? negY : posY) + 0.5),
                       (double)ry.minVal, (double)ry.maxVal);
}

static void TransformDInputState(
    DWORD cbData, LPVOID lpvData,
    bool isSony, const DiAxisRange axes[6],
    const AntiDeadzoneConfig& cfg, LONG blockMask)
{
    if (!lpvData || (cbData != sizeof(DIJOYSTATE) && cbData != sizeof(DIJOYSTATE2))) return;
    if (blockMask == 0 && (!cfg.enabled || (cfg.leftAntiDz <= 0.0f && cfg.rightAntiDz <= 0.0f))) return;

    // DIJOYSTATE2 begins with the exact same fields as DIJOYSTATE.
    DIJOYSTATE* js = (DIJOYSTATE*)lpvData;

    if (blockMask & 0x01) {
        js->lX  = AxisMidpoint(axes[0]);
        js->lY  = AxisMidpoint(axes[1]);
        js->lZ  = AxisMidpoint(axes[2]);
        js->lRx = isSony ? axes[3].minVal : AxisMidpoint(axes[3]);
        js->lRy = isSony ? axes[4].minVal : AxisMidpoint(axes[4]);
        js->lRz = AxisMidpoint(axes[5]);
        js->rglSlider[0] = 0;
        js->rglSlider[1] = 0;
        for (int i = 0; i < 4; ++i) js->rgdwPOV[i] = 0xFFFFFFFFu;
        memset(js->rgbButtons, 0, sizeof(js->rgbButtons));
        if (cbData == sizeof(DIJOYSTATE2)) {
            DIJOYSTATE2* js2 = (DIJOYSTATE2*)lpvData;
            memset(js2->rgbButtons, 0, sizeof(js2->rgbButtons));
        }
        return;
    }

    if (blockMask & 0x02) {
        for (int i = 0; i < 4; ++i) js->rgdwPOV[i] = 0xFFFFFFFFu;
        memset(js->rgbButtons, 0, sizeof(js->rgbButtons));
        if (cbData == sizeof(DIJOYSTATE2)) {
            DIJOYSTATE2* js2 = (DIJOYSTATE2*)lpvData;
            memset(js2->rgbButtons, 0, sizeof(js2->rgbButtons));
        }
        if (isSony) {
            // Sony DS4/DualSense use Rx/Ry as L2/R2 analog triggers
            js->lRx = axes[3].minVal;
            js->lRy = axes[4].minVal;
        } else {
            // Xbox/generic DirectInput combine LT/RT on lZ (neutral = midpoint)
            js->lZ = AxisMidpoint(axes[2]);
        }
    }

    if (cfg.enabled) {
        TransformDiAxisPair(js->lX, js->lY, axes[0], axes[1], cfg.leftAntiDz, cfg.leftBuffer, cfg.shape);
        if (isSony) {
            TransformDiAxisPair(js->lZ, js->lRz, axes[2], axes[5], cfg.rightAntiDz, cfg.rightBuffer, cfg.shape);
        } else {
            TransformDiAxisPair(js->lRx, js->lRy, axes[3], axes[4], cfg.rightAntiDz, cfg.rightBuffer, cfg.shape);
        }
    }
}

static bool IsSupportedGamepadDevice(void* device, bool isUnicode) {
    if (isUnicode) {
        DIDEVICEINSTANCEW info = {};
        info.dwSize = sizeof(info);
        if (FAILED(((IDirectInputDevice8W*)device)->GetDeviceInfo(&info))) return false;
        BYTE devType = LOBYTE(info.dwDevType);
        return devType == DI8DEVTYPE_GAMEPAD || devType == DI8DEVTYPE_JOYSTICK;
    }
    DIDEVICEINSTANCEA info = {};
    info.dwSize = sizeof(info);
    if (FAILED(((IDirectInputDevice8A*)device)->GetDeviceInfo(&info))) return false;
    BYTE devType = LOBYTE(info.dwDevType);
    return devType == DI8DEVTYPE_GAMEPAD || devType == DI8DEVTYPE_JOYSTICK;
}

static bool QueryDeviceVidPid(void* device, bool isUnicode) {
    DIPROPDWORD vidpid = {};
    vidpid.diph.dwSize       = sizeof(vidpid);
    vidpid.diph.dwHeaderSize = sizeof(DIPROPHEADER);
    vidpid.diph.dwObj        = 0;
    vidpid.diph.dwHow        = DIPH_DEVICE;
    HRESULT hr = isUnicode
        ? ((IDirectInputDevice8W*)device)->GetProperty(DIPROP_VIDPID, &vidpid.diph)
        : ((IDirectInputDevice8A*)device)->GetProperty(DIPROP_VIDPID, &vidpid.diph);
    return SUCCEEDED(hr) && (LOWORD(vidpid.dwData) == 0x054Cu);
}

static void QueryDeviceAxisRanges(void* device, bool isUnicode, DiAxisRange axes[6], const bool axisExplicit[6]) {
    auto getProp = [&](REFGUID prop, LPDIPROPHEADER hdr) -> HRESULT {
        return isUnicode
            ? ((IDirectInputDevice8W*)device)->GetProperty(prop, hdr)
            : ((IDirectInputDevice8A*)device)->GetProperty(prop, hdr);
    };
    for (int i = 0; i < 6; ++i) {
        if (axisExplicit[i]) continue;
        DIPROPRANGE range = {};
        range.diph.dwSize       = sizeof(range);
        range.diph.dwHeaderSize = sizeof(DIPROPHEADER);
        range.diph.dwObj        = kDiAxisOffsets[i];
        range.diph.dwHow        = DIPH_BYOFFSET;
        if (SUCCEEDED(getProp(DIPROP_RANGE, &range.diph)) && range.lMax > range.lMin) {
            axes[i].minVal = range.lMin;
            axes[i].maxVal = range.lMax;
        }
    }
}

static DiDevVtblEntry FindDevVtbl(void** vtbl) {
    AcquireSRWLockShared(&g_diLock);
    for (unsigned i = 0; i < g_devVtblCount; ++i) {
        if (g_devVtblEntries[i].vtbl == vtbl) {
            DiDevVtblEntry e = g_devVtblEntries[i];
            ReleaseSRWLockShared(&g_diLock);
            return e;
        }
    }
    ReleaseSRWLockShared(&g_diLock);
    return {};
}

static ULONG STDMETHODCALLTYPE Hook_DevRelease(void* device) {
    DiDevVtblEntry v = FindDevVtbl(*(void***)device);
    if (!v.origRelease) return 0;
    ULONG refs = v.origRelease(device);
    if (refs == 0) {
        AcquireSRWLockExclusive(&g_diLock);
        unsigned hw = (unsigned)ReadAtomic32(&g_devicesHighWater);
        bool removed = false;
        for (unsigned i = 0; i < hw; ++i) {
            if (g_devices[i].active && g_devices[i].device == device) {
                g_devices[i].active = false;
                g_devices[i].device = NULL;
                removed = true;
                break;
            }
        }
        if (removed) RebuildDiDeviceHighWaterLocked();
        ReleaseSRWLockExclusive(&g_diLock);
    }
    return refs;
}

static HRESULT STDMETHODCALLTYPE Hook_DevSetProperty(void* device, REFGUID rguidProp, LPCDIPROPHEADER pdiph) {
    DiDevVtblEntry v = FindDevVtbl(*(void***)device);
    if (!v.origSetProperty) return E_UNEXPECTED;
    HRESULT hr = v.origSetProperty(device, rguidProp, pdiph);
    // DIPROP_* constants (e.g., DIPROP_RANGE = MAKEDIPROP(4)) are integer pseudo-pointers, never dereference with IsEqualGUID!
    if (SUCCEEDED(hr) && pdiph && (&rguidProp == &DIPROP_RANGE) && pdiph->dwSize >= sizeof(DIPROPRANGE)) {
        const DIPROPRANGE* pr = (const DIPROPRANGE*)pdiph;
        if (pr->lMax > pr->lMin) {
            AcquireSRWLockExclusive(&g_diLock);
            unsigned hw = (unsigned)ReadAtomic32(&g_devicesHighWater);
            for (unsigned i = 0; i < hw; ++i) {
                if (!g_devices[i].active || g_devices[i].device != device) continue;
                if (pr->diph.dwHow == DIPH_DEVICE) {
                    for (int a = 0; a < 6; ++a) {
                        g_devices[i].axes[a].minVal = pr->lMin;
                        g_devices[i].axes[a].maxVal = pr->lMax;
                        g_devices[i].axisExplicit[a] = true;
                    }
                    g_devices[i].rangeQueried = true;
                } else if (pr->diph.dwHow == DIPH_BYOFFSET) {
                    for (int a = 0; a < 6; ++a) {
                        if (kDiAxisOffsets[a] == pr->diph.dwObj) {
                            g_devices[i].axes[a].minVal = pr->lMin;
                            g_devices[i].axes[a].maxVal = pr->lMax;
                            g_devices[i].axisExplicit[a] = true;
                            break;
                        }
                    }
                } else {
                    // e.g. DIPH_BYID from EnumObjectsCallback: trigger a one-shot re-query on next GetDeviceState.
                    g_devices[i].rangeQueried = false;
                    memset(g_devices[i].axisExplicit, 0, sizeof(g_devices[i].axisExplicit));
                }
                break;
            }
            ReleaseSRWLockExclusive(&g_diLock);
        }
    }
    return hr;
}

static HRESULT STDMETHODCALLTYPE Hook_DevGetDeviceState(void* device, DWORD cbData, LPVOID lpvData) {
    DiDevVtblEntry v = FindDevVtbl(*(void***)device);
    if (!v.origGetDeviceState) return E_UNEXPECTED;

    static __declspec(thread) int t_nested = 0;
    if (t_nested > 0) return v.origGetDeviceState(device, cbData, lpvData);
    t_nested++;
    HRESULT hr = v.origGetDeviceState(device, cbData, lpvData);
    t_nested--;
    if (FAILED(hr) || !lpvData || (cbData != sizeof(DIJOYSTATE) && cbData != sizeof(DIJOYSTATE2))) {
        return hr;
    }

    if (ReadAtomic32(&g_devicesActiveCount) == 0) return hr;

    bool tracked      = false;
    bool isSony       = false;
    bool isUnicode    = false;
    bool needQuery    = false;
    bool explicitMask[6] = {};
    DiAxisRange axes[6]  = {};
    AcquireSRWLockShared(&g_diLock);
    unsigned hw = (unsigned)ReadAtomic32(&g_devicesHighWater);
    for (unsigned i = 0; i < hw; ++i) {
        if (g_devices[i].active && g_devices[i].device == device) {
            tracked   = true;
            isSony    = g_devices[i].isSony;
            isUnicode = g_devices[i].isUnicode;
            needQuery = !g_devices[i].rangeQueried;
            memcpy(axes, g_devices[i].axes, sizeof(axes));
            memcpy(explicitMask, g_devices[i].axisExplicit, sizeof(explicitMask));
            break;
        }
    }
    ReleaseSRWLockShared(&g_diLock);
    if (!tracked) return hr;

    // One-shot lazy query after SetDataFormat has actually run -> zero GetProperty calls on subsequent polls.
    if (needQuery) {
        QueryDeviceAxisRanges(device, isUnicode, axes, explicitMask);
        AcquireSRWLockExclusive(&g_diLock);
        unsigned hw2 = (unsigned)ReadAtomic32(&g_devicesHighWater);
        for (unsigned i = 0; i < hw2; ++i) {
            if (g_devices[i].active && g_devices[i].device == device) {
                for (int a = 0; a < 6; ++a) {
                    if (!g_devices[i].axisExplicit[a]) {
                        g_devices[i].axes[a] = axes[a];
                    } else {
                        axes[a] = g_devices[i].axes[a];
                    }
                }
                g_devices[i].rangeQueried = true;
                break;
            }
        }
        ReleaseSRWLockExclusive(&g_diLock);
    }

    LONG blockMask = GetOverlayBlockMask();
    ReloadConfigIfNeeded(false);
    AntiDeadzoneConfig cfg = GetEffectiveConfig();

    TransformDInputState(cbData, lpvData, isSony, axes, cfg, blockMask);

    if (InterlockedCompareExchange(&g_loggedDiHit, 1, 0) == 0 && cfg.logEnabled) {
        wchar_t msg[192];
        _snwprintf_s(msg, _countof(msg), _TRUNCATE,
                     L"[AntiDeadzone.DInput8] GetDeviceState active (sony=%d cb=%u rangeX=[%ld..%ld])",
                     isSony ? 1 : 0, (unsigned)cbData, axes[0].minVal, axes[0].maxVal);
        WriteLog(msg);
    }
    return hr;
}

static bool PatchVtblSlot(void** slot, void* replacement, void** outOrig) {
    if (!slot || !replacement) return false;
    void* original = *slot;
    if (!original || original == replacement) return false;
    DWORD prev = 0;
    if (!VirtualProtect(slot, sizeof(*slot), PAGE_READWRITE, &prev)) return false;
    bool ok = (InterlockedCompareExchangePointer(slot, replacement, original) == original);
    VirtualProtect(slot, sizeof(*slot), prev, &prev);
    if (ok && outOrig) *outOrig = original;
    return ok;
}

static void AttachDInputDevice(void* device, bool isUnicode) {
    if (!device) return;
    if (!IsSupportedGamepadDevice(device, isUnicode)) return;

    DiAxisRange axes[6] = {};
    for (int i = 0; i < 6; ++i) {
        axes[i].minVal = 0;
        axes[i].maxVal = 65535;
    }
    bool isSony = QueryDeviceVidPid(device, isUnicode);

    void** vtbl = *(void***)device;
    AcquireSRWLockExclusive(&g_diLock);

    int existing = -1;
    int freeSlot = -1;
    for (unsigned i = 0; i < _countof(g_devices); ++i) {
        if (g_devices[i].active && g_devices[i].device == device) {
            existing = (int)i;
            break;
        }
        if (freeSlot < 0 && !g_devices[i].active) {
            freeSlot = (int)i;
        }
    }
    int slotIdx = (existing >= 0) ? existing : freeSlot;
    if (slotIdx >= 0) {
        g_devices[slotIdx].device       = device;
        g_devices[slotIdx].isSony       = isSony;
        g_devices[slotIdx].isUnicode    = isUnicode;
        g_devices[slotIdx].rangeQueried = false;
        g_devices[slotIdx].active       = true;
        memset(g_devices[slotIdx].axisExplicit, 0, sizeof(g_devices[slotIdx].axisExplicit));
        memcpy(g_devices[slotIdx].axes, axes, sizeof(axes));
        RebuildDiDeviceHighWaterLocked();
    }

    bool seenVtbl = false;
    for (unsigned i = 0; i < g_devVtblCount; ++i) {
        if (g_devVtblEntries[i].vtbl == vtbl) {
            seenVtbl = true;
            break;
        }
    }
    if (!seenVtbl && g_devVtblCount < _countof(g_devVtblEntries)) {
        void* origRel = NULL;
        void* origSet = NULL;
        void* origGet = NULL;
        PatchVtblSlot(&vtbl[9], (void*)&Hook_DevGetDeviceState, &origGet);
        if (origGet) {
            PatchVtblSlot(&vtbl[2], (void*)&Hook_DevRelease, &origRel);
            PatchVtblSlot(&vtbl[6], (void*)&Hook_DevSetProperty, &origSet);
            g_devVtblEntries[g_devVtblCount].vtbl               = vtbl;
            g_devVtblEntries[g_devVtblCount].origRelease        = (PFN_DevRelease)origRel;
            g_devVtblEntries[g_devVtblCount].origSetProperty    = (PFN_DevSetProperty)origSet;
            g_devVtblEntries[g_devVtblCount].origGetDeviceState = (PFN_DevGetDeviceState)origGet;
            g_devVtblCount++;
        }
    }
    ReleaseSRWLockExclusive(&g_diLock);
}

static HRESULT STDMETHODCALLTYPE Hook_DiCreateDevice(void* di, REFGUID rguid, void** outDevice, LPUNKNOWN outer) {
    void** vtbl = *(void***)di;
    PFN_DiCreateDevice orig = NULL;
    bool isUnicode = false;
    AcquireSRWLockShared(&g_diLock);
    for (unsigned i = 0; i < g_createCount; ++i) {
        if (g_createEntries[i].vtbl == vtbl) {
            orig = g_createEntries[i].orig;
            isUnicode = g_createEntries[i].isUnicode;
            break;
        }
    }
    ReleaseSRWLockShared(&g_diLock);
    if (!orig) return E_UNEXPECTED;

    HRESULT hr = orig(di, rguid, outDevice, outer);
    if (SUCCEEDED(hr) && outDevice && *outDevice &&
        !IsEqualGUID(rguid, GUID_SysKeyboard) && !IsEqualGUID(rguid, GUID_SysMouse)) {
        AttachDInputDevice(*outDevice, isUnicode);
    }
    return hr;
}

static void AttachDirectInput(void* di, bool isUnicode) {
    if (!di) return;
    PinSelfOnce();
    void** vtbl = *(void***)di;
    AcquireSRWLockExclusive(&g_diLock);
    for (unsigned i = 0; i < g_createCount; ++i) {
        if (g_createEntries[i].vtbl == vtbl) {
            ReleaseSRWLockExclusive(&g_diLock);
            return;
        }
    }
    if (g_createCount < _countof(g_createEntries)) {
        void* orig = NULL;
        if (PatchVtblSlot(&vtbl[3], (void*)&Hook_DiCreateDevice, &orig) && orig) {
            g_createEntries[g_createCount].vtbl      = vtbl;
            g_createEntries[g_createCount].orig      = (PFN_DiCreateDevice)orig;
            g_createEntries[g_createCount].isUnicode = isUnicode;
            g_createCount++;
        }
    }
    ReleaseSRWLockExclusive(&g_diLock);
}

static HRESULT STDMETHODCALLTYPE Hook_CfCreateInstance(void* cf, LPUNKNOWN pUnkOuter, REFIID riid, LPVOID* ppvObject) {
    void** vtbl = *(void***)cf;
    PFN_CfCreateInstance orig = NULL;
    AcquireSRWLockShared(&g_diLock);
    for (unsigned i = 0; i < g_cfCount; ++i) {
        if (g_cfEntries[i].vtbl == vtbl) {
            orig = g_cfEntries[i].orig;
            break;
        }
    }
    ReleaseSRWLockShared(&g_diLock);
    if (!orig) return E_UNEXPECTED;

    HRESULT hr = orig(cf, pUnkOuter, riid, ppvObject);
    if (SUCCEEDED(hr) && ppvObject && *ppvObject) {
        bool isW = IsEqualGUID(riid, IID_IDirectInput8W) != 0;
        bool isA = IsEqualGUID(riid, IID_IDirectInput8A) != 0;
        if (isW || isA) {
            AttachDirectInput(*ppvObject, isW);
        }
    }
    return hr;
}

static void AttachClassFactory(void* factory) {
    if (!factory) return;
    PinSelfOnce();
    void** vtbl = *(void***)factory;
    AcquireSRWLockExclusive(&g_diLock);
    for (unsigned i = 0; i < g_cfCount; ++i) {
        if (g_cfEntries[i].vtbl == vtbl) {
            ReleaseSRWLockExclusive(&g_diLock);
            return;
        }
    }
    if (g_cfCount < _countof(g_cfEntries)) {
        void* orig = NULL;
        if (PatchVtblSlot(&vtbl[3], (void*)&Hook_CfCreateInstance, &orig) && orig) {
            g_cfEntries[g_cfCount].vtbl = vtbl;
            g_cfEntries[g_cfCount].orig = (PFN_CfCreateInstance)orig;
            g_cfCount++;
        }
    }
    ReleaseSRWLockExclusive(&g_diLock);
}

static DWORD WINAPI EagerOriginalThread(LPVOID) {
    EnsureDInput8();
    ReloadConfigIfNeeded(true);
    return 0;
}

extern "C" {

HRESULT WINAPI DirectInput8Create(HINSTANCE hinst, DWORD dwVersion, REFIID riidltf, LPVOID* ppvOut, LPUNKNOWN punkOuter) {
    EnsureDInput8();
    if (!g_pDirectInput8Create) return E_FAIL;
    HRESULT hr = g_pDirectInput8Create(hinst, dwVersion, riidltf, ppvOut, punkOuter);
    if (SUCCEEDED(hr) && ppvOut && *ppvOut) {
        bool isW = IsEqualGUID(riidltf, IID_IDirectInput8W) != 0;
        bool isA = IsEqualGUID(riidltf, IID_IDirectInput8A) != 0;
        if (isW || isA) {
            AttachDirectInput(*ppvOut, isW);
        }
    }
    return hr;
}

HRESULT WINAPI DllCanUnloadNow() {
    EnsureDInput8();
    return g_pDllCanUnloadNow ? g_pDllCanUnloadNow() : S_FALSE;
}

HRESULT WINAPI DllGetClassObject(REFCLSID rclsid, REFIID riid, LPVOID* ppv) {
    EnsureDInput8();
    if (!g_pDllGetClassObject) return CLASS_E_CLASSNOTAVAILABLE;
    HRESULT hr = g_pDllGetClassObject(rclsid, riid, ppv);
    if (SUCCEEDED(hr) && ppv && *ppv &&
        IsEqualGUID(rclsid, CLSID_DirectInput8) && IsEqualGUID(riid, kIID_IClassFactory)) {
        AttachClassFactory(*ppv);
    }
    return hr;
}

HRESULT WINAPI DllRegisterServer() {
    EnsureDInput8();
    return g_pDllRegisterServer ? g_pDllRegisterServer() : E_FAIL;
}

HRESULT WINAPI DllUnregisterServer() {
    EnsureDInput8();
    return g_pDllUnregisterServer ? g_pDllUnregisterServer() : E_FAIL;
}

LPCDIDATAFORMAT WINAPI GetdfDIJoystick() {
    EnsureDInput8();
    return g_pGetdfDIJoystick ? g_pGetdfDIJoystick() : nullptr;
}

} // extern "C"

#ifndef ADZ_TESTS
BOOL APIENTRY DllMain(HMODULE hModule, DWORD reason, LPVOID lpvReserved) {
    if (reason == DLL_PROCESS_ATTACH) {
        DisableThreadLibraryCalls(hModule);
        wchar_t fullPath[MAX_PATH] = {};
        if (GetModuleFileNameW(hModule, fullPath, MAX_PATH) > 0) {
            wchar_t* slash = wcsrchr(fullPath, L'\\');
            if (slash) {
                size_t dirLen = (size_t)(slash - fullPath);
                if (dirLen < MAX_PATH) {
                    wcsncpy_s(g_dllDir, _countof(g_dllDir), fullPath, dirLen);
                    g_dllDir[dirLen] = L'\0';
                }
            }
            if (g_dllDir[0]) {
                _snwprintf_s(g_iniPath, _countof(g_iniPath), _TRUNCATE, L"%s\\antideadzone.ini", g_dllDir);
                _snwprintf_s(g_logPath, _countof(g_logPath), _TRUNCATE, L"%s\\antideadzone.log", g_dllDir);
            }
        }

        wchar_t exePath[MAX_PATH] = {};
        GetModuleFileNameW(NULL, exePath, MAX_PATH);
        const wchar_t* exeName = wcsrchr(exePath, L'\\');
        exeName = exeName ? exeName + 1 : exePath;
        if (_wcsicmp(exeName, L"Anti-Deadzone Manager.exe") == 0 ||
            _wcsicmp(exeName, L"AntiDeadzone.exe") == 0 ||
            _wcsicmp(exeName, L"UnityCrashHandler64.exe") == 0 ||
            _wcsicmp(exeName, L"UnityCrashHandler32.exe") == 0) {
            return TRUE;
        }

        // Eagerly initialize non-empty dinput8.dll.original mod loader (ASI loader, REFramework, etc.).
        if (g_dllDir[0]) {
            wchar_t origPath[MAX_PATH] = {};
            _snwprintf_s(origPath, _countof(origPath), _TRUNCATE, L"%s\\dinput8.dll.original", g_dllDir);
            WIN32_FILE_ATTRIBUTE_DATA fad = {};
            if (GetFileAttributesExW(origPath, GetFileExInfoStandard, &fad) &&
                (fad.nFileSizeLow > 0 || fad.nFileSizeHigh > 0)) {
                HANDLE hThread = CreateThread(NULL, 0, EagerOriginalThread, NULL, 0, NULL);
                if (hThread) CloseHandle(hThread);
            }
        }
    } else if (reason == DLL_PROCESS_DETACH && lpvReserved == NULL) {
        void* view = InterlockedExchangePointer((PVOID*)&g_pBlockFlag, NULL);
        if (view) UnmapViewOfFile(view);
        if (g_hBlockMap) { CloseHandle(g_hBlockMap); g_hBlockMap = NULL; }
    }
    return TRUE;
}
#endif
