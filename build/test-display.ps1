# Run from the x64 developer PowerShell that includes the Windows SDK.
param([switch]$SessionOnly)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
Push-Location (Join-Path $PSScriptRoot '..')
try {
    New-Item -ItemType Directory -Path '.cache' -Force | Out-Null
    cl.exe /nologo /std:c++20 /O2 /utf-8 /EHsc /MT /DUNICODE /D_UNICODE /Fo.cache/test-session-service.obj /Fe.cache/test-session-service.exe build/test-session-service.cpp /link /subsystem:console advapi32.lib wtsapi32.lib user32.lib shell32.lib ole32.lib bcrypt.lib
    & .\.cache\test-session-service.exe
    if ($LASTEXITCODE -ne 0) { throw 'Windows session service tests failed' }
    cl.exe /nologo /std:c++20 /O2 /utf-8 /EHsc /MT /W4 /WX /Fo.cache/test-virtual-windows.obj /Fe.cache/test-virtual-windows.exe build/test-virtual-windows.cpp ole32.lib user32.lib advapi32.lib
    & .\.cache\test-virtual-windows.exe
    if ($LASTEXITCODE -ne 0) { throw 'Windows virtual monitor tests failed' }
    cl.exe /nologo /std:c++20 /O2 /utf-8 /EHsc /MT /W4 /WX /DUNICODE /D_UNICODE /Fo.cache/test-session-maintenance.obj /Fe.cache/test-session-maintenance.exe build/test-session-maintenance.cpp /link /subsystem:console advapi32.lib user32.lib shell32.lib ole32.lib
    & .\.cache\test-session-maintenance.exe
    if ($LASTEXITCODE -ne 0) { throw 'Windows service maintenance tests failed' }
    # The conversion test is CPU-only and runs on the headless CI worker too.
    cl.exe /nologo /std:c++20 /O2 /utf-8 /EHsc /W4 /WX /Fo.cache/test-nv12.obj /Fe.cache/test-nv12.exe build/test-nv12.cpp
    & .\.cache\test-nv12.exe
    if ($LASTEXITCODE -ne 0) { throw 'Windows NV12 conversion tests failed' }
    cl.exe /nologo /std:c++20 /O2 /utf-8 /EHsc /W4 /WX /Fo.cache/test-desktop-capture.obj /Fe.cache/test-desktop-capture.exe build/test-desktop-capture.cpp
    & .\.cache\test-desktop-capture.exe
    if ($LASTEXITCODE -ne 0) { throw 'Windows capture tests failed' }
    if ($SessionOnly) { return }
    cl.exe /nologo /std:c++20 /O2 /utf-8 /EHsc /W4 /WX /Fo.cache/test-capture-gpu.obj /Fe.cache/test-capture-gpu.exe build/test-capture-gpu.cpp
    & .\.cache\test-capture-gpu.exe
    if ($LASTEXITCODE -ne 0) { throw 'Windows GPU color tests failed' }
    foreach ($name in 'test-scaling','test-viewer','test-viewer-rgb','test-session-bar','test-text','test-clipboard-files','test-drop-selection') {
        cl.exe /nologo /std:c++20 /O2 /utf-8 /EHsc "/Fo.cache/$name.obj" "/Fe.cache/$name.exe" "build/$name.cpp" d3d11.lib d3dcompiler.lib user32.lib gdi32.lib gdiplus.lib advapi32.lib shell32.lib dxgi.lib mfplat.lib mf.lib mfuuid.lib wmcodecdspuuid.lib ole32.lib
        & ".\.cache\$name.exe"
        if ($LASTEXITCODE -ne 0) { throw "$name failed ($LASTEXITCODE)" }
    }
} finally {
    Pop-Location
}
