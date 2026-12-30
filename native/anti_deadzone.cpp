// AntiDeadzone.dll â€” Per-game XInput proxy implementing Steam Input's exact
// Anti-Deadzone, Anti-Deadzone Buffer, and Deadzone Shape formula reverse-engineered
// from steamclient64.dll (CControllerModeJoystickMove, 0x1389AA7D6..0x1389AAB0B).
//
// Exports standard XInput functions plus undocumented ordinals 100-104 and 108.
// Chains to "<dllname>.original" in the same directory if present, otherwise to
// "<SystemDirectory>\<dllname>". Hot-reloads "antideadzone.ini" next to the DLL.

#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <intrin.h>
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <wchar.h>

#pragma pack(push, 1)
struct ADZ_XINPUT_GAMEPAD {
    WORD  wButtons;
    BYTE  bLeftTrigger;
    BYTE  bRightTrigger;
    SHORT sThumbLX;
    SHORT sThumbLY;
    SHORT sThumbRX;
    SHORT sThumbRY;
};

struct ADZ_XINPUT_STATE {
    DWORD              dwPacketNumber;
    ADZ_XINPUT_GAMEPAD Gamepad;
};

struct ADZ_XINPUT_STATE_EX {
    DWORD              dwPacketNumber;
    ADZ_XINPUT_GAMEPAD Gamepad;
    DWORD              dwPaddingReserved;
};
#pragma pack(pop)

enum RhiDeadzoneShape {
    SHAPE_CROSS  = 0,
    SHAPE_CIRCLE = 1,
    SHAPE_SQUARE = 2,
};

struct AntiDeadzoneConfig {
    int   enabled;
    int   shape;           // SHAPE_CROSS (0), SHAPE_CIRCLE (1), SHAPE_SQUARE (2)
    float leftAntiDz;      // 0..32767
    float leftBuffer;      // 0..32767
    float rightAntiDz;     // 0..32767
    float rightBuffer;     // 0..32767
    int   logEnabled;
};

// Function pointer typedefs
typedef DWORD (WINAPI *PFN_XInputGetState)(DWORD, ADZ_XINPUT_STATE*);
typedef DWORD (WINAPI *PFN_XInputSetState)(DWORD, void*);
typedef DWORD (WINAPI *PFN_XInputGetCapabilities)(DWORD, DWORD, void*);
typedef void  (WINAPI *PFN_XInputEnable)(BOOL);
typedef DWORD (WINAPI *PFN_XInputGetDSoundAudioDeviceGuids)(DWORD, void*, void*);
typedef DWORD (WINAPI *PFN_XInputGetBatteryInformation)(DWORD, BYTE, void*);
typedef DWORD (WINAPI *PFN_XInputGetKeystroke)(DWORD, DWORD, void*);
typedef DWORD (WINAPI *PFN_XInputGetAudioDeviceIds)(DWORD, LPWSTR, UINT*, LPWSTR, UINT*);
typedef DWORD (WINAPI *PFN_XInputGetStateEx)(DWORD, ADZ_XINPUT_STATE_EX*);
typedef DWORD (WINAPI *PFN_XInputWaitForGuideButton)(DWORD, DWORD, void*);
typedef DWORD (WINAPI *PFN_XInputCancelGuideButtonWait)(DWORD);
typedef DWORD (WINAPI *PFN_XInputPowerOffController)(DWORD);
typedef DWORD (WINAPI *PFN_XInputGetBaseBusInformation)(DWORD, void*);
typedef DWORD (WINAPI *PFN_XInputGetCapabilitiesEx)(DWORD, DWORD, DWORD, void*);

// Globals initialized safely before first XInput call
static HMODULE  g_hSelf = NULL;
static wchar_t  g_dllDir[MAX_PATH] = {};
static wchar_t  g_dllName[MAX_PATH] = {};
static wchar_t  g_iniPath[MAX_PATH] = {};
static wchar_t  g_logPath[MAX_PATH] = {};

static INIT_ONCE g_initOnce = INIT_ONCE_STATIC_INIT;
static HMODULE   g_realDll = NULL;

static PFN_XInputGetState                  g_pGetState = NULL;
static PFN_XInputSetState                  g_pSetState = NULL;
static PFN_XInputGetCapabilities           g_pGetCapabilities = NULL;
static PFN_XInputEnable                    g_pEnable = NULL;
static PFN_XInputGetDSoundAudioDeviceGuids g_pGetDSoundGuids = NULL;
static PFN_XInputGetBatteryInformation     g_pGetBatteryInfo = NULL;
static PFN_XInputGetKeystroke              g_pGetKeystroke = NULL;
static PFN_XInputGetAudioDeviceIds         g_pGetAudioDeviceIds = NULL;
static PFN_XInputGetStateEx                g_pGetStateEx = NULL;
static PFN_XInputWaitForGuideButton        g_pWaitForGuide = NULL;
static PFN_XInputCancelGuideButtonWait     g_pCancelGuideWait = NULL;
static PFN_XInputPowerOffController        g_pPowerOff = NULL;
static PFN_XInputGetBaseBusInformation     g_pGetBaseBusInfo = NULL;
static PFN_XInputGetCapabilitiesEx         g_pGetCapabilitiesEx = NULL;

