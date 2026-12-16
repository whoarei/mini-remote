# Embedded in the Windows executable. Only the native backend supplies these values.
$ErrorActionPreference = 'Stop'
$parent = [Diagnostics.Process]::GetProcessById([int]$env:MINI_PID)
$stage = [IO.DirectoryInfo]::new($env:MINI_STAGE)
$root = $stage.Parent.FullName
$exe = [IO.Path]::Combine($root, 'mini-remote.exe')
$version = $env:MINI_VERSION
$installed = $env:MINI_KIND -eq 'setup'
$key = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\mini-remote'
if ($stage.Name -notmatch '^\.mini-update-[a-zA-Z0-9]+$' -or
    $parent.MainModule.FileName -ne $exe -or
    ($stage.Attributes -band [IO.FileAttributes]::ReparsePoint) -or
    $env:MINI_KIND -notin 'setup','zip' -or $version -notmatch '^\d+\.\d+\.\d+$') { exit 1 }

function Test-RegisteredCopy {
    $location = (Get-ItemProperty -LiteralPath $key -Name InstallLocation -ErrorAction SilentlyContinue).InstallLocation
    return ($location -and [IO.Path]::Combine($location, 'mini-remote.exe') -eq $exe)
}

function Get-StreamDigest($stream) {
    $sha = [Security.Cryptography.SHA256]::Create()
    try { return [BitConverter]::ToString($sha.ComputeHash($stream)).Replace('-', '') }
    finally { $sha.Dispose() }
}

function Get-FileDigest($path) {
    $stream = [IO.File]::OpenRead($path)
    try { return Get-StreamDigest $stream }
    finally { $stream.Dispose() }
}

