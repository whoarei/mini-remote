#Requires -Version 7.4
[CmdletBinding()]
param(
    [switch]$Configure,
    [string]$Path,
    [string]$Alias,
    [switch]$SeparateKeyPassword,
    [switch]$SkipNative,
    [switch]$Offline
)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
if (Test-Path 'C:/Program Files/Android/Android Studio/jbr/bin/keytool.exe') {
    $env:JAVA_HOME='C:/Program Files/Android/Android Studio/jbr'
}
$env:PATH="$env:JAVA_HOME/bin;$env:PATH"
$pin = (Get-Content -LiteralPath "$PSScriptRoot/release-cert.sha256" -Raw).Trim()
$local = (Test-Path -LiteralPath "$PSScriptRoot/.local/signing.properties" -PathType Leaf) -and
    !($Configure -or $Path -or $Alias -or $SeparateKeyPassword)
$cert = $null
$previousPin = $env:ANDROID_CERT_SHA256
Push-Location (Split-Path $PSScriptRoot)
try {
    if (!$Configure) {
        $version = (python build/version.py).Trim()
        if (!$SkipNative) { & "$PSScriptRoot/build-native.ps1" }
        $flags = @()
        if ($Offline) { $flags += '--offline' }
        if (!$local) { $flags += '-PciUnsigned=true' }
        & "$PSScriptRoot/gradlew.bat" -p android --console=plain @flags :app:testDebugUnitTest :app:lintRelease :app:assembleRelease
        if ($local) {
            $env:ANDROID_CERT_SHA256 = $pin
            $apk = "mini-remote-android-$version.apk"
            $stage = New-Item -ItemType Directory -Force -Path '.cache/android/local-release'
            Copy-Item -LiteralPath 'android/app/build/outputs/apk/release/app-release.apk' -Destination "$stage/$apk"
            python build/android_release.py verify "$stage/$apk"
            New-Item -ItemType Directory -Force -Path 'dist/local' | Out-Null
            Copy-Item -LiteralPath "$stage/$apk" -Destination "dist/local/$apk"
            Write-Host "dist/local/$apk"
            return
        }
    }
    # Retain the explicit interactive option for users who don't keep passwords on disk.
    $profilePath = Join-Path $HOME '.android/mini-remote-signing.json'
    $settings = if (Test-Path -LiteralPath $profilePath) { Get-Content -Raw -LiteralPath $profilePath | ConvertFrom-Json }
    if (!$Path) { $Path = if ($settings) { $settings.path } else { Join-Path $HOME '.android/mini-remote-release.p12' } }
    if (!$Alias) { $Alias = if ($settings) { $settings.alias } else { 'mini-remote' } }
    $Path = (Resolve-Path -LiteralPath $Path).Path
    if (!(Test-Path -LiteralPath $Path -PathType Leaf)) { throw '签名库路径无效' }
    if ($Path.StartsWith((Split-Path $PSScriptRoot)+[IO.Path]::DirectorySeparatorChar,[StringComparison]::OrdinalIgnoreCase)) {
        throw '请将密钥库保存在仓库外。'
    }
    $separate = $SeparateKeyPassword -or (!$Configure -and $settings.separate)
    $cert = [IO.Path]::GetTempFileName()
    $env:ANDROID_KEYSTORE_PASSWORD = Read-Host '签名库密码' -MaskInput
    & keytool.exe -exportcert -keystore $Path -alias $Alias -storepass:env ANDROID_KEYSTORE_PASSWORD -file $cert
    $fingerprint = (Get-FileHash -LiteralPath $cert -Algorithm SHA256).Hash
    if ($pin -ne $fingerprint) { throw '证书与正式版不符，未签名。' }
    if ($settings.fingerprint -and $settings.fingerprint -ne $fingerprint) { throw '与上次配置的证书不符，未签名。' }
    if ($Configure) {
        New-Item -ItemType Directory -Force -Path (Split-Path $profilePath) | Out-Null
        @{path=$Path;alias=$Alias;separate=[bool]$separate;fingerprint=$fingerprint} |
            ConvertTo-Json | Set-Content -LiteralPath $profilePath -Encoding utf8NoBOM
        Write-Host "已保存路径、别名和公开证书指纹，未保存密码。配置文件 $profilePath"
        Write-Host "ANDROID_CERT_SHA256=$fingerprint"
    } else {
        $env:ANDROID_CERT_SHA256=$fingerprint
        $env:ANDROID_KEY_ALIAS=$Alias
        $env:ANDROID_KEY_PASSWORD=if ($separate) { Read-Host '私钥密码' -MaskInput } else { $env:ANDROID_KEYSTORE_PASSWORD }
        python build/android_release.py sign android/app/build/outputs/apk/release/app-release-unsigned.apk --keystore $Path
    }
} finally {
    $env:ANDROID_CERT_SHA256 = $previousPin
    if ($cert) {
        foreach ($name in 'ANDROID_KEYSTORE_PASSWORD','ANDROID_KEY_PASSWORD','ANDROID_KEY_ALIAS') {
            Remove-Item -LiteralPath "Env:$name" -ErrorAction SilentlyContinue
        }
        Remove-Item -LiteralPath $cert -ErrorAction SilentlyContinue
    }
    Pop-Location
}