static SRWLOCK            g_cfgLock = SRWLOCK_INIT;
static AntiDeadzoneConfig g_cfg = { 1, SHAPE_CIRCLE, 0.0f, 0.0f, 0.0f, 0.0f, 0 };
static volatile LONG      g_cfgSeq = 0;
static volatile LONG64    g_lastStatTick = 0;
static FILETIME           g_lastWriteTime = {};
static DWORD              g_lastFileSize = 0xFFFFFFFF;
static volatile LONG      g_iniLoadedOnce = 0;
static FILETIME           g_lastProfilesDirTime = {};
static BOOL               g_hasProfilesDirTime = FALSE;
static volatile LONG      g_lastConfigGen = -1;

// Shared memory flag set by Anti-Deadzone Manager (1 ns read, 0 disk I/O):
//   [0] = block_mode (0x01 Move Mode all blocked, 0x02 overlay open buttons/triggers blocked)
//   [1] = config_gen (incremented on every profile save/reset for instant 0 ms hot-reload)
static SRWLOCK            g_blockLock = SRWLOCK_INIT;
static HANDLE             g_hBlockMap = NULL;
static volatile LONG*     g_pBlockFlag = NULL;
static volatile LONG      g_hasConfigGen = 0;
static volatile LONG      g_hasLiveCfg = 0;
static volatile LONG64    g_lastBlockTryTick = 0;
static volatile LONG      g_blockRetryMs = 500;
static volatile LONG      g_selfPinned = 0;

static void PinSelfOnce() {
    if (InterlockedCompareExchange(&g_selfPinned, 1, 0) == 0) {
        HMODULE hPin = NULL;
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_PIN | GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
            (LPCWSTR)&PinSelfOnce,
            &hPin);
    }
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
    LONGLONG prev = (LONGLONG)ReadAtomic64(&g_lastBlockTryTick);
    if (now - prev < ReadAtomic32(&g_blockRetryMs)) return;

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

static void WriteLog(const wchar_t* msg) {
    HANDLE h = CreateFileW(g_logPath, FILE_APPEND_DATA, FILE_SHARE_READ | FILE_SHARE_WRITE,
                           NULL, OPEN_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE) return;
    DWORD written = 0;
    char buf[512];
    int n = WideCharToMultiByte(CP_UTF8, 0, msg, -1, buf, sizeof(buf) - 3, NULL, NULL);
    if (n > 1) {
        buf[n - 1] = '\r';
        buf[n] = '\n';
        WriteFile(h, buf, (DWORD)(n + 1), &written, NULL);
    }
    CloseHandle(h);
}

static float ClampF(float v, float lo, float hi) {
    if (v < lo) return lo;
    if (v > hi) return hi;
    return v;
}

// Locale-independent ASCII decimal parser so "19.5" never breaks under comma-decimal locales.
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

static void ResolveCentralIniPath(const wchar_t* dllDir, wchar_t* outPath, size_t outCap);
static void InitCentralMeta(const wchar_t* dllDir);
static BOOL     g_centralMetaInit = FALSE;
static wchar_t  g_cachedDataDir[MAX_PATH] = {};
static wchar_t  g_cachedProfilesDir[MAX_PATH] = {};
static uint32_t g_cachedDirHash = 0;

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
    ReadLivePreviewConfig(&cfg, 32767.0f);
    return cfg;
}

static void ReloadConfigIfNeeded(bool force) {
    LONG curGen = GetSharedConfigGen();
    LONG lastGen = g_lastConfigGen;
    bool genChanged = (curGen >= 0 && curGen != lastGen);
    if (!force && g_iniLoadedOnce != 0) {
        // When shared memory config_gen is mapped, rely purely on the atomic gen check
        // (zero GetFileAttributesExW / zero GetTickCount64 / zero exclusive SRWLOCK on game input thread).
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
        // Avoid wildcard FindFirstFileW scan every 500 ms for 0% default games:
        // only re-scan data\profiles\ when the folder's mtime changed or manager bumped config_gen.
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
            g_cfg.enabled = 0;
            g_cfg.shape = SHAPE_CIRCLE;
            g_cfg.leftAntiDz = 0.0f;
            g_cfg.leftBuffer = 0.0f;
            g_cfg.rightAntiDz = 0.0f;
            g_cfg.rightBuffer = 0.0f;
            g_cfg.logEnabled = 0;
            InterlockedIncrement(&g_cfgSeq);
            g_lastFileSize = 0xFFFFFFFE;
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
        g_lastFileSize = fad.nFileSizeLow;

        int enabled = (int)GetPrivateProfileIntW(L"AntiDeadzone", L"Enabled", 1, g_iniPath);
        int logEn   = (int)GetPrivateProfileIntW(L"AntiDeadzone", L"Log", 0, g_iniPath);

        wchar_t shapeBuf[32] = {};
        GetPrivateProfileStringW(L"AntiDeadzone", L"Shape", L"circle", shapeBuf, 32, g_iniPath);
        int shape = SHAPE_CIRCLE;
        if (_wcsicmp(shapeBuf, L"cross") == 0) shape = SHAPE_CROSS;
        else if (_wcsicmp(shapeBuf, L"square") == 0) shape = SHAPE_SQUARE;
        else shape = SHAPE_CIRCLE;

        float lAd  = ReadIniPercent(L"LeftAntiDeadzone", L"0.0");
        float lBuf = ReadIniPercent(L"LeftBuffer", L"0.0");
        float rAd  = ReadIniPercent(L"RightAntiDeadzone", L"0.0");
        float rBuf = ReadIniPercent(L"RightBuffer", L"0.0");

        InterlockedIncrement(&g_cfgSeq);
        g_cfg.enabled     = enabled ? 1 : 0;
        g_cfg.shape       = shape;
        g_cfg.leftAntiDz  = (lAd  / 100.0f) * 32767.0f;
        g_cfg.leftBuffer  = (lBuf / 100.0f) * 32767.0f;
        g_cfg.rightAntiDz = (rAd  / 100.0f) * 32767.0f;
        g_cfg.rightBuffer = (rBuf / 100.0f) * 32767.0f;
        g_cfg.logEnabled  = logEn ? 1 : 0;
        InterlockedIncrement(&g_cfgSeq);

        if (g_cfg.logEnabled) {
            wchar_t msg[256];
            _snwprintf_s(msg, _countof(msg), _TRUNCATE,
                         L"[AntiDeadzone] Loaded config: enabled=%d shape=%s L=%.1f%% (buf %.1f%%) R=%.1f%% (buf %.1f%%)",
                         g_cfg.enabled, shapeBuf, lAd, lBuf, rAd, rBuf);
            WriteLog(msg);
        }
    }
    if (curGen >= 0) InterlockedExchange(&g_lastConfigGen, curGen);
    InterlockedExchange(&g_iniLoadedOnce, 1);
    ReleaseSRWLockExclusive(&g_cfgLock);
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
    // For Xbox/MSIX games mounted through C:\Program Files\WindowsApps\..., resolve the
    // junction back to the real folder (e.g. C:\XboxGames\...) so the profile hash matches
    // what Anti-Deadzone Manager computes. Zero syscall cost on non-WindowsApps paths.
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
    // Backwards-compatible fallback: "<dllDir>\antideadzone.ini"
    _snwprintf_s(outPath, outCap, _TRUNCATE, L"%s\\antideadzone.ini", dllDir);
}

