@echo off
setlocal
set "HERE=%~dp0"
set "OUT=%HERE%..\dlls"
set "VSWHERE=%ProgramFiles(x86)%\Microsoft Visual Studio\Installer\vswhere.exe"
set "VSINSTALL="
if exist "%VSWHERE%" (
    for /f "usebackq tokens=*" %%i in (`"%VSWHERE%" -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath`) do set "VSINSTALL=%%i"
)
if defined VSINSTALL (
    set "VCVARS64=%VSINSTALL%\VC\Auxiliary\Build\vcvars64.bat"
    set "VCVARS32=%VSINSTALL%\VC\Auxiliary\Build\vcvars32.bat"
) else (
    set "VCVARS64=C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvars64.bat"
    set "VCVARS32=C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvars32.bat"
)
if not exist "%OUT%" mkdir "%OUT%"

echo === Building x64 AntiDeadzone DLLs ===
call "%VCVARS64%" >nul || exit /b 1
pushd "%HERE%"
rc.exe /nologo /fo version_x64.res version.rc || exit /b 1
cl.exe /nologo /c /O2 /Gy /GL /MT /W4 /DUNICODE /D_UNICODE /Fo:adz_x64.obj anti_deadzone.cpp || exit /b 1
link.exe /nologo /DLL /LTCG /OPT:REF /OPT:ICF /DEF:anti_deadzone.def /OUT:"%OUT%\AntiDeadzone.x64.dll" /IMPLIB:adz_x64.lib adz_x64.obj version_x64.res kernel32.lib advapi32.lib || exit /b 1
link.exe /nologo /DLL /LTCG /OPT:REF /OPT:ICF /DEF:xinput9_1_0.def /OUT:"%OUT%\AntiDeadzone.XInput910.x64.dll" /IMPLIB:adz910_x64.lib adz_x64.obj version_x64.res kernel32.lib advapi32.lib || exit /b 1
cl.exe /nologo /O2 /Gy /GL /MT /W4 /EHsc /LD /DUNICODE /D_UNICODE /Fo:wgi_x64.obj wgi_proxy.cpp version_x64.res /link /LTCG /OPT:REF /OPT:ICF /DEF:wgi_proxy.def /OUT:"%OUT%\AntiDeadzone.WGI.x64.dll" /IMPLIB:wgi_x64.lib kernel32.lib user32.lib ole32.lib advapi32.lib || exit /b 1
cl.exe /nologo /O2 /Gy /GL /MT /W4 /EHsc /LD /DUNICODE /D_UNICODE /Fo:di8_x64.obj dinput8_proxy.cpp version_x64.res /link /LTCG /OPT:REF /OPT:ICF /DEF:dinput8_proxy.def /OUT:"%OUT%\AntiDeadzone.DInput8.x64.dll" /IMPLIB:di8_x64.lib kernel32.lib advapi32.lib dxguid.lib || exit /b 1
popd

echo === Building x86 AntiDeadzone DLLs ===
setlocal
call "%VCVARS32%" >nul || exit /b 1
pushd "%HERE%"
rc.exe /nologo /fo version_x86.res version.rc || exit /b 1
cl.exe /nologo /c /O2 /Gy /GL /MT /W4 /DUNICODE /D_UNICODE /Fo:adz_x86.obj anti_deadzone.cpp || exit /b 1
link.exe /nologo /DLL /LTCG /OPT:REF /OPT:ICF /DEF:anti_deadzone.def /OUT:"%OUT%\AntiDeadzone.x86.dll" /IMPLIB:adz_x86.lib adz_x86.obj version_x86.res kernel32.lib advapi32.lib || exit /b 1
link.exe /nologo /DLL /LTCG /OPT:REF /OPT:ICF /DEF:xinput9_1_0.def /OUT:"%OUT%\AntiDeadzone.XInput910.x86.dll" /IMPLIB:adz910_x86.lib adz_x86.obj version_x86.res kernel32.lib advapi32.lib || exit /b 1
cl.exe /nologo /O2 /Gy /GL /MT /W4 /EHsc /LD /DUNICODE /D_UNICODE /Fo:wgi_x86.obj wgi_proxy.cpp version_x86.res /link /LTCG /OPT:REF /OPT:ICF /DEF:wgi_proxy.def /OUT:"%OUT%\AntiDeadzone.WGI.x86.dll" /IMPLIB:wgi_x86.lib kernel32.lib user32.lib ole32.lib advapi32.lib || exit /b 1
cl.exe /nologo /O2 /Gy /GL /MT /W4 /EHsc /LD /DUNICODE /D_UNICODE /Fo:di8_x86.obj dinput8_proxy.cpp version_x86.res /link /LTCG /OPT:REF /OPT:ICF /DEF:dinput8_proxy.def /OUT:"%OUT%\AntiDeadzone.DInput8.x86.dll" /IMPLIB:di8_x86.lib kernel32.lib advapi32.lib dxguid.lib || exit /b 1
popd
endlocal

del /q "%HERE%*.obj" "%HERE%*.res" "%HERE%*.lib" "%HERE%*.exp" 2>nul
echo === Build done ===
