param(
    [ValidateSet('x86_64','arm64-v8a')][string[]]$Abi = @('x86_64','arm64-v8a'),
    [switch]$WithTestPeer,
    [string]$NdkVersion = '28.2.13676358'
)
$ErrorActionPreference = 'Stop'
Set-Location (Split-Path $PSScriptRoot)
$root = (Get-Location).Path
$cache = "$root/.cache/android"
$ndk = "$env:ANDROID_HOME/ndk/$NdkVersion"
$hostTag = if ($IsLinux) { 'linux-x86_64' } elseif ($IsWindows) { 'windows-x86_64' } else { throw 'Build on Windows or Linux x64' }
$exe = if ($IsWindows) { '.exe' } else { '' }
$bin = "$ndk/toolchains/llvm/prebuilt/$hostTag/bin"
$tools = "$env:ANDROID_HOME/cmake/3.22.1/bin"
$cmake = "$tools/cmake$exe"
$curl = (Get-Command "curl$exe" -CommandType Application | Select-Object -First 1).Source
function Confirm-AndroidBuild([string]$Step) {
    if ($LASTEXITCODE -ne 0) { throw "$Step failed ($LASTEXITCODE)" }
}
function Get-AndroidSource($Name, $Url, $Hash, $Output) {
    $archive = [IO.Path]::GetFullPath("$cache/$Name")
    Write-Host "Verifying $Name"
    if (!(Test-Path -LiteralPath $archive)) {
        $PSNativeCommandUseErrorActionPreference = $false
        foreach ($source in $Url) {
            Write-Host "Downloading $source"
            & $curl -fsSL --connect-timeout 15 --max-time 120 --retry 1 --retry-max-time 150 -o "$archive.part" $source
            if (!$LASTEXITCODE -and (Get-FileHash -LiteralPath "$archive.part").Hash -eq $Hash) {
                Move-Item -LiteralPath "$archive.part" -Destination $archive
                break
            }
            Write-Warning "Could not download a verified copy of $Name from this source"
        }
        if (!(Test-Path -LiteralPath $archive)) { throw "No verified source available for $Name" }
    }
    if ((Get-FileHash $archive).Hash -ne $Hash) { throw "Invalid SHA256 for $Name" }
    $folder = if ($Output -eq '.') { $Name -replace '\.tar\..+$','' } else { $Output }
    if (!(Test-Path "$cache/$folder/CMakeLists.txt")) {
        New-Item -ItemType Directory -Force "$cache/$Output" | Out-Null
        Write-Host "Extracting $Name with SDK CMake"
        Push-Location -LiteralPath "$cache/$Output"
        try {
            & $cmake -E tar xf $archive
            Confirm-AndroidBuild "extract $Name"
        } finally { Pop-Location }
        if (!(Test-Path -LiteralPath "$cache/$folder/CMakeLists.txt")) {throw "Incomplete extraction of $Name"}
    }
}
New-Item -ItemType Directory -Force $cache | Out-Null
Get-AndroidSource '../libdatachannel-v0.25.0.zip' 'https://github.com/paullouisageneau/libdatachannel/releases/download/v0.25.0/libdatachannel-v0.25.0.zip' '237bef682765b9cdc455b705618e2bae9468bb68673ce5c4b1c510dad978beff' 'rtc'
Get-AndroidSource 'mbedtls-3.6.8.tar.bz2' 'https://github.com/Mbed-TLS/mbedtls/releases/download/mbedtls-3.6.8/mbedtls-3.6.8.tar.bz2' 'bc54b818e87f49c0b3281dd85d24adaede0e63b4e822e3fbd49c005a38b9595b' '.'
Get-AndroidSource 'opus-1.6.1.tar.gz' @(
    'https://downloads.xiph.org/releases/opus/opus-1.6.1.tar.gz',
    'https://sources.buildroot.net/opus/opus-1.6.1.tar.gz',
    'https://ftp.osuosl.org/pub/xiph/releases/opus/opus-1.6.1.tar.gz'
) '6ffcb593207be92584df15b32466ed64bbec99109f007c82205f0194572411a1' '.'
if ($WithTestPeer) {
    ffmpeg -hide_banner -loglevel error -f lavfi -i testsrc2=size=320x180:rate=10 -frames:v 1 -c:v libx264 -profile:v baseline -tune zerolatency -preset veryfast -f h264 -y "$cache/chart.h264"
    Confirm-AndroidBuild 'test video'
    ffmpeg -hide_banner -loglevel error -f lavfi -i testsrc2=size=320x180:rate=10 -frames:v 1 -c:v libx265 -preset ultrafast -x265-params "log-level=error:pools=2" -f hevc -y "$cache/chart.h265"
    Confirm-AndroidBuild 'test HEVC'
    ffmpeg -hide_banner -loglevel error -f lavfi -i smptebars=size=1920x1080:rate=30 -frames:v 1 -c:v libx264 -profile:v high -tune zerolatency -preset veryfast -f h264 -y "$cache/hd.h264"
    Confirm-AndroidBuild 'test 1080p'
}
foreach ($arch in $Abi) {
    $target = if ($arch -eq 'x86_64') {'x86_64-linux-android'} else {'aarch64-linux-android'}
    Write-Host "Building libmini.so for $arch"
    $key = $target.Replace('-', '_')
    Set-Item "Env:CC_$key" "$bin/clang$exe"
    Set-Item "Env:AR_$key" "$bin/llvm-ar$exe"
    Set-Item "Env:CFLAGS_$key" "--target=${target}29"
    $out = "$cache/$arch"
    $controller = "$out/libmini_controller.a".Replace('\','/')
    & $cmake -S android/native -B $out -G Ninja "-DCMAKE_MAKE_PROGRAM=$tools/ninja$exe" "-DCMAKE_TOOLCHAIN_FILE=$ndk/build/cmake/android.toolchain.cmake" "-DANDROID_ABI=$arch" -DANDROID_PLATFORM=android-29 -DANDROID_STL=c++_static -DCMAKE_BUILD_TYPE=Release "-DCONTROLLER=$controller"
    Confirm-AndroidBuild 'CMake'
    & $cmake --build $out --target datachannel-static opus -j 6
    Confirm-AndroidBuild 'media libraries'
    $features = if ($WithTestPeer) { @('--features','test-peer') } else { @() }
    cargo build --locked --release -p mini-controller --target $target @features
    Confirm-AndroidBuild 'controller'
    # Cargo may restore a cached archive with an older timestamp after switching
    # features. Force Ninja to relink against this exact archive for every build.
    Copy-Item -LiteralPath "$root/target/$target/release/libmini_controller.a" -Destination $controller -Force
    & $cmake -E touch $controller
    Confirm-AndroidBuild 'timestamp controller'
    & $cmake --build $out --target mini -j 6
    Confirm-AndroidBuild 'JNI'
    $variant = if ($WithTestPeer) { 'lab' } else { 'main' }
    $dest = "$root/android/app/src/$variant/jniLibs/$arch"
    New-Item -ItemType Directory -Force $dest | Out-Null
    & "$bin/llvm-strip$exe" --strip-unneeded -o "$dest/libmini.so" "$out/libmini.so"
    Confirm-AndroidBuild 'strip'
}