// Resolve an export directly from `hMod`'s in-memory PE export table so GetProcAddress
// hooks (e.g., Epic Online Services' EOSOVH-Win64-Shipping.dll) cannot redirect our
// backing-DLL lookup back into an overlay detour that wraps us (which causes infinite
// recursion / STATUS_STACK_OVERFLOW).
static FARPROC ResolveExportDirect(HMODULE hMod, const char* nameOrOrd) {
    if (!hMod || !nameOrOrd) return NULL;
    const uint8_t* base = (const uint8_t*)hMod;
    const IMAGE_DOS_HEADER* dos = (const IMAGE_DOS_HEADER*)base;
    if (dos->e_magic != IMAGE_DOS_SIGNATURE) return GetProcAddress(hMod, nameOrOrd);
    const IMAGE_NT_HEADERS* nt = (const IMAGE_NT_HEADERS*)(base + dos->e_lfanew);
    if (nt->Signature != IMAGE_NT_SIGNATURE) return GetProcAddress(hMod, nameOrOrd);
    const IMAGE_DATA_DIRECTORY& dir = nt->OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_EXPORT];
    if (!dir.VirtualAddress || !dir.Size) return NULL;

    const IMAGE_EXPORT_DIRECTORY* exp = (const IMAGE_EXPORT_DIRECTORY*)(base + dir.VirtualAddress);
    const DWORD* funcs = (const DWORD*)(base + exp->AddressOfFunctions);
    DWORD funcRva = 0;

    if (((uintptr_t)nameOrOrd >> 16) == 0) {
        // Lookup by ordinal
        DWORD ord = (DWORD)(uintptr_t)nameOrOrd;
        if (ord < exp->Base || ord >= exp->Base + exp->NumberOfFunctions) return NULL;
        funcRva = funcs[ord - exp->Base];
    } else {
        // Lookup by ASCII name
        const DWORD* names = (const DWORD*)(base + exp->AddressOfNames);
        const WORD*  ords  = (const WORD*)(base + exp->AddressOfNameOrdinals);
        for (DWORD i = 0; i < exp->NumberOfNames; ++i) {
            const char* expName = (const char*)(base + names[i]);
            if (strcmp(expName, nameOrOrd) == 0) {
                if (ords[i] < exp->NumberOfFunctions) {
                    funcRva = funcs[ords[i]];
                }
                break;
            }
        }
    }

    if (!funcRva) return NULL;
    // If forwarded export (points inside export directory), fall back to GetProcAddress.
    if (funcRva >= dir.VirtualAddress && funcRva < dir.VirtualAddress + dir.Size) {
        return GetProcAddress(hMod, nameOrOrd);
    }
    return (FARPROC)(base + funcRva);
}

static HMODULE LoadSystemXInput(wchar_t* outPath, size_t outCap) {
    wchar_t sysDir[MAX_PATH] = {};
    if (GetSystemDirectoryW(sysDir, MAX_PATH) == 0) return NULL;
    // Strip "_orig" suffix when chained behind wrappers like VISE (e.g. xinput1_3_orig.dll -> xinput1_3.dll).
    wchar_t baseName[MAX_PATH] = {};
    wcsncpy_s(baseName, _countof(baseName), g_dllName, _TRUNCATE);
    size_t blen = wcslen(baseName);
    if (blen > 9 && _wcsicmp(baseName + blen - 9, L"_orig.dll") == 0) {
        wcsncpy_s(baseName + blen - 9, _countof(baseName) - (blen - 9), L".dll", _TRUNCATE);
    }
    if (baseName[0]) {
        _snwprintf_s(outPath, outCap, _TRUNCATE, L"%s\\%s", sysDir, baseName);
        HMODULE h = LoadLibraryW(outPath);
        if (h) return h;
    }
    const wchar_t* fallbacks[] = { L"xinput1_4.dll", L"xinput1_3.dll", L"xinput9_1_0.dll" };
    for (int i = 0; i < 3; ++i) {
        _snwprintf_s(outPath, outCap, _TRUNCATE, L"%s\\%s", sysDir, fallbacks[i]);
        HMODULE h = LoadLibraryW(outPath);
        if (h) return h;
    }
    return NULL;
}