# Rust checks ZIP and inventory names. Recheck containment and existing
# junctions at the point of use, including parents of retired files.
function Get-UpdatePath($base, $relative) {
    $path = $base
    foreach ($part in $relative.Split('/')) {
        if (!$part -or $part -in '.', '..' -or $part.Contains('\') -or $part.Contains(':')) { throw 'Invalid path' }
        $path = [IO.Path]::GetFullPath([IO.Path]::Combine($path, $part))
        if ($path -eq $stage.FullName) { throw 'Invalid destination' }
        if ([IO.File]::Exists($path) -or [IO.Directory]::Exists($path)) {
            if ([IO.File]::GetAttributes($path) -band [IO.FileAttributes]::ReparsePoint) { throw 'Unsafe link' }
        }
    }
    return $path
}

$payload = [IO.Path]::Combine($stage.FullName, 'payload')
$changed = [Collections.Stack]::new()
$created = [Collections.Stack]::new()
function New-UpdateParent($target) {
    $dir = [IO.DirectoryInfo]::new([IO.Path]::GetDirectoryName($target))
    if (!$dir.Exists) {
        New-UpdateParent $dir.FullName
        $dir.Create()
        $created.Push($dir.FullName)
    }
}

function Install-PortableFiles {
    foreach ($entry in $plan.install) {
        $source = Get-UpdatePath $payload $entry.path
        $target = Get-UpdatePath $root $entry.path
        if ((Get-FileDigest $source) -ne $entry.hash) { throw 'Staged file changed' }
        $backup = [IO.Path]::Combine($stage.FullName, [guid]::NewGuid().ToString('N'))
        if ([IO.File]::Exists($target)) {
            if ($entry.new) {
                if ((Get-FileDigest $target) -eq $entry.hash) { continue }
                throw 'An unmanaged file already exists'
            }
            [IO.File]::Replace($source, $target, $backup)
        } else {
            New-UpdateParent $target
            [IO.File]::Move($source, $target)
        }
        $changed.Push(@($target, $backup))
    }
    foreach ($entry in $plan.retire) {
        $target = Get-UpdatePath $root $entry.path
        if (![IO.File]::Exists($target) -or (Get-FileDigest $target) -ne $entry.hash) { continue }
        $backup = [IO.Path]::Combine($stage.FullName, [guid]::NewGuid().ToString('N'))
        [IO.File]::Move($target, $backup)
        $changed.Push(@($target, $backup))
    }
}

function Restore-PortableFiles {
    foreach ($pair in $changed) {
        $target, $backup = $pair
        if (![IO.File]::Exists($backup)) {
            [IO.File]::Delete($target)
        } elseif ([IO.File]::Exists($target)) {
            [IO.File]::Replace($backup, $target, $backup + '.failed')
        } else {
            [IO.File]::Move($backup, $target)
        }
    }
    foreach ($dir in $created) {
        # Never remove a directory that has acquired unrelated files.
        if (![IO.Directory]::GetFileSystemEntries($dir).Length) { [IO.Directory]::Delete($dir) }
    }
}

if ((Test-RegisteredCopy) -ne $installed) { exit 1 }
if ($installed) {
    $setup = Get-UpdatePath $stage.FullName 'mini-remote-update.exe'
    # Keep the verified executable read-locked until NSIS has finished.
    $locked = [IO.File]::Open($setup, 'Open', 'Read', 'Read')
    if ((Get-StreamDigest $locked) -ne $env:MINI_DIGEST -or
        [Diagnostics.FileVersionInfo]::GetVersionInfo($setup).ProductVersion -ne $version) { exit 1 }
} else {
    $planFile = Get-UpdatePath $stage.FullName 'plan.json'
    $bytes = [IO.File]::ReadAllBytes($planFile)
    if ((Get-StreamDigest ([IO.MemoryStream]::new($bytes))) -ne $env:MINI_DIGEST) { exit 1 }
    $plan = [Text.Encoding]::UTF8.GetString($bytes) | ConvertFrom-Json
    if ([IO.File]::GetAttributes($payload) -band [IO.FileAttributes]::ReparsePoint) { exit 1 }
    foreach ($entry in $plan.install) {
        $source = Get-UpdatePath $payload $entry.path
        $target = Get-UpdatePath $root $entry.path
        if ([IO.Directory]::Exists($target) -or (Get-FileDigest $source) -ne $entry.hash) { exit 1 }
        if ($entry.new -and [IO.File]::Exists($target) -and (Get-FileDigest $target) -ne $entry.hash) {
            [Console]::WriteLine('CONFLICT')
            exit 1
        }
    }
    foreach ($entry in $plan.retire) { $null = Get-UpdatePath $root $entry.path }
}
[Console]::WriteLine('READY')
if (!$parent.WaitForExit(30000)) { exit 1 }
try {
    if ((Test-RegisteredCopy) -ne $installed) { throw 'Installation changed' }
    if ($installed) {
        $process = [Diagnostics.Process]::Start([Diagnostics.ProcessStartInfo]@{
            FileName = $setup
            WorkingDirectory = $stage.FullName
            Arguments = '/S'
            UseShellExecute = $false
        })
        $process.WaitForExit()
        $locked.Dispose()
        if ($process.ExitCode -ne 0 -or !(Test-RegisteredCopy) -or
            (Get-ItemProperty -LiteralPath $key).DisplayVersion -ne $version) { throw 'Setup failed' }
    } else {
        Install-PortableFiles
    }
    if ([Diagnostics.FileVersionInfo]::GetVersionInfo($exe).ProductVersion -ne $version) { throw 'Version mismatch' }
    $null = [Diagnostics.Process]::Start([Diagnostics.ProcessStartInfo]@{
        FileName = $exe
        WorkingDirectory = $root
        UseShellExecute = $false
        CreateNoWindow = $true
    })
} catch {
    if ($installed) {
        $message = '安装或重启失败，请退出所有 mini-remote 实例后重新运行安装程序。安装程序保留在 ' + $setup
    } else {
        $message = '更新失败。请关闭其他 mini-remote 实例后重新启动程序。'
        try { Restore-PortableFiles }
        catch { $message = '无法完整还原，请手动重新解压安装包。备份目录为 ' + $stage.FullName }
    }
    Add-Type -AssemblyName System.Windows.Forms
    [void][Windows.Forms.MessageBox]::Show($message, 'mini-remote')
    exit 1
}
$stage.Refresh()
if ($stage.Parent.FullName -eq $root -and $stage.Name -match '^\.mini-update-[a-zA-Z0-9]+$' -and
    !($stage.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
    [IO.Directory]::Delete($stage.FullName, $true)
}
