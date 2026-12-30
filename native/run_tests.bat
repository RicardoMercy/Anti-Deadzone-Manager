@echo off
setlocal
set "HERE=%~dp0"
set "BIN64=%HERE%..\dlls\AntiDeadzone.x64.dll"
set "BIN86=%HERE%..\dlls\AntiDeadzone.x86.dll"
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

echo === Testing x64 ===
set "T64=%HERE%_test_x64"
if exist "%T64%" rmdir /s /q "%T64%"
mkdir "%T64%"
copy /y "%BIN64%" "%T64%\xinput1_4.dll" >nul
call "%VCVARS64%" >nul || exit /b 1
pushd "%T64%"
cl.exe /nologo /O2 /MT /LD "%HERE%mock_xinput.cpp" /link /DEF:"%HERE%mock_xinput.def" /OUT:xinput1_4.dll.original kernel32.lib || exit /b 1
cl.exe /nologo /O2 /MT "%HERE%test_proxy.cpp" /Fe:test_proxy.exe || exit /b 1
test_proxy.exe || exit /b 1
cl.exe /nologo /O2 /MT /EHsc /W4 /DUNICODE /D_UNICODE /I"%HERE%." "%HERE%test_ps_dinput.cpp" /Fe:test_ps_dinput.exe kernel32.lib user32.lib ole32.lib advapi32.lib version.lib dxguid.lib || exit /b 1
test_ps_dinput.exe || exit /b 1
popd

echo.
echo === Testing x86 ===
setlocal
set "T86=%HERE%_test_x86"
if exist "%T86%" rmdir /s /q "%T86%"
mkdir "%T86%"
copy /y "%BIN86%" "%T86%\xinput1_4.dll" >nul
call "%VCVARS32%" >nul || exit /b 1
pushd "%T86%"
cl.exe /nologo /O2 /MT /LD "%HERE%mock_xinput.cpp" /link /DEF:"%HERE%mock_xinput.def" /OUT:xinput1_4.dll.original kernel32.lib || exit /b 1
cl.exe /nologo /O2 /MT "%HERE%test_proxy.cpp" /Fe:test_proxy.exe || exit /b 1
test_proxy.exe || exit /b 1
cl.exe /nologo /O2 /MT /EHsc /W4 /DUNICODE /D_UNICODE /I"%HERE%." "%HERE%test_ps_dinput.cpp" /Fe:test_ps_dinput.exe kernel32.lib user32.lib ole32.lib advapi32.lib version.lib dxguid.lib || exit /b 1
test_ps_dinput.exe || exit /b 1
popd
endlocal

rmdir /s /q "%HERE%_test_x64" 2>nul
rmdir /s /q "%HERE%_test_x86" 2>nul
echo === ALL NATIVE TESTS PASSED ===