static FARPROC ResolveWithFallback(HMODULE primary, HMODULE fallback, const char* nameOrOrd) {
    FARPROC p = primary ? ResolveExportDirect(primary, nameOrOrd) : NULL;
    if (!p && fallback && fallback != primary) {
        p = ResolveExportDirect(fallback, nameOrOrd);
    }
    return p;
}

static BOOL CALLBACK LoadRealXInput(PINIT_ONCE, PVOID, PVOID*) {
    wchar_t candidate[MAX_PATH] = {};
    HMODULE hSysDll = NULL;
    bool usedOriginal = false;

    // 1. Prefer "<dllDir>\<dllName>.original" for clean chaining with existing wrappers/mods.
    //    Skip 0-byte sentinel files (used to mark our own installed copy with no original game DLL).
    if (g_dllDir[0] && g_dllName[0]) {
        _snwprintf_s(candidate, _countof(candidate), _TRUNCATE, L"%s\\%s.original", g_dllDir, g_dllName);
        WIN32_FILE_ATTRIBUTE_DATA fad = {};
        if (GetFileAttributesExW(candidate, GetFileExInfoStandard, &fad) &&
            (fad.nFileSizeLow > 0 || fad.nFileSizeHigh > 0)) {
            g_realDll = LoadLibraryExW(candidate, NULL, LOAD_WITH_ALTERED_SEARCH_PATH);
            if (!g_realDll) g_realDll = LoadLibraryW(candidate);
            usedOriginal = (g_realDll != NULL);
        }
    }

    // 2. Otherwise load the real Windows XInput DLL from System32 (or SysWOW64 on WoW64).
    if (!g_realDll) {
        g_realDll = LoadSystemXInput(candidate, _countof(candidate));
        hSysDll = g_realDll;
    }

    if (g_realDll) {
        g_pGetState          = (PFN_XInputGetState)ResolveExportDirect(g_realDll, "XInputGetState");
        g_pSetState          = (PFN_XInputSetState)ResolveExportDirect(g_realDll, "XInputSetState");
        g_pGetCapabilities   = (PFN_XInputGetCapabilities)ResolveExportDirect(g_realDll, "XInputGetCapabilities");
        g_pEnable            = (PFN_XInputEnable)ResolveExportDirect(g_realDll, "XInputEnable");
        g_pGetDSoundGuids    = (PFN_XInputGetDSoundAudioDeviceGuids)ResolveExportDirect(g_realDll, "XInputGetDSoundAudioDeviceGuids");
        g_pGetBatteryInfo    = (PFN_XInputGetBatteryInformation)ResolveExportDirect(g_realDll, "XInputGetBatteryInformation");
        g_pGetKeystroke      = (PFN_XInputGetKeystroke)ResolveExportDirect(g_realDll, "XInputGetKeystroke");
        g_pGetAudioDeviceIds = (PFN_XInputGetAudioDeviceIds)ResolveExportDirect(g_realDll, "XInputGetAudioDeviceIds");

        g_pGetStateEx        = (PFN_XInputGetStateEx)ResolveExportDirect(g_realDll, MAKEINTRESOURCEA(100));
        g_pWaitForGuide      = (PFN_XInputWaitForGuideButton)ResolveExportDirect(g_realDll, MAKEINTRESOURCEA(101));
        g_pCancelGuideWait   = (PFN_XInputCancelGuideButtonWait)ResolveExportDirect(g_realDll, MAKEINTRESOURCEA(102));
        g_pPowerOff          = (PFN_XInputPowerOffController)ResolveExportDirect(g_realDll, MAKEINTRESOURCEA(103));
        g_pGetBaseBusInfo    = (PFN_XInputGetBaseBusInformation)ResolveExportDirect(g_realDll, MAKEINTRESOURCEA(104));
        g_pGetCapabilitiesEx = (PFN_XInputGetCapabilitiesEx)ResolveExportDirect(g_realDll, MAKEINTRESOURCEA(108));

        // If a partial third-party .original wrapper omitted exports, fill missing slots from System32.
        if (usedOriginal && (!g_pGetState || !g_pGetStateEx || !g_pSetState || !g_pGetCapabilities || !g_pGetBatteryInfo)) {
            wchar_t sysPath[MAX_PATH] = {};
            hSysDll = LoadSystemXInput(sysPath, _countof(sysPath));
            if (hSysDll) {
                if (!g_pGetState)          g_pGetState          = (PFN_XInputGetState)ResolveWithFallback(NULL, hSysDll, "XInputGetState");
                if (!g_pSetState)          g_pSetState          = (PFN_XInputSetState)ResolveWithFallback(NULL, hSysDll, "XInputSetState");
                if (!g_pGetCapabilities)   g_pGetCapabilities   = (PFN_XInputGetCapabilities)ResolveWithFallback(NULL, hSysDll, "XInputGetCapabilities");
                if (!g_pEnable)            g_pEnable            = (PFN_XInputEnable)ResolveWithFallback(NULL, hSysDll, "XInputEnable");
                if (!g_pGetDSoundGuids)    g_pGetDSoundGuids    = (PFN_XInputGetDSoundAudioDeviceGuids)ResolveWithFallback(NULL, hSysDll, "XInputGetDSoundAudioDeviceGuids");
                if (!g_pGetBatteryInfo)    g_pGetBatteryInfo    = (PFN_XInputGetBatteryInformation)ResolveWithFallback(NULL, hSysDll, "XInputGetBatteryInformation");
                if (!g_pGetKeystroke)      g_pGetKeystroke      = (PFN_XInputGetKeystroke)ResolveWithFallback(NULL, hSysDll, "XInputGetKeystroke");
                if (!g_pGetAudioDeviceIds) g_pGetAudioDeviceIds = (PFN_XInputGetAudioDeviceIds)ResolveWithFallback(NULL, hSysDll, "XInputGetAudioDeviceIds");
                if (!g_pGetStateEx)        g_pGetStateEx        = (PFN_XInputGetStateEx)ResolveWithFallback(NULL, hSysDll, MAKEINTRESOURCEA(100));
                if (!g_pWaitForGuide)      g_pWaitForGuide      = (PFN_XInputWaitForGuideButton)ResolveWithFallback(NULL, hSysDll, MAKEINTRESOURCEA(101));
                if (!g_pCancelGuideWait)   g_pCancelGuideWait   = (PFN_XInputCancelGuideButtonWait)ResolveWithFallback(NULL, hSysDll, MAKEINTRESOURCEA(102));
                if (!g_pPowerOff)          g_pPowerOff          = (PFN_XInputPowerOffController)ResolveWithFallback(NULL, hSysDll, MAKEINTRESOURCEA(103));
                if (!g_pGetBaseBusInfo)    g_pGetBaseBusInfo    = (PFN_XInputGetBaseBusInformation)ResolveWithFallback(NULL, hSysDll, MAKEINTRESOURCEA(104));
                if (!g_pGetCapabilitiesEx) g_pGetCapabilitiesEx = (PFN_XInputGetCapabilitiesEx)ResolveWithFallback(NULL, hSysDll, MAKEINTRESOURCEA(108));
            }
        }
    }

    ReloadConfigIfNeeded(true);
    if (g_cfg.logEnabled) {
        wchar_t msg[512];
        _snwprintf_s(msg, _countof(msg), _TRUNCATE, L"[AntiDeadzone] Proxy ready (%s) -> backing: %s (loaded=%d)",
                     g_dllName, candidate, g_realDll != NULL ? 1 : 0);
        WriteLog(msg);
    }
    return TRUE;
}

