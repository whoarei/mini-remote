[CmdletBinding()]
param(
 [ValidateSet('all','client','host')][string]$Target='all',
 [string]$Sdk,
 [string]$WslDistro='Ubuntu-24.04',
 [switch]$Offline,
 [switch]$Stage
)
$ErrorActionPreference='Stop'
$PSNativeCommandUseErrorActionPreference=$true
if ($PSVersionTable.PSVersion -lt [version]'7.4'){throw 'Use PowerShell 7.4+'}
if ($Sdk) { $Sdk=(Resolve-Path -LiteralPath $Sdk).Path }
Push-Location (Join-Path $PSScriptRoot '..')
function Get-BuildArchive([string]$Archive,[string]$Expected,
                          [string]$BaseUrl='https://github.com/paullouisageneau/libdatachannel/releases/download/v0.25.0'){
    $p=".cache/$Archive"
    if (!(Test-Path -LiteralPath $p)){
        if ($Offline){throw "Missing $Archive"}
        curl.exe -fsSL --retry 3 -o "$p.part" "$BaseUrl/$Archive"
        if ((Get-FileHash "$p.part").Hash -ne $Expected){throw 'Source archive checksum failed'}
        Move-Item -LiteralPath "$p.part" -Destination $p
    }
    if ((Get-FileHash $p).Hash -ne $Expected){throw "Bad SHA256 $Archive"}
}
try {
 $dir=(Get-Location).Path
 $version=((Get-Content Cargo.toml | Select-String '^version = ' | Select-Object -First 1).Line.Split('"')[1])
 $clientVersion=(Get-Content client/tauri.conf.json -Raw | ConvertFrom-Json).version
 if ($clientVersion -ne $version -or (Get-Content client/Cargo.toml) -notcontains 'version.workspace = true'){throw 'Windows version mismatch'}
 if ((Get-Content build/deb/control) -notcontains "Version: $version"){throw 'Version mismatch'}
 $out=if($Stage){Join-Path $dir '.cache/candidate'}else{Join-Path $dir 'dist'}
 New-Item -ItemType Directory -Force -Path .cache,$out | Out-Null
 if ($Offline){$env:CARGO_NET_OFFLINE='true'}
 if (!$Offline){npm ci --prefix build/help --ignore-scripts --no-audit --no-fund}
 node build/help/generate.mjs
 if ($Stage){Copy-Item -LiteralPath dist/mini-remote-help.html -Destination $out -Force}
 Get-BuildArchive libdatachannel-v0.25.0-windows-x64.zip 9b7b0bc1446af329290adccde2bc17034991b09ec23321e64115ac8fd9330e52
 tar -xf .cache/libdatachannel-v0.25.0-windows-x64.zip -C .cache
 $rtc=".cache/libdatachannel-v0.25.0-windows-x64"
 cargo test -p mini-core --locked -j 2
 if ($Target -ne 'client'){
    if (!$Sdk){throw 'Provide -Sdk pointing to a verified SDK snapshot (build/rk3588/build.ps1 -Target prepare)'}
    foreach($file in 'include/rga/im2d.h','include/rockchip/rk_mpi.h','lib/librockchip_mpp.so.1','lib/librga.so.2'){
       if(!(Test-Path -LiteralPath (Join-Path $Sdk $file))){throw "Missing SDK file $file"}
    }
    if ((docker context show) -ne 'desktop-linux'){throw 'Select local Docker Desktop Linux engine for SDK builds'}
    Get-BuildArchive libdatachannel-v0.25.0.zip 237bef682765b9cdc455b705618e2bae9468bb68673ce5c4b1c510dad978beff
    if (!$Offline){docker build -t mini-remote-cross:rtc --target rtc -f build/Dockerfile .}
    cargo build --locked --release --target aarch64-unknown-linux-gnu -p mini-host -p mrctl --lib -j 2
    $linuxOffline=if ($Offline){'true'}else{'false'}
    wsl.exe -d $WslDistro -- bash -lc ('export CARGO_NET_OFFLINE='+$linuxOffline+' CARGO_TARGET_DIR=$HOME/.cache/mini-remote/tauri CARGO_BUILD_JOBS=6; bash build/tauri-arm64.sh')
    docker run --rm --network none --cpus 2 --memory 1500m --mount "type=bind,src=$dir,dst=/src,readonly" --mount "type=bind,src=$Sdk,dst=/sdk,readonly" --mount "type=bind,src=$out,dst=/dist" -w /src -e RK_HEADERS=/sdk/include -e RK_LIBS=/sdk/lib -e CXX=aarch64-linux-gnu-g++ -e RTC_PREFIX=/opt/rtc -e HOST_LIB=/src/target/aarch64-unknown-linux-gnu/release/libmini_host.a -e OUT=/work mini-remote-cross:rtc sh -ec 'sh build/package.sh && cp /work/*.deb /dist/'
 }
 if ($Target -ne 'host'){
    Get-BuildArchive nsis-3.13.zip ba63dffc4410ee89193e1cb5a41989991bd77c61068da17e3156d136b7b0b3d8 'https://github.com/tauri-apps/binary-releases/releases/download/nsis-3.13'
    tar -xf .cache/nsis-3.13.zip -C .cache
    cargo build -p mini-remote -p mrctl -p mini-relay --release --locked -j 3
    # Relay deployments are independent. Never install the relay on a desktop
    # or add it to the auto-updater's client inventory.
    Compress-Archive -LiteralPath 'target/release/mini-relay.exe','docs/relay.md' -DestinationPath (Join-Path $out "mini-relay_${version}_windows-x64.zip") -Force
    # Only inventory files deliberately staged for this build. A previous
    # release or user-added files in the runnable copy must never ship.
    $stagingRoot=(Resolve-Path -LiteralPath .cache).Path
    $windowsDir=(New-Item -ItemType Directory -Path (Join-Path $stagingRoot ("package-"+[guid]::NewGuid().ToString('N')))).FullName
    New-Item -ItemType Directory -Path "$windowsDir/licenses" -Force | Out-Null
    Copy-Item -LiteralPath target/release/mini-remote.exe,target/release/mrctl.exe,"$rtc/bin/datachannel.dll" -Destination $windowsDir
    Copy-Item "$rtc/share/licenses/*.txt" -Destination "$windowsDir/licenses"
    Copy-Item -LiteralPath "$rtc/LICENSE" -Destination "$windowsDir/licenses/libdatachannel.txt"
    Copy-Item -LiteralPath build/opus.txt -Destination "$windowsDir/licenses/opus.txt"
    # 0.13.0 only accepts the original binaries and licenses/*.txt in its ZIP.
    # Keep the packaged file inventory readable by that updater.
    $inventory = @("# mini-remote $clientVersion windows-x64")
    foreach ($file in Get-ChildItem -LiteralPath $windowsDir -File -Recurse -Force | Sort-Object FullName) {
        $name=[IO.Path]::GetRelativePath($windowsDir,$file.FullName).Replace('\','/')
        $inventory += "$((Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash.ToLowerInvariant())  $name"
    }
    $inventory | Set-Content -LiteralPath "$windowsDir/licenses/mini-remote-files.txt" -Encoding utf8NoBOM
    $package=Join-Path $out "mini-remote_${clientVersion}_windows-x64"
    Compress-Archive -Path "$windowsDir/*" -DestinationPath "$package.zip" -Force
    & ./.cache/nsis-3.13/Bin/makensis.exe /V2 /WX /INPUTCHARSET UTF8 "/DVERSION=$clientVersion" "/DSOURCE=$windowsDir" "/DOUTPUT=$package-setup.exe" build/windows.nsi
    $copy=Join-Path $out 'windows-x64'
    New-Item -ItemType Directory -Path $copy -Force | Out-Null
    Get-ChildItem -LiteralPath $windowsDir -Force | Copy-Item -Destination $copy -Recurse -Force
    $built=Get-Item -LiteralPath $windowsDir
    if ($built.Parent.FullName -ne $stagingRoot -or $built.Name -notmatch '^package-[0-9a-f]{32}$' -or $built.LinkType) {throw 'Unexpected staging path'}
    Remove-Item -LiteralPath $built.FullName -Recurse -Force
 }
 Get-ChildItem -File -Path "$out/mini-remote_${version}_*","$out/mini-relay_${version}_*","$out/mini-remote-help.html" | ForEach-Object { "$((Get-FileHash $_.FullName).Hash.ToLowerInvariant())  $($_.Name)" } | Set-Content -Encoding ascii "$out/SHA256SUMS"
} finally { Pop-Location }
