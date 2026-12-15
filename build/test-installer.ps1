[CmdletBinding()]
param([switch]$Stage)
$ErrorActionPreference = 'Stop'
$version = (Get-Content "$PSScriptRoot/../client/tauri.conf.json" -Raw | ConvertFrom-Json).version
$out = if ($Stage) { '.cache/candidate' } else { 'dist' }
$package = "$PSScriptRoot/../$out/mini-remote_${version}_windows-x64"
$setup = (Resolve-Path -LiteralPath "$package-setup.exe").Path
$root = Join-Path $env:LOCALAPPDATA 'Programs\mini-remote'
$key = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\mini-remote'
$link = Join-Path ([Environment]::GetFolderPath('Programs')) 'mini-remote (x64).lnk'
$uninstaller = "$root\uninstall.exe"

# Exercise the actual release binary only on a clean user profile.
foreach ($path in $root,$key,$link) {
    if (Test-Path -LiteralPath $path) { throw "Existing installation or shortcut at $path" }
}

function Invoke-Setup([string]$File, [switch]$ExpectFailure) {
    $process = Start-Process -FilePath $File -ArgumentList '/S' -WindowStyle Hidden -Wait -PassThru
    if (($process.ExitCode -ne 0) -ne $ExpectFailure.IsPresent) {
        throw "Unexpected exit code $($process.ExitCode) from $File"
    }
}

function Test-InstalledFiles {
    $registration = Get-ItemProperty -LiteralPath $key
    if ($registration.DisplayVersion -ne $version -or $registration.InstallLocation -ne $root -or
        $registration.UninstallString -ne ('"' + $uninstaller + '"')) { throw 'Bad uninstall registration' }
    $shortcut = Get-Item -LiteralPath $link
    $shell = New-Object -ComObject Shell.Application
    $target = $shell.Namespace($shortcut.DirectoryName).ParseName($shortcut.Name).GetLink.Path
    if ($target -ne "$root\mini-remote.exe") { throw "Shortcut $link points to '$target', expected $root\mini-remote.exe" }
    $archive = [IO.Compression.ZipFile]::OpenRead("$package.zip")
    try {
        foreach ($entry in $archive.Entries) {
            if (!$entry.Name) { continue }
            $stream = $entry.Open()
            try { $expected = (Get-FileHash -InputStream $stream).Hash } finally { $stream.Dispose() }
            if ((Get-FileHash -LiteralPath "$root\$($entry.FullName)").Hash -ne $expected) {
                throw "Installed $($entry.FullName) differs from ZIP"
            }
        }
    } finally { $archive.Dispose() }
}

try {
    Invoke-Setup $setup
    Test-InstalledFiles
    $lock = [IO.File]::OpenRead("$root\datachannel.dll")
    try {
        Invoke-Setup $setup -ExpectFailure
        # The NSIS launcher returns success after spawning a temporary copy.
        # Check the result on disk once both processes have exited.
        Invoke-Setup $uninstaller
    } finally { $lock.Dispose() }
    Test-InstalledFiles
    Remove-Item -LiteralPath "$root\datachannel.dll"
    Invoke-Setup $setup
    Test-InstalledFiles
    Set-Content -LiteralPath "$root\licenses\keep.txt" -Value 'user data'
    Invoke-Setup $uninstaller
    if ((Get-Content -LiteralPath "$root\licenses\keep.txt") -ne 'user data') { throw 'Unrelated file removed' }
    Remove-Item -LiteralPath "$root\licenses\keep.txt"
    foreach ($path in $key,$link) {
        if (Test-Path -LiteralPath $path) { throw "Uninstall left $path" }
    }
    if (Get-ChildItem -LiteralPath $root -File -Recurse -Force) { throw 'Uninstall left files' }
    [IO.Directory]::Delete("$root\licenses")
    [IO.Directory]::Delete($root)
} finally {
    if (Test-Path -LiteralPath $uninstaller) { Invoke-Setup $uninstaller }
}