static void EnsureInitialized() {
    InitOnceExecuteOnce(&g_initOnce, LoadRealXInput, NULL, NULL);
}

// Exact Steam Input RemapValClamped(val, a, b, c, d) used in CControllerModeJoystickMove
static float SteamRemapValClamped(float val, float a, float b, float c, float d) {
    if (a == b) {
        return val >= b ? d : c;
    }
    float cVal = (val - a) / (b - a);
    cVal = ClampF(cVal, 0.0f, 1.0f);
    return c + (d - c) * cVal;
}

// Exact Steam Input Anti-Deadzone math from steamclient64.dll 0x1389AA7D6..0x1389AAB0B
static void ApplySteamAntiDeadzone(SHORT* pX, SHORT* pY, float antiDz, float buffer, int shape) {
    if (antiDz <= 0.0f) return;

    const float kMax = 32767.0f;
    const float kMin = -32767.0f;

    float x = ClampF((float)(*pX), kMin, kMax);
    float y = ClampF((float)(*pY), kMin, kMax);

    if (shape == SHAPE_CIRCLE) {
        float mag = sqrtf(x * x + y * y);
        if (mag <= 0.0f || mag < buffer) {
            *pX = 0;
            *pY = 0;
            return;
        }
        float dirX = x / mag;
        float dirY = y / mag;
        // Valve: RemapValClamped(antiDz + mag, antiDz, antiDz + 32767, antiDz, 32767)
        float newMag = SteamRemapValClamped(antiDz + mag, antiDz, antiDz + kMax, antiDz, kMax);
        *pX = (SHORT)ClampF(dirX * newMag, kMin, kMax);
        *pY = (SHORT)ClampF(dirY * newMag, kMin, kMax);
    } else {
        // Cross (0) and Square (2) share the exact per-axis path in steamclient64.dll (0x1389AA95B..0x1389AAB0B)
        float* axes[2] = { &x, &y };
        SHORT* outAxes[2] = { pX, pY };
        for (int i = 0; i < 2; ++i) {
            float v = *axes[i];
            if (fabsf(v) <= buffer) {
                *outAxes[i] = 0;
                continue;
            }
            float shifted = v;
            if (v < 0.0f) shifted -= antiDz;
            else if (v > 0.0f) shifted += antiDz;
            bool negative = (shifted < 0.0f);
            float mag = fabsf(shifted);
            float newMag = SteamRemapValClamped(mag, antiDz, antiDz + kMax, antiDz, kMax);
            if (negative) newMag = -newMag;
            *outAxes[i] = (SHORT)ClampF(newMag, kMin, kMax);
        }
    }
}

