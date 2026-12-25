# Run interactively on the key owner's machine. Never put passwords in command arguments.
#Requires -Version 7.4
[CmdletBinding()]
param(
    [string]$Path = (Join-Path $HOME '.android/mini-remote-release.p12'),
    [string]$Alias = 'mini-remote',
    [switch]$SeparateKeyPassword
)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$repo = 'whoarei/mini-remote'
$keytool = if (Test-Path 'C:/Program Files/Android/Android Studio/jbr/bin/keytool.exe') {
    'C:/Program Files/Android/Android Studio/jbr/bin/keytool.exe'
} else { (Get-Command keytool).Source }
$Path = [IO.Path]::GetFullPath($Path)
$root = [IO.Path]::GetFullPath((Split-Path $PSScriptRoot)) + [IO.Path]::DirectorySeparatorChar
if ($Path.StartsWith($root,[StringComparison]::OrdinalIgnoreCase)) { throw '请将密钥库保存在仓库之外。' }
$existing = gh variable list -R $repo --json name,value --jq '.[] | select(.name == "ANDROID_CERT_SHA256") | .value'
$create = !(Test-Path -LiteralPath $Path)
if ($create -and ($existing -or $SeparateKeyPassword -or $PSBoundParameters.ContainsKey('Path'))) {
    throw '请指定已备份的现有签名库，不能替换已发布的签名。'
}
function Set-AndroidSecret([string]$Name,[string]$Value) {
    if (!$Value) { throw "缺少 $Name" }
    $Value | gh secret set $Name -R $repo
}
$cert = [IO.Path]::GetTempFileName()
try {
    if ($create) {
        Write-Host "首次创建正式签名库 $Path，请使用密码管理器保存密码。"
    } else { Write-Host "使用已有签名库 $Path" }
    $pass = Read-Host '签名库密码' -MaskInput
    if (!$pass) { throw '密码不能为空。' }
    $env:MINI_KEYTOOL_PASSWORD = $pass
    if ($create) {
        if ($pass.Length -lt 16 -or $pass -cne (Read-Host '重复密码，至少 16 位' -MaskInput)) { throw '密码过短或不一致。' }
        New-Item -ItemType Directory -Path (Split-Path $Path) -Force | Out-Null
        & $keytool -genkeypair -keystore $Path -storetype PKCS12 -alias $Alias -storepass:env MINI_KEYTOOL_PASSWORD -keyalg RSA -keysize 4096 -validity 10000 -dname 'CN=mini-remote'
    }
    & $keytool -exportcert -keystore $Path -alias $Alias -storepass:env MINI_KEYTOOL_PASSWORD -file $cert
    Remove-Item Env:MINI_KEYTOOL_PASSWORD
    $digest = (Get-FileHash -LiteralPath $cert -Algorithm SHA256).Hash
    if ($existing -and ($existing -replace ':','') -ne $digest) { throw '证书与仓库指纹不符，停止更新。' }
    $keyPass = if ($SeparateKeyPassword) { Read-Host '私钥密码' -MaskInput } else { $pass }
    Set-AndroidSecret 'ANDROID_KEYSTORE_BASE64' ([Convert]::ToBase64String([IO.File]::ReadAllBytes($Path)))
    Set-AndroidSecret 'ANDROID_KEYSTORE_PASSWORD' $pass
    Set-AndroidSecret 'ANDROID_KEY_ALIAS' $Alias
    Set-AndroidSecret 'ANDROID_KEY_PASSWORD' $keyPass
    gh variable set ANDROID_CERT_SHA256 --body $digest -R $repo
    Write-Host "已设置签名。请离线备份 $Path 及密码，证书 SHA-256 为 $digest"
} finally {
    Remove-Item Env:MINI_KEYTOOL_PASSWORD -ErrorAction SilentlyContinue
    $pass = $keyPass = $null
    Remove-Item -LiteralPath $cert -ErrorAction SilentlyContinue
}