static void TransformGamepad(ADZ_XINPUT_GAMEPAD* gp) {
    // Bitmask from AntiDeadzone.exe (1 ns shared memory read, 0 disk I/O):
    //   0x01 = block ALL input including sticks (Move Mode)
    //   0x02 = block ALL buttons + triggers; keep ONLY Left & Right analog sticks live (overlay open)
    LONG blockMask = GetOverlayBlockMask();
    if (blockMask & 0x01) {
        gp->wButtons = 0;
        gp->bLeftTrigger = 0;
        gp->bRightTrigger = 0;
        gp->sThumbLX = 0;
        gp->sThumbLY = 0;
        gp->sThumbRX = 0;
        gp->sThumbRY = 0;
        return;
    }
    if (blockMask & 0x02) {
        gp->wButtons = 0;
        gp->bLeftTrigger = 0;
        gp->bRightTrigger = 0;
    }

    ReloadConfigIfNeeded(false);

    AntiDeadzoneConfig cfg = GetEffectiveConfig();

    if (!cfg.enabled) return;

    ApplySteamAntiDeadzone(&gp->sThumbLX, &gp->sThumbLY, cfg.leftAntiDz, cfg.leftBuffer, cfg.shape);
    ApplySteamAntiDeadzone(&gp->sThumbRX, &gp->sThumbRY, cfg.rightAntiDz, cfg.rightBuffer, cfg.shape);
}

// --- Exported XInput functions ---

static INIT_ONCE g_dsoundFallbackInit = INIT_ONCE_STATIC_INIT;
static BOOL CALLBACK LoadDSoundGuidsFallback(PINIT_ONCE, PVOID, PVOID*) {
    if (!g_pGetDSoundGuids) {
        wchar_t sysDir[MAX_PATH] = {};
        if (GetSystemDirectoryW(sysDir, MAX_PATH) > 0) {
            wchar_t p910[MAX_PATH] = {};
            _snwprintf_s(p910, _countof(p910), _TRUNCATE, L"%s\\xinput9_1_0.dll", sysDir);
            HMODULE h910 = LoadLibraryW(p910);
            if (h910) {
                g_pGetDSoundGuids = (PFN_XInputGetDSoundAudioDeviceGuids)ResolveExportDirect(h910, "XInputGetDSoundAudioDeviceGuids");
            }
        }
    }
    return TRUE;
}

extern "C" {

// Also guard against same-thread re-entrancy in case an overlay inline-hooks the real XInput DLL.
static thread_local int t_inXInputCall = 0;

DWORD WINAPI XInputGetState(DWORD dwUserIndex, ADZ_XINPUT_STATE* pState) {
    EnsureInitialized();
    if (!g_pGetState || t_inXInputCall > 0) return ERROR_DEVICE_NOT_CONNECTED;
    t_inXInputCall++;
    DWORD res = g_pGetState(dwUserIndex, pState);
    t_inXInputCall--;
    if (res == ERROR_SUCCESS && pState) {
        TransformGamepad(&pState->Gamepad);
    }
    return res;
}

DWORD WINAPI XInputSetState(DWORD dwUserIndex, void* pVibration) {
    EnsureInitialized();
    if (!g_pSetState) return ERROR_DEVICE_NOT_CONNECTED;
    return g_pSetState(dwUserIndex, pVibration);
}

DWORD WINAPI XInputGetCapabilities(DWORD dwUserIndex, DWORD dwFlags, void* pCapabilities) {
    EnsureInitialized();
    if (!g_pGetCapabilities) return ERROR_DEVICE_NOT_CONNECTED;
    return g_pGetCapabilities(dwUserIndex, dwFlags, pCapabilities);
}

void WINAPI XInputEnable(BOOL enable) {
    EnsureInitialized();
    if (g_pEnable) g_pEnable(enable);
}

DWORD WINAPI XInputGetDSoundAudioDeviceGuids(DWORD dwUserIndex, void* pDSoundRenderGuid, void* pDSoundCaptureGuid) {
    EnsureInitialized();
    if (!g_pGetDSoundGuids) {
        InitOnceExecuteOnce(&g_dsoundFallbackInit, LoadDSoundGuidsFallback, NULL, NULL);
    }
    if (!g_pGetDSoundGuids) return ERROR_DEVICE_NOT_CONNECTED;
    return g_pGetDSoundGuids(dwUserIndex, pDSoundRenderGuid, pDSoundCaptureGuid);
}

DWORD WINAPI XInputGetBatteryInformation(DWORD dwUserIndex, BYTE devType, void* pBatteryInformation) {
    EnsureInitialized();
    if (!g_pGetBatteryInfo) return ERROR_DEVICE_NOT_CONNECTED;
    return g_pGetBatteryInfo(dwUserIndex, devType, pBatteryInformation);
}

DWORD WINAPI XInputGetKeystroke(DWORD dwUserIndex, DWORD dwReserved, void* pKeystroke) {
    EnsureInitialized();
    if (!g_pGetKeystroke) return ERROR_DEVICE_NOT_CONNECTED;
    if (GetOverlayBlockMask() != 0) return ERROR_EMPTY;
    return g_pGetKeystroke(dwUserIndex, dwReserved, pKeystroke);
}

DWORD WINAPI XInputGetAudioDeviceIds(DWORD dwUserIndex, LPWSTR pRenderDeviceId, UINT* pRenderCount,
                                     LPWSTR pCaptureDeviceId, UINT* pCaptureCount) {
    EnsureInitialized();
    if (!g_pGetAudioDeviceIds) return ERROR_DEVICE_NOT_CONNECTED;
    return g_pGetAudioDeviceIds(dwUserIndex, pRenderDeviceId, pRenderCount, pCaptureDeviceId, pCaptureCount);
}

DWORD WINAPI XInputGetStateEx(DWORD dwUserIndex, ADZ_XINPUT_STATE_EX* pState) {
    EnsureInitialized();
    if (!g_pGetStateEx || t_inXInputCall > 0) return ERROR_DEVICE_NOT_CONNECTED;
    t_inXInputCall++;
    DWORD res = g_pGetStateEx(dwUserIndex, pState);
    t_inXInputCall--;
    if (res == ERROR_SUCCESS && pState) {
        TransformGamepad(&pState->Gamepad);
    }
    return res;
}

DWORD WINAPI XInputWaitForGuideButton(DWORD dwUserIndex, DWORD dwFlag, void* pVoid) {
    EnsureInitialized();
    if (!g_pWaitForGuide) return ERROR_DEVICE_NOT_CONNECTED;
    return g_pWaitForGuide(dwUserIndex, dwFlag, pVoid);
}

DWORD WINAPI XInputCancelGuideButtonWait(DWORD dwUserIndex) {
    EnsureInitialized();
    if (!g_pCancelGuideWait) return ERROR_DEVICE_NOT_CONNECTED;
    return g_pCancelGuideWait(dwUserIndex);
}

DWORD WINAPI XInputPowerOffController(DWORD dwUserIndex) {
    EnsureInitialized();
    if (!g_pPowerOff) return ERROR_DEVICE_NOT_CONNECTED;
    return g_pPowerOff(dwUserIndex);
}

DWORD WINAPI XInputGetBaseBusInformation(DWORD dwUserIndex, void* pInfo) {
    EnsureInitialized();
    if (!g_pGetBaseBusInfo) return ERROR_DEVICE_NOT_CONNECTED;
    return g_pGetBaseBusInfo(dwUserIndex, pInfo);
}

DWORD WINAPI XInputGetCapabilitiesEx(DWORD dwReserved, DWORD dwUserIndex, DWORD dwFlags, void* pCapabilities) {
    EnsureInitialized();
    if (!g_pGetCapabilitiesEx) return ERROR_DEVICE_NOT_CONNECTED;
    return g_pGetCapabilitiesEx(dwReserved, dwUserIndex, dwFlags, pCapabilities);
}

} // extern "C"

static PFN_XInputGetState   g_pDxRtGetState   = NULL;
static PFN_XInputGetStateEx g_pDxRtGetStateEx = NULL;

static DWORD WINAPI Hook_DxRtGetState(DWORD dwUserIndex, ADZ_XINPUT_STATE* pState) {
    if (!g_pDxRtGetState || t_inXInputCall > 0) return ERROR_DEVICE_NOT_CONNECTED;
    t_inXInputCall++;
    DWORD res = g_pDxRtGetState(dwUserIndex, pState);
    t_inXInputCall--;
    if (res == ERROR_SUCCESS && pState) {
        TransformGamepad(&pState->Gamepad);
    }
    return res;
}

static DWORD WINAPI Hook_DxRtGetStateEx(DWORD dwUserIndex, ADZ_XINPUT_STATE_EX* pState) {
    if (!g_pDxRtGetStateEx || t_inXInputCall > 0) return ERROR_DEVICE_NOT_CONNECTED;
    t_inXInputCall++;
    DWORD res = g_pDxRtGetStateEx(dwUserIndex, pState);
    t_inXInputCall--;
    if (res == ERROR_SUCCESS && pState) {
        TransformGamepad(&pState->Gamepad);
    }
    return res;
}

static bool PatchMainExeDxRtIat(HMODULE hDxRt, void* origGetState, void* origGetStateEx) {
    HMODULE hExe = GetModuleHandleW(NULL);
    if (!hExe) return false;
    uint8_t* base = (uint8_t*)hExe;
    const IMAGE_DOS_HEADER* dos = (const IMAGE_DOS_HEADER*)base;
    if (dos->e_magic != IMAGE_DOS_SIGNATURE) return false;
    const IMAGE_NT_HEADERS* nt = (const IMAGE_NT_HEADERS*)(base + dos->e_lfanew);
    if (nt->Signature != IMAGE_NT_SIGNATURE) return false;
    const IMAGE_DATA_DIRECTORY& dir = nt->OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_IMPORT];
    if (!dir.VirtualAddress || !dir.Size) return false;

    bool patched = false;
    const IMAGE_IMPORT_DESCRIPTOR* imp = (const IMAGE_IMPORT_DESCRIPTOR*)(base + dir.VirtualAddress);
    for (; imp->Name; ++imp) {
        const char* modName = (const char*)(base + imp->Name);
        if (_stricmp(modName, "XINPUT1_3.dll") != 0) continue;
        if (!imp->FirstThunk) continue;
        IMAGE_THUNK_DATA* iat = (IMAGE_THUNK_DATA*)(base + imp->FirstThunk);
        const IMAGE_THUNK_DATA* origThunk = imp->OriginalFirstThunk
            ? (const IMAGE_THUNK_DATA*)(base + imp->OriginalFirstThunk)
            : NULL;
        for (size_t idx = 0; iat[idx].u1.Function; ++idx) {
            void* cur = (void*)(uintptr_t)iat[idx].u1.Function;
            if (cur == (void*)&Hook_DxRtGetState || cur == (void*)&Hook_DxRtGetStateEx) continue;
            bool isGetState = false;
            bool isGetStateEx = false;
            if (origThunk && origThunk[idx].u1.AddressOfData) {
                if (IMAGE_SNAP_BY_ORDINAL(origThunk[idx].u1.Ordinal)) {
                    WORD ord = (WORD)IMAGE_ORDINAL(origThunk[idx].u1.Ordinal);
                    if (ord == 2) isGetState = true;
                    else if (ord == 100) isGetStateEx = true;
                } else {
                    const IMAGE_IMPORT_BY_NAME* ibn = (const IMAGE_IMPORT_BY_NAME*)(base + origThunk[idx].u1.AddressOfData);
                    if (strcmp(ibn->Name, "XInputGetState") == 0) isGetState = true;
                }
            }
            if (!isGetState && !isGetStateEx) {
                if (origGetState && cur == origGetState) isGetState = true;
                else if (origGetStateEx && cur == origGetStateEx) isGetStateEx = true;
            }
            void* repl = NULL;
            if (isGetState) {
                g_pDxRtGetState = (PFN_XInputGetState)cur;
                repl = (void*)&Hook_DxRtGetState;
            } else if (isGetStateEx) {
                g_pDxRtGetStateEx = (PFN_XInputGetStateEx)cur;
                repl = (void*)&Hook_DxRtGetStateEx;
            }
            if (repl) {
                DWORD oldProt = 0;
                if (VirtualProtect(&iat[idx].u1.Function, sizeof(void*), PAGE_READWRITE, &oldProt)) {
                    InterlockedExchangePointer((PVOID*)&iat[idx].u1.Function, repl);
                    VirtualProtect(&iat[idx].u1.Function, sizeof(void*), oldProt, &oldProt);
                    patched = true;
                }
            }
        }
    }
    if (patched) PinSelfOnce();
    (void)hDxRt;
    return patched;
}

static DWORD WINAPI XboxDxRtBridgeThread(LPVOID) {
    // Only ever spawned when our DLL lives inside \WindowsApps\ (Xbox/MSIX games).
    // When Microsoft.DirectXRuntime is declared in MicrosoftGame.config, Windows overrides
    // xinput1_3.dll with its framework package — leaving our xinput1_4.dll loaded inside
    // the game but bypassed. Bridge the main exe's XINPUT1_3.dll IAT to our proxy.
    for (int i = 0; i < 50; ++i) {
        HMODULE hDxRt = GetModuleHandleW(L"XINPUT1_3.dll");
        if (hDxRt && hDxRt != g_hSelf) {
            wchar_t path[MAX_PATH] = {};
            if (GetModuleFileNameW(hDxRt, path, MAX_PATH) > 0 &&
                (wcsstr(path, L"Microsoft.DirectXRuntime") != NULL ||
                 wcsstr(path, L"microsoft.directxruntime") != NULL)) {
                ReloadConfigIfNeeded(true);
                g_pDxRtGetState   = (PFN_XInputGetState)ResolveExportDirect(hDxRt, "XInputGetState");
                g_pDxRtGetStateEx = (PFN_XInputGetStateEx)ResolveExportDirect(hDxRt, MAKEINTRESOURCEA(100));
                if (g_pDxRtGetState) {
                    bool ok = PatchMainExeDxRtIat(hDxRt, (void*)g_pDxRtGetState, (void*)g_pDxRtGetStateEx);
                    if (g_cfg.logEnabled) {
                        wchar_t msg[512];
                        _snwprintf_s(msg, _countof(msg), _TRUNCATE,
                                     L"[AntiDeadzone] Xbox DirectXRuntime bridge %s (target=%s)",
                                     ok ? L"patched IAT" : L"no IAT match", path);
                        WriteLog(msg);
                    }
                    return 0;
                }
            }
        }
        Sleep(100);
    }
    return 0;
}

BOOL APIENTRY DllMain(HMODULE hModule, DWORD ul_reason_for_call, LPVOID lpvReserved) {
    if (ul_reason_for_call == DLL_PROCESS_ATTACH) {
        g_hSelf = hModule;
        DisableThreadLibraryCalls(hModule);
        wchar_t fullPath[MAX_PATH] = {};
        if (GetModuleFileNameW(hModule, fullPath, MAX_PATH) > 0) {
            wchar_t* slash = wcsrchr(fullPath, L'\\');
            if (slash) {
                wcsncpy_s(g_dllName, _countof(g_dllName), slash + 1, _TRUNCATE);
                size_t dirLen = (size_t)(slash - fullPath);
                if (dirLen < MAX_PATH) {
                    wcsncpy_s(g_dllDir, _countof(g_dllDir), fullPath, dirLen);
                    g_dllDir[dirLen] = L'\0';
                }
            }
            if (g_dllDir[0]) {
                _snwprintf_s(g_iniPath, _countof(g_iniPath), _TRUNCATE, L"%s\\antideadzone.ini", g_dllDir);
                _snwprintf_s(g_logPath, _countof(g_logPath), _TRUNCATE, L"%s\\antideadzone.log", g_dllDir);
                // Xbox/MSIX games: spawn one-shot bridge thread ONLY for xinput1_4.dll inside \WindowsApps\.
                // Zero threads spawned on Steam, Epic, Amazon, Ubisoft, EA, GOG, Rockstar, or standalone games.
                if (_wcsicmp(g_dllName, L"xinput1_4.dll") == 0 &&
                    (wcsstr(g_dllDir, L"\\WindowsApps\\") != NULL ||
                     wcsstr(g_dllDir, L"\\windowsapps\\") != NULL)) {
                    HANDLE hThread = CreateThread(NULL, 0, XboxDxRtBridgeThread, NULL, 0, NULL);
                    if (hThread) CloseHandle(hThread);
                }
            }
        }
    } else if (ul_reason_for_call == DLL_PROCESS_DETACH && lpvReserved == NULL) {
        // Explicit FreeLibrary unload (not process termination): release shared memory view/handle cleanly.
        void* view = InterlockedExchangePointer((PVOID*)&g_pBlockFlag, NULL);
        if (view) UnmapViewOfFile(view);
        if (g_hBlockMap) {
            CloseHandle(g_hBlockMap);
            g_hBlockMap = NULL;
        }
    }
    return TRUE;
}

